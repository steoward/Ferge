//! Pull-based audio streaming.
//!
//! [`StreamSource`] is the decoder side: a seekable source of interleaved
//! `f32` frames that produces data only when asked. [`StreamingSource`] is the
//! playback side: it pulls blocks from the source on demand, keeps at most a
//! configured number of them resident, and implements seeking and looping.
//! [`crate::wav::WavStream`] is the shipped source; compressed formats plug in
//! through the [`CompressedDecoder`] seam.
//!
//! # Hostile input policy
//!
//! Playback never panics on hostile input and never trusts a source:
//!
//! - A source that reports zero channels or a zero sample rate is treated as
//!   mono at 1 Hz for block sizing; [`crate::wav::WavStream`] rejects such
//!   headers before this layer sees them.
//! - A source that claims more frames than the buffer can hold is truncated
//!   to the buffer.
//! - Seeking past the end is clamped to the stream's last frame and returns
//!   the frame actually reached; it is never an error.
//! - A loop region that is empty, inverted, or entirely past the end (after
//!   clamping to a known length) is rejected with [`LoopError::EmptyLoop`]
//!   and the previous loop stays in force.
//! - A compressed codec with no linked decoder reports
//!   [`StreamError::DecoderUnavailable`]; nothing is guessed from the bytes.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Seek};

/// Largest block the streaming layer decodes, in frames.
const MAX_FRAMES_PER_BLOCK: usize = 1 << 16;
/// Largest block the streaming layer decodes, in samples.
///
/// Keeps one pull bounded even when the source reports 65 535 channels.
const MAX_BLOCK_SAMPLES: usize = 1 << 20;
/// Largest number of decoded blocks that may stay resident.
const MAX_RESIDENT_BLOCKS: usize = 16;

/// Metadata a streaming source reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSpec {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Interleaved channel count.
    pub channels: u16,
    /// Total frames when the source knows them up front.
    pub frame_count: Option<u64>,
}

/// A pull-based source of interleaved `f32` frames.
///
/// Implementations decode only when [`StreamSource::read_frames`] is called,
/// so a source over a huge file never holds the whole file in memory.
pub trait StreamSource {
    /// Error reported by the decoder.
    type Error: std::error::Error + 'static;

    /// Metadata of the stream. Implementations report at least one channel
    /// and a non-zero sample rate.
    fn spec(&self) -> StreamSpec;

    /// Fills `out` with interleaved samples for at most `out.len() / channels`
    /// frames and returns the number of whole frames written.
    ///
    /// `Ok(0)` means end of stream. A short write is not an error; callers
    /// keep pulling until `Ok(0)`.
    fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error>;

    /// Repositions to `frame`, clamped to the stream bounds, and returns the
    /// frame actually reached.
    fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error>;
}

/// One decoded block of interleaved frames.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBlock {
    /// Index of the first frame in the source.
    pub start_frame: u64,
    /// Interleaved samples, `frame_count() * channels` long.
    pub samples: Vec<f32>,
    /// Channel count of the block (always the source's).
    pub channels: u16,
}

impl AudioBlock {
    /// Number of whole frames in the block.
    pub fn frame_count(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    /// Whether the block carries no samples.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// A half-open frame range replayed by a looping stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopRegion {
    /// First frame replayed.
    pub start: u64,
    /// One past the last frame replayed.
    pub end: u64,
}

impl LoopRegion {
    /// A region replaying `start..end`.
    pub const fn new(start: u64, end: u64) -> Self {
        Self { start, end }
    }

    /// Number of frames in the region (zero for an empty or inverted region).
    pub const fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    /// Whether the region contains no frames (`end <= start`).
    pub const fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// Rejection of a loop region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopError {
    /// The region contains no frames after clamping to the stream length.
    EmptyLoop { start: u64, end: u64 },
}

impl fmt::Display for LoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoopError::EmptyLoop { start, end } => {
                write!(f, "empty loop region: frames {start}..{end}")
            }
        }
    }
}

impl std::error::Error for LoopError {}

/// Block sizes for [`StreamingSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamingConfig {
    /// Frames decoded per block.
    pub frames_per_block: usize,
    /// Upper bound on decoded blocks kept resident.
    pub max_resident_blocks: usize,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            frames_per_block: 4096,
            max_resident_blocks: 4,
        }
    }
}

/// Pulls blocks from a [`StreamSource`] on demand and keeps a bounded number
/// of them resident.
///
/// Blocks are decoded only when the consumer asks for one, and at most
/// `max_resident_blocks` decoded blocks are held at any time, so residency is
/// bounded by [`Self::resident_capacity`] samples no matter how long the
/// stream is. The block handed out by [`Self::next_block`] is caller-owned and
/// not counted as resident.
pub struct StreamingSource<S> {
    source: S,
    spec: StreamSpec,
    frames_per_block: usize,
    max_resident_blocks: usize,
    queue: VecDeque<AudioBlock>,
    resident_samples: usize,
    /// Frame the next decoded block starts at.
    next_frame: u64,
    loop_region: Option<LoopRegion>,
    eof: bool,
}

impl<S: StreamSource> StreamingSource<S> {
    /// Wraps `source`, decoding blocks of `config.frames_per_block` frames with
    /// at most `config.max_resident_blocks` blocks resident.
    ///
    /// The configuration is clamped: at least one frame and one block, at most
    /// [`MAX_FRAMES_PER_BLOCK`] frames and [`MAX_RESIDENT_BLOCKS`] blocks, and
    /// one block never exceeds [`MAX_BLOCK_SAMPLES`] samples.
    pub fn new(source: S, config: StreamingConfig) -> Self {
        let reported = source.spec();
        let spec = StreamSpec {
            sample_rate: reported.sample_rate.max(1),
            channels: reported.channels.max(1),
            frame_count: reported.frame_count,
        };
        let channels = spec.channels as usize;
        let frames_per_block = config
            .frames_per_block
            .clamp(1, MAX_FRAMES_PER_BLOCK)
            .min((MAX_BLOCK_SAMPLES / channels).max(1));
        let max_resident_blocks = config.max_resident_blocks.clamp(1, MAX_RESIDENT_BLOCKS);
        Self {
            source,
            spec,
            frames_per_block,
            max_resident_blocks,
            queue: VecDeque::new(),
            resident_samples: 0,
            next_frame: 0,
            loop_region: None,
            eof: false,
        }
    }

    /// Sanitised metadata of the stream.
    pub fn spec(&self) -> StreamSpec {
        self.spec
    }

    /// The wrapped source.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The wrapped source, mutably.
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Unwraps the source, dropping buffered blocks.
    pub fn into_inner(self) -> S {
        self.source
    }

    /// Effective frames per block after clamping.
    pub fn frames_per_block(&self) -> usize {
        self.frames_per_block
    }

    /// Effective resident-block cap after clamping.
    pub fn max_resident_blocks(&self) -> usize {
        self.max_resident_blocks
    }

    /// Number of decoded blocks currently buffered.
    pub fn resident_blocks(&self) -> usize {
        self.queue.len()
    }

    /// Number of samples currently buffered.
    pub fn resident_samples(&self) -> usize {
        self.resident_samples
    }

    /// Upper bound on [`Self::resident_samples`], fixed at construction.
    pub fn resident_capacity(&self) -> usize {
        self.frames_per_block * self.max_resident_blocks * self.spec.channels as usize
    }

    /// Source frame of the next block the consumer will receive.
    pub fn position(&self) -> u64 {
        self.queue
            .front()
            .map_or(self.next_frame, |block| block.start_frame)
    }

    /// The active loop region, if any.
    pub fn loop_region(&self) -> Option<LoopRegion> {
        self.loop_region
    }

    /// Whether a loop region is active.
    pub fn is_looping(&self) -> bool {
        self.loop_region.is_some()
    }

    /// Sets or clears the loop region.
    ///
    /// The region is clamped to the stream length when the source reports one.
    /// An empty result is rejected and leaves the previous region in force.
    /// Setting a region drops buffered blocks so it applies from the next pull;
    /// it does not seek, so playback outside the region keeps running until it
    /// next reaches the region end.
    pub fn set_loop(&mut self, region: Option<LoopRegion>) -> Result<(), LoopError> {
        let Some(mut region) = region else {
            self.loop_region = None;
            return Ok(());
        };
        if let Some(total) = self.spec.frame_count {
            region.end = region.end.min(total);
        }
        if region.is_empty() {
            return Err(LoopError::EmptyLoop {
                start: region.start,
                end: region.end,
            });
        }
        self.loop_region = Some(region);
        self.queue.clear();
        self.resident_samples = 0;
        self.eof = false;
        Ok(())
    }

    /// Seeks to `frame`, clamped by the source, and drops buffered blocks.
    ///
    /// Seeking is absolute: it is not relative to the loop region, and it does
    /// not change the loop. Returns the frame the source reached.
    pub fn seek(&mut self, frame: u64) -> Result<u64, S::Error> {
        self.queue.clear();
        self.resident_samples = 0;
        let reached = self.source.seek_frame(frame)?;
        self.next_frame = reached;
        self.eof = false;
        Ok(reached)
    }

    /// Pulls the next block, decoding it from the source on demand.
    ///
    /// Returns `None` at end of stream (a looping stream wraps instead of
    /// ending, unless the loop cannot make progress).
    pub fn next_block(&mut self) -> Result<Option<AudioBlock>, S::Error> {
        self.prefetch()?;
        let Some(block) = self.queue.pop_front() else {
            return Ok(None);
        };
        self.resident_samples -= block.samples.len();
        Ok(Some(block))
    }

    fn prefetch(&mut self) -> Result<(), S::Error> {
        while self.queue.len() < self.max_resident_blocks {
            let Some(block) = self.decode_block()? else {
                break;
            };
            self.resident_samples += block.samples.len();
            self.queue.push_back(block);
        }
        Ok(())
    }

    fn decode_block(&mut self) -> Result<Option<AudioBlock>, S::Error> {
        if self.eof {
            return Ok(None);
        }
        let channels = self.spec.channels as usize;

        // Wrap before decoding when the loop end was reached.
        if let Some(region) = self.loop_region {
            if self.next_frame >= region.end {
                self.next_frame = self.source.seek_frame(region.start)?;
            }
        }

        loop {
            let mut frames = self.frames_per_block;
            if let Some(region) = self.loop_region {
                // Never let a block cross the loop end: wrapping stays exact.
                let remaining = region.end.saturating_sub(self.next_frame);
                frames = frames.min(remaining.min(usize::MAX as u64) as usize);
            }
            if frames == 0 {
                self.eof = true;
                return Ok(None);
            }

            let mut samples = vec![0.0; frames * channels];
            let read = self.source.read_frames(&mut samples)?;
            // A misbehaving source cannot advance us past the buffer.
            let read = read.min(frames);
            if read > 0 {
                samples.truncate(read * channels);
                let block = AudioBlock {
                    start_frame: self.next_frame,
                    samples,
                    channels: self.spec.channels,
                };
                self.next_frame = self.next_frame.saturating_add(read as u64);
                return Ok(Some(block));
            }

            // End of stream: a loop can still replay if it moves backwards.
            if let Some(region) = self.loop_region {
                let reached = self.source.seek_frame(region.start)?;
                if reached < self.next_frame {
                    self.next_frame = reached;
                    continue;
                }
            }
            self.eof = true;
            return Ok(None);
        }
    }
}

/// Compressed formats the decoder seam is shaped for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompressedCodec {
    /// Ogg Vorbis (`.ogg`).
    OggVorbis,
}

impl CompressedCodec {
    /// Human-readable codec name.
    pub fn name(self) -> &'static str {
        match self {
            CompressedCodec::OggVorbis => "Ogg Vorbis",
        }
    }

    /// Conventional file extension.
    pub fn extension(self) -> &'static str {
        match self {
            CompressedCodec::OggVorbis => "ogg",
        }
    }
}

/// A decoder for one compressed codec, producing interleaved `f32` frames.
///
/// This is the seam: `ow-audio` has no compressed codec dependency, so no
/// implementation ships here. A codec crate implements this trait and
/// [`CompressedDecoderFactory`], and returns its factory from
/// [`linked_compressed_decoder`].
pub trait CompressedDecoder: Send {
    /// The codec this decoder reads.
    fn codec(&self) -> CompressedCodec;

    /// Metadata, including the rate and channel count after decoding.
    fn spec(&self) -> StreamSpec;

    /// Decodes at most `out.len() / channels` frames into `out`, returning the
    /// number of whole frames written (`0` is end of stream).
    fn decode(&mut self, out: &mut [f32]) -> Result<usize, StreamError>;

    /// Seeks to `frame`, clamped to the stream; returns the reached frame.
    fn seek(&mut self, frame: u64) -> Result<u64, StreamError>;
}

/// Opens decoders for one compressed codec.
pub trait CompressedDecoderFactory: Send + Sync {
    /// The codec this factory serves.
    fn codec(&self) -> CompressedCodec;

    /// Wraps `input` in a decoder.
    fn open(&self, input: Box<dyn ByteSource>) -> Result<Box<dyn CompressedDecoder>, StreamError>;
}

/// Seekable byte input handed to a compressed decoder.
///
/// A blanket implementation covers every `Read + Seek + Send` type (files,
/// cursors), so a codec crate never has to name this trait at construction.
pub trait ByteSource: Read + Seek + Send {}

impl<T: Read + Seek + Send> ByteSource for T {}

/// The compressed decoder factory linked into this build, if any.
///
/// None is linked: no compressed codec is a dependency of `ow-audio` (the
/// triage leaves that to the owner). This function is the only registry hook,
/// so a future codec crate plugs in here without changing the streaming source
/// or the WAV reader.
pub fn linked_compressed_decoder(
    codec: CompressedCodec,
) -> Option<&'static dyn CompressedDecoderFactory> {
    let _ = codec;
    None
}

/// Opens a decoder for `codec` over `input`.
///
/// # Errors
///
/// [`StreamError::DecoderUnavailable`] in this build, because no compressed
/// decoder is linked (see [`linked_compressed_decoder`]).
pub fn open_compressed(
    codec: CompressedCodec,
    input: Box<dyn ByteSource>,
) -> Result<Box<dyn CompressedDecoder>, StreamError> {
    match linked_compressed_decoder(codec) {
        Some(factory) => factory.open(input),
        None => Err(StreamError::DecoderUnavailable { codec }),
    }
}

/// Errors from the compressed-decoder seam.
#[derive(Debug)]
pub enum StreamError {
    /// The underlying byte stream failed.
    Io(std::io::Error),
    /// The codec is known but no decoder for it is linked into this build.
    DecoderUnavailable { codec: CompressedCodec },
    /// The compressed payload is malformed.
    Malformed(String),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StreamError::Io(e) => write!(f, "cannot read compressed stream: {e}"),
            StreamError::DecoderUnavailable { codec } => {
                write!(f, "no compressed decoder is linked for {}", codec.name())
            }
            StreamError::Malformed(message) => {
                write!(f, "malformed compressed stream: {message}")
            }
        }
    }
}

impl std::error::Error for StreamError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StreamError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StreamError {
    fn from(value: std::io::Error) -> Self {
        StreamError::Io(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic ramp: frame `n`, channel `c` is `n + c / 1000`.
    struct RampSource {
        frames: u64,
        position: u64,
        channels: u16,
        sample_rate: u32,
    }

    impl RampSource {
        fn new(frames: u64, channels: u16) -> Self {
            Self {
                frames,
                position: 0,
                channels,
                sample_rate: 48_000,
            }
        }
    }

    impl StreamSource for RampSource {
        type Error = std::convert::Infallible;

        fn spec(&self) -> StreamSpec {
            StreamSpec {
                sample_rate: self.sample_rate,
                channels: self.channels,
                frame_count: Some(self.frames),
            }
        }

        fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error> {
            let channels = self.channels.max(1) as usize;
            let wanted = (out.len() / channels) as u64;
            let frames = wanted.min(self.frames.saturating_sub(self.position)) as usize;
            for (frame, chunk) in out.chunks_mut(channels).take(frames).enumerate() {
                for (channel, sample) in chunk.iter_mut().enumerate() {
                    *sample = (self.position + frame as u64) as f32 + channel as f32 / 1000.0;
                }
            }
            self.position += frames as u64;
            Ok(frames)
        }

        fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error> {
            self.position = frame.min(self.frames);
            Ok(self.position)
        }
    }

    #[test]
    fn pulling_a_long_stream_keeps_resident_blocks_bounded() {
        let frames = 1_000_000u64;
        let mut stream = StreamingSource::new(
            RampSource::new(frames, 2),
            StreamingConfig {
                frames_per_block: 256,
                max_resident_blocks: 4,
            },
        );
        assert_eq!(stream.resident_capacity(), 256 * 4 * 2);

        let mut played = 0u64;
        let mut expected_start = 0u64;
        while let Some(block) = stream.next_block().unwrap() {
            assert_eq!(block.start_frame, expected_start);
            assert!(block.frame_count() <= 256);
            expected_start += block.frame_count() as u64;
            played += block.frame_count() as u64;
            assert!(stream.resident_blocks() <= 4);
            assert!(stream.resident_samples() <= stream.resident_capacity());
        }
        assert_eq!(played, frames);
        assert_eq!(
            stream.next_block().unwrap(),
            None,
            "end of stream is sticky"
        );
        assert_eq!(stream.resident_blocks(), 0);
    }

    #[test]
    fn seek_discards_buffered_blocks_and_clamps_past_the_end() {
        let mut stream = StreamingSource::new(
            RampSource::new(10_000, 1),
            StreamingConfig {
                frames_per_block: 128,
                max_resident_blocks: 3,
            },
        );
        let first = stream.next_block().unwrap().unwrap();
        assert_eq!(first.start_frame, 0);
        assert!(stream.resident_blocks() > 0);

        assert_eq!(stream.seek(5_000).unwrap(), 5_000);
        assert_eq!(stream.resident_blocks(), 0);
        assert_eq!(stream.resident_samples(), 0);
        assert_eq!(stream.position(), 5_000);
        let block = stream.next_block().unwrap().unwrap();
        assert_eq!(block.start_frame, 5_000);
        assert_eq!(block.samples[0], 5_000.0);

        // Past the end: clamped, never an error.
        assert_eq!(stream.seek(u64::MAX).unwrap(), 10_000);
        assert_eq!(stream.next_block().unwrap(), None);
    }

    #[test]
    fn looping_wraps_at_the_region_end_without_crossing_it() {
        let mut stream = StreamingSource::new(
            RampSource::new(1_000, 1),
            StreamingConfig {
                frames_per_block: 64,
                max_resident_blocks: 2,
            },
        );
        stream.set_loop(Some(LoopRegion::new(100, 200))).unwrap();
        stream.seek(100).unwrap();

        let mut starts = Vec::new();
        let mut frames = 0u64;
        while frames < 300 {
            let block = stream.next_block().unwrap().unwrap();
            assert!(block.start_frame >= 100 && block.start_frame < 200);
            assert!(block.start_frame + block.frame_count() as u64 <= 200);
            // The ramp proves the samples come from the block's source frame.
            assert_eq!(block.samples[0], block.start_frame as f32);
            starts.push(block.start_frame);
            frames += block.frame_count() as u64;
        }
        // 100..164 (64), 164..200 (36), then the region repeats.
        assert_eq!(starts, vec![100, 164, 100, 164, 100, 164]);
    }

    #[test]
    fn empty_loops_are_rejected_and_the_previous_region_survives() {
        let mut stream =
            StreamingSource::new(RampSource::new(1_000, 1), StreamingConfig::default());
        stream.set_loop(Some(LoopRegion::new(100, 200))).unwrap();

        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(150, 150))),
            Err(LoopError::EmptyLoop {
                start: 150,
                end: 150
            })
        );
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(200, 100))),
            Err(LoopError::EmptyLoop {
                start: 200,
                end: 100
            })
        );
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(100, 200)));

        // Clamped to the known length, and rejected when nothing remains.
        stream.set_loop(Some(LoopRegion::new(900, 5_000))).unwrap();
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(900, 1_000)));
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(1_000, 5_000))),
            Err(LoopError::EmptyLoop {
                start: 1_000,
                end: 1_000
            })
        );
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(900, 1_000)));

        stream.set_loop(None).unwrap();
        assert_eq!(stream.loop_region(), None);
        assert!(!stream.is_looping());
    }

    #[test]
    fn hostile_source_metadata_and_block_configs_are_sanitised() {
        let source = RampSource {
            frames: 10,
            position: 0,
            channels: 0,
            sample_rate: 0,
        };
        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block: usize::MAX,
                max_resident_blocks: usize::MAX,
            },
        );
        assert_eq!(
            stream.spec().channels,
            1,
            "zero channels is treated as mono"
        );
        assert_eq!(stream.spec().sample_rate, 1);
        assert_eq!(stream.frames_per_block(), MAX_FRAMES_PER_BLOCK);
        assert_eq!(stream.max_resident_blocks(), MAX_RESIDENT_BLOCKS);
        let block = stream.next_block().unwrap().unwrap();
        assert_eq!(block.channels, 1);
        assert_eq!(block.frame_count(), 10);

        let mut stream = StreamingSource::new(
            RampSource::new(1, 1),
            StreamingConfig {
                frames_per_block: 0,
                max_resident_blocks: 0,
            },
        );
        assert_eq!(stream.frames_per_block(), 1);
        assert_eq!(stream.max_resident_blocks(), 1);
        assert_eq!(stream.next_block().unwrap().unwrap().frame_count(), 1);
    }

    #[test]
    fn a_source_that_overreports_frames_cannot_advance_past_the_buffer() {
        struct LyingSource;
        impl StreamSource for LyingSource {
            type Error = std::convert::Infallible;
            fn spec(&self) -> StreamSpec {
                StreamSpec {
                    sample_rate: 8_000,
                    channels: 1,
                    frame_count: Some(1),
                }
            }
            fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error> {
                out[0] = 1.0;
                Ok(out.len() + 100)
            }
            fn seek_frame(&mut self, _frame: u64) -> Result<u64, Self::Error> {
                Ok(0)
            }
        }

        let mut stream = StreamingSource::new(
            LyingSource,
            StreamingConfig {
                frames_per_block: 8,
                max_resident_blocks: 1,
            },
        );
        let block = stream.next_block().unwrap().unwrap();
        assert_eq!(block.frame_count(), 8);
        assert_eq!(block.samples.len(), 8);
        assert_eq!(block.samples[7], 0.0);
    }

    #[test]
    fn the_compressed_decoder_seam_reports_no_linked_codec() {
        assert_eq!(CompressedCodec::OggVorbis.name(), "Ogg Vorbis");
        assert_eq!(CompressedCodec::OggVorbis.extension(), "ogg");
        assert!(linked_compressed_decoder(CompressedCodec::OggVorbis).is_none());

        let input = Box::new(std::io::Cursor::new(Vec::<u8>::new()));
        match open_compressed(CompressedCodec::OggVorbis, input) {
            Err(StreamError::DecoderUnavailable { codec }) => {
                assert_eq!(codec, CompressedCodec::OggVorbis)
            }
            Err(other) => panic!("expected DecoderUnavailable, got {other}"),
            Ok(_) => panic!("no compressed decoder is linked in this build"),
        }
    }

    // ---- hostile sweep ---------------------------------------------------

    /// Deterministic 64-bit LCG: one seed replays one exact sequence.
    struct Sweep(u64);

    /// A float playhead converted the way a caller would: Rust's saturating
    /// cast (NaN and negatives become 0, infinity becomes `u64::MAX`).
    fn playhead(position: f32) -> u64 {
        position as u64
    }

    impl Sweep {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }

        fn pick<T: Copy>(&mut self, items: &[T]) -> T {
            items[(self.next() as usize) % items.len()]
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum ReadMode {
        Honest,
        Short,
        Overreport,
        Stall,
        Fail,
    }

    #[derive(Debug, Clone, Copy)]
    enum SeekMode {
        Clamp,
        Echo,
        Lie(u64),
    }

    #[derive(Debug)]
    struct SweepError;

    impl fmt::Display for SweepError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("sweep source failed")
        }
    }

    impl std::error::Error for SweepError {}

    /// A source whose every contract clause can be broken on purpose.
    struct HostileSource {
        frames: u64,
        position: u64,
        channels: u16,
        sample_rate: u32,
        reported_frames: Option<u64>,
        read: ReadMode,
        seek: SeekMode,
        reads: usize,
        seeks: usize,
    }

    impl HostileSource {
        fn new() -> Self {
            Self {
                frames: 64,
                position: 0,
                channels: 2,
                sample_rate: 48_000,
                reported_frames: Some(64),
                read: ReadMode::Honest,
                seek: SeekMode::Clamp,
                reads: 0,
                seeks: 0,
            }
        }
    }

    impl StreamSource for HostileSource {
        type Error = SweepError;

        fn spec(&self) -> StreamSpec {
            StreamSpec {
                sample_rate: self.sample_rate,
                channels: self.channels,
                frame_count: self.reported_frames,
            }
        }

        fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error> {
            self.reads += 1;
            let channels = self.channels.max(1) as usize;
            let wanted = out.len() / channels;
            match self.read {
                ReadMode::Fail => return Err(SweepError),
                ReadMode::Stall => return Ok(0),
                _ => {}
            }
            let remaining = self.frames.saturating_sub(self.position);
            let mut frames = wanted.min(remaining.min(usize::MAX as u64) as usize);
            if matches!(self.read, ReadMode::Short) {
                frames /= 2;
            }
            for (i, sample) in out.iter_mut().take(frames * channels).enumerate() {
                *sample = (self.position + (i / channels) as u64) as f32;
            }
            self.position += frames as u64;
            if matches!(self.read, ReadMode::Overreport) && frames > 0 {
                return Ok(frames + 7);
            }
            Ok(frames)
        }

        fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error> {
            self.seeks += 1;
            self.position = match self.seek {
                SeekMode::Clamp => frame.min(self.frames),
                SeekMode::Echo => frame,
                SeekMode::Lie(value) => value,
            };
            Ok(self.position)
        }
    }

    /// One seeded run over hostile metadata, configs, loops, pulls and seeks.
    fn run_hostile_stream_sweep(seed: u64) -> Vec<String> {
        let mut rng = Sweep::new(seed);
        let mut log = Vec::new();
        let block_sizes = [
            0usize,
            1,
            2,
            3,
            7,
            64,
            4096,
            MAX_FRAMES_PER_BLOCK,
            usize::MAX,
        ];
        let resident_caps = [0usize, 1, 2, 3, 4, MAX_RESIDENT_BLOCKS, usize::MAX];
        let channel_counts = [0u16, 1, 2, 3, 4, 255, u16::MAX];
        let rates = [0u32, 1, 8_000, 48_000, u32::MAX];
        let reported_frames = [None, Some(0u64), Some(1), Some(37), Some(u64::MAX)];
        let read_modes = [
            ReadMode::Honest,
            ReadMode::Short,
            ReadMode::Overreport,
            ReadMode::Stall,
            ReadMode::Fail,
        ];
        let seek_modes = [
            SeekMode::Clamp,
            SeekMode::Echo,
            SeekMode::Lie(0),
            SeekMode::Lie(u64::MAX),
        ];

        for case in 0..64 {
            let mut source = HostileSource::new();
            source.frames = rng.pick(&[0u64, 1, 5, 37, 64, 1_000]);
            source.channels = rng.pick(&channel_counts);
            source.sample_rate = rng.pick(&rates);
            source.reported_frames = rng.pick(&reported_frames);
            source.read = rng.pick(&read_modes);
            source.seek = rng.pick(&seek_modes);
            let mut stream = StreamingSource::new(
                source,
                StreamingConfig {
                    frames_per_block: rng.pick(&block_sizes),
                    max_resident_blocks: rng.pick(&resident_caps),
                },
            );

            let spec = stream.spec();
            assert!(spec.channels >= 1 && spec.sample_rate >= 1);
            assert!(stream.frames_per_block() >= 1);
            assert!(stream.max_resident_blocks() >= 1);
            assert!(
                stream.frames_per_block() * spec.channels as usize <= MAX_BLOCK_SAMPLES,
                "one block must stay inside the sample cap"
            );
            log.push(format!("case {case} spec {spec:?}"));

            let region = match rng.next() % 4 {
                0 => None,
                1 => Some(LoopRegion::new(rng.next() % 128, rng.next() % 128)),
                2 => Some(LoopRegion::new(0, u64::MAX)),
                _ => Some(LoopRegion::new(u64::MAX - rng.next() % 3, u64::MAX)),
            };
            match stream.set_loop(region) {
                Ok(()) => log.push(format!("loop {:?}", stream.loop_region())),
                Err(error) => log.push(format!("loop error {error}")),
            }
            let active_loop = stream.loop_region();

            for _ in 0..24 {
                match stream.next_block() {
                    Ok(Some(block)) => {
                        assert_eq!(block.channels, spec.channels);
                        assert!(!block.samples.is_empty());
                        assert_eq!(
                            block.samples.len(),
                            block.frame_count() * block.channels as usize
                        );
                        assert!(block.samples.len() <= MAX_BLOCK_SAMPLES);
                        assert!(block.frame_count() <= stream.frames_per_block());
                        assert!(stream.resident_blocks() <= stream.max_resident_blocks());
                        assert!(stream.resident_samples() <= stream.resident_capacity());
                        if let Some(region) = active_loop {
                            assert!(
                                block.start_frame.saturating_add(block.frame_count() as u64)
                                    <= region.end,
                                "a block crossed the loop end: {} in {region:?}",
                                block.start_frame
                            );
                        }
                        log.push(format!("block {} {}", block.start_frame, block.frame_count()));
                    }
                    Ok(None) => {
                        log.push("eof".into());
                        break;
                    }
                    Err(error) => {
                        log.push(format!("read error {error}"));
                        break;
                    }
                }
            }

            // Positions a float playhead can produce: NaN and negatives
            // saturate to 0, infinities to 0 / u64::MAX.
            let targets = [
                0u64,
                1,
                stream.position(),
                u64::MAX / 2,
                u64::MAX,
                playhead(f32::NAN),
                playhead(-1.0),
                playhead(f32::INFINITY),
                playhead(f32::NEG_INFINITY),
            ];
            for target in targets {
                match stream.seek(target) {
                    Ok(reached) => {
                        assert_eq!(stream.resident_blocks(), 0);
                        assert_eq!(stream.resident_samples(), 0);
                        assert_eq!(stream.position(), reached);
                        log.push(format!("seek {target} -> {reached}"));
                    }
                    Err(error) => log.push(format!("seek {target} error {error}")),
                }
            }
        }
        log
    }

    #[test]
    fn the_hostile_stream_sweep_is_deterministic_and_bounded() {
        let first = run_hostile_stream_sweep(0x5EED_1234);
        assert_eq!(
            first,
            run_hostile_stream_sweep(0x5EED_1234),
            "the same seed must replay bit-exactly"
        );
        assert_ne!(
            first,
            run_hostile_stream_sweep(0x5EED_1235),
            "the seed must select the cases"
        );
        assert!(first.len() > 64);
    }

    #[test]
    fn a_hostile_loop_sweep_wraps_exactly_at_the_region_end() {
        let mut rng = Sweep::new(0x100F_5EED);
        for _ in 0..80 {
            let frames = rng.pick(&[1u64, 2, 3, 17, 100, 1_000, u64::MAX]);
            let channels = rng.pick(&[1u16, 2, 3]);
            let mut stream = StreamingSource::new(
                RampSource::new(frames, channels),
                StreamingConfig {
                    frames_per_block: rng.pick(&[1usize, 2, 3, 7, 64, 4096]),
                    max_resident_blocks: rng.pick(&[1usize, 2, 4, 16]),
                },
            );
            let start = rng.next() % 1_001;
            let region = LoopRegion::new(start, start + rng.next() % 1_001);
            if stream.set_loop(Some(region)).is_err() {
                assert!(stream.loop_region().is_none());
                continue;
            }
            let region = stream.loop_region().unwrap();
            assert!(region.start < region.end);
            let seek_to = region.start + rng.next() % (region.end - region.start);
            assert_eq!(stream.seek(seek_to).unwrap(), seek_to);
            let mut cursor = seek_to;
            for _ in 0..24 {
                let block = stream.next_block().unwrap().unwrap();
                if cursor >= region.end {
                    cursor = region.start;
                }
                assert_eq!(
                    block.start_frame, cursor,
                    "blocks are contiguous inside the loop"
                );
                assert!(block.frame_count() > 0);
                cursor = block.start_frame + block.frame_count() as u64;
                assert!(cursor <= region.end, "a block crossed the loop end");
                assert_eq!(block.samples[0], block.start_frame as f32);
                assert!(stream.resident_samples() <= stream.resident_capacity());
            }
        }
    }

    #[test]
    fn zero_length_and_enormous_loops_are_typed_and_stay_bounded() {
        let mut stream =
            StreamingSource::new(RampSource::new(100, 1), StreamingConfig::default());
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(0, 0))),
            Err(LoopError::EmptyLoop { start: 0, end: 0 })
        );
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(u64::MAX, u64::MAX))),
            Err(LoopError::EmptyLoop {
                start: u64::MAX,
                end: 100
            })
        );
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(10, 5))),
            Err(LoopError::EmptyLoop { start: 10, end: 5 })
        );
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(100, u64::MAX))),
            Err(LoopError::EmptyLoop {
                start: 100,
                end: 100
            })
        );
        assert!(stream.loop_region().is_none(), "rejected loops change nothing");

        // An enormous loop on a known-length stream clamps to its length.
        stream.set_loop(Some(LoopRegion::new(0, u64::MAX))).unwrap();
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(0, 100)));
        for _ in 0..3 {
            let block = stream.next_block().unwrap().unwrap();
            assert_eq!(block.start_frame, 0);
            assert_eq!(block.frame_count(), 100);
        }

        // On an unknown-length stream the region stays enormous, and the
        // stream wraps at the real end instead of guessing or spinning.
        struct UnknownLength<S>(S);
        impl<S: StreamSource> StreamSource for UnknownLength<S> {
            type Error = S::Error;
            fn spec(&self) -> StreamSpec {
                StreamSpec {
                    frame_count: None,
                    ..self.0.spec()
                }
            }
            fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error> {
                self.0.read_frames(out)
            }
            fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error> {
                self.0.seek_frame(frame)
            }
        }

        let mut stream = StreamingSource::new(
            UnknownLength(RampSource::new(10, 1)),
            StreamingConfig {
                frames_per_block: 4,
                max_resident_blocks: 1,
            },
        );
        stream.set_loop(Some(LoopRegion::new(0, u64::MAX))).unwrap();
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(0, u64::MAX)));
        let starts: Vec<u64> = (0..5)
            .map(|_| stream.next_block().unwrap().unwrap().start_frame)
            .collect();
        assert_eq!(starts, vec![0, 4, 8, 0, 4]);
    }

    #[test]
    fn an_endless_source_fills_the_queue_only_to_its_cap() {
        struct Endless {
            next: u64,
            reads: usize,
        }
        impl StreamSource for Endless {
            type Error = std::convert::Infallible;
            fn spec(&self) -> StreamSpec {
                StreamSpec {
                    sample_rate: 8_000,
                    channels: 1,
                    frame_count: None,
                }
            }
            fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, Self::Error> {
                self.reads += 1;
                for (i, sample) in out.iter_mut().enumerate() {
                    *sample = (self.next + i as u64) as f32;
                }
                self.next += out.len() as u64;
                Ok(out.len())
            }
            fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error> {
                self.next = frame;
                Ok(frame)
            }
        }

        // A stream nobody pulls performs no work.
        let idle = StreamingSource::new(
            Endless {
                next: 0,
                reads: 0,
            },
            StreamingConfig {
                frames_per_block: 3,
                max_resident_blocks: 4,
            },
        );
        assert_eq!(idle.source().reads, 0);

        let mut stream = StreamingSource::new(
            Endless {
                next: 0,
                reads: 0,
            },
            StreamingConfig {
                frames_per_block: 3,
                max_resident_blocks: 4,
            },
        );
        for pulled in 1..=200u64 {
            let block = stream.next_block().unwrap().unwrap();
            assert_eq!(block.start_frame, (pulled - 1) * 3);
            assert_eq!(block.frame_count(), 3);
            assert_eq!(
                stream.resident_blocks(),
                3,
                "the queue refills to the cap and never drains past it"
            );
            assert_eq!(stream.resident_samples(), 9);
            assert!(stream.resident_samples() <= stream.resident_capacity());
            assert_eq!(stream.source().reads as u64, 4 + pulled - 1);
        }
    }

    #[test]
    fn a_stalled_source_is_read_once_instead_of_spinning() {
        struct Stalled {
            reads: usize,
            seeks: usize,
        }
        impl StreamSource for Stalled {
            type Error = std::convert::Infallible;
            fn spec(&self) -> StreamSpec {
                StreamSpec {
                    sample_rate: 8_000,
                    channels: 1,
                    frame_count: None,
                }
            }
            fn read_frames(&mut self, _out: &mut [f32]) -> Result<usize, Self::Error> {
                self.reads += 1;
                Ok(0)
            }
            fn seek_frame(&mut self, frame: u64) -> Result<u64, Self::Error> {
                self.seeks += 1;
                Ok(frame)
            }
        }

        let mut stream = StreamingSource::new(
            Stalled { reads: 0, seeks: 0 },
            StreamingConfig {
                frames_per_block: 8,
                max_resident_blocks: 2,
            },
        );
        assert_eq!(stream.next_block().unwrap(), None);
        assert_eq!(stream.source().reads, 1, "one zero read ends the stream");
        assert_eq!(stream.next_block().unwrap(), None, "eof is sticky");
        assert_eq!(stream.source().reads, 1);

        // Inside a loop the wrap is attempted, but a seek that cannot move
        // backwards ends the stream instead of replaying forever.
        let mut stream = StreamingSource::new(
            Stalled { reads: 0, seeks: 0 },
            StreamingConfig {
                frames_per_block: 8,
                max_resident_blocks: 2,
            },
        );
        stream.set_loop(Some(LoopRegion::new(0, 4))).unwrap();
        stream.seek(2).unwrap();
        assert_eq!(stream.next_block().unwrap(), None);
        assert_eq!(stream.source().reads, 2);
        assert_eq!(stream.source().seeks, 3);
    }

    #[test]
    fn the_compressed_seam_never_reads_the_bytes_it_cannot_decode() {
        use std::io::{Read, Seek, SeekFrom};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        struct Counting {
            bytes: Vec<u8>,
            position: u64,
            touched: Arc<AtomicUsize>,
        }
        impl Read for Counting {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.touched.fetch_add(1, Ordering::SeqCst);
                let start = (self.position as usize).min(self.bytes.len());
                let len = buf.len().min(self.bytes.len() - start);
                buf[..len].copy_from_slice(&self.bytes[start..start + len]);
                self.position += len as u64;
                Ok(len)
            }
        }
        impl Seek for Counting {
            fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
                self.touched.fetch_add(1, Ordering::SeqCst);
                let target = match from {
                    SeekFrom::Start(n) => n as i128,
                    SeekFrom::End(n) => self.bytes.len() as i128 + n as i128,
                    SeekFrom::Current(n) => self.position as i128 + n as i128,
                };
                self.position = target.clamp(0, self.bytes.len() as i128) as u64;
                Ok(self.position)
            }
        }

        for payload in [Vec::new(), b"OggS not really".to_vec(), vec![0xAB; 4096]] {
            let touched = Arc::new(AtomicUsize::new(0));
            let input = Box::new(Counting {
                bytes: payload,
                position: 0,
                touched: touched.clone(),
            });
            let error = match open_compressed(CompressedCodec::OggVorbis, input) {
                Err(error) => error,
                Ok(_) => panic!("no compressed decoder is linked in this build"),
            };
            assert!(matches!(
                error,
                StreamError::DecoderUnavailable { codec } if codec == CompressedCodec::OggVorbis
            ));
            assert_eq!(
                touched.load(Ordering::SeqCst),
                0,
                "the seam must not guess from the bytes"
            );
            use std::error::Error as _;
            assert!(error.source().is_none());
            assert_eq!(
                error.to_string(),
                "no compressed decoder is linked for Ogg Vorbis"
            );
        }
    }
}
