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
}
