//! RIFF/WAVE decoder.
//!
//! Decodes the PCM and IEEE-float WAV files the engine can load through
//! `ow-asset` into the interleaved `f32` samples stored in [`Sound`], and
//! streams the same files through [`WavStream`] without holding them in
//! memory. Both paths share one header parser and one sample decoder, so they
//! accept and reject exactly the same files. Compressed WAV payloads (ADPCM,
//! MP3, ...) are rejected with a clear error instead of being played as noise.

use std::fmt;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::sound::{Sound, SoundFormat};
use crate::stream::{StreamSource, StreamSpec};

#[derive(Debug)]
pub enum WavError {
    Io(std::io::Error),
    TooShort,
    NotRiff,
    NotWave,
    MissingFmt,
    MissingData,
    UnsupportedFormat(u16),
    UnsupportedBits(u16),
    /// The declared block alignment cannot describe whole frames.
    ///
    /// This is a separate variant because the bit depth is *not* the fault: a
    /// reader handed [`WavError::UnsupportedBits`] would go and check a field
    /// that is correct. The measured header values are carried so the report
    /// names the fields that are actually wrong.
    BlockAlign {
        /// Bytes per frame declared in `fmt` (`nBlockAlign`).
        block_align: u16,
        /// Sample rate declared in `fmt`.
        sample_rate: u32,
        /// Channel count declared in `fmt`.
        channels: u16,
        /// Declared size of the `data` chunk in bytes.
        data_len: usize,
    },
    InvalidChannels(u16),
    InvalidSampleRate(u32),
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WavError::Io(e) => write!(f, "cannot read WAV file: {e}"),
            WavError::TooShort => f.write_str("WAV file is truncated"),
            WavError::NotRiff => f.write_str("not a RIFF container"),
            WavError::NotWave => f.write_str("RIFF container is not WAVE"),
            WavError::MissingFmt => f.write_str("WAV file has no fmt chunk"),
            WavError::MissingData => f.write_str("WAV file has no data chunk"),
            WavError::UnsupportedFormat(tag) => write!(f, "unsupported WAV codec tag {tag:#06x}"),
            WavError::UnsupportedBits(bits) => write!(f, "unsupported WAV bit depth {bits}"),
            WavError::BlockAlign {
                block_align,
                sample_rate,
                channels,
                data_len,
            } => write!(
                f,
                "WAV block alignment is not frame aligned: {block_align}-byte blocks, \
                 {channels} channel(s) at {sample_rate} Hz, {data_len} data bytes"
            ),
            WavError::InvalidChannels(ch) => write!(f, "invalid WAV channel count {ch}"),
            WavError::InvalidSampleRate(rate) => write!(f, "invalid WAV sample rate {rate}"),
        }
    }
}

impl std::error::Error for WavError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WavError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for WavError {
    fn from(value: std::io::Error) -> Self {
        WavError::Io(value)
    }
}

#[derive(Debug, Clone, Copy)]
struct Fmt {
    tag: u16,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    bits: u16,
}

/// Reads and decodes a WAV file, naming the sound after the file stem.
pub fn decode_wav_file(path: &Path) -> Result<Sound, WavError> {
    let bytes = std::fs::read(path)?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("wav");
    decode_wav_named(name, &bytes)
}

/// Decodes a WAV file already in memory, naming the sound `"wav"`.
pub fn decode_wav(bytes: &[u8]) -> Result<Sound, WavError> {
    decode_wav_named("wav", bytes)
}

/// Decodes a WAV file already in memory.
pub fn decode_wav_named(name: impl Into<String>, bytes: &[u8]) -> Result<Sound, WavError> {
    if bytes.len() < 12 {
        return Err(WavError::TooShort);
    }
    if &bytes[0..4] != b"RIFF" {
        return Err(WavError::NotRiff);
    }
    if &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWave);
    }

    let mut fmt: Option<Fmt> = None;
    let mut data: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let end = match start.checked_add(size) {
            Some(end) => end,
            None => return Err(WavError::TooShort),
        };
        if end > bytes.len() {
            return Err(WavError::TooShort);
        }
        let chunk = &bytes[start..end];
        match id {
            b"fmt " => fmt = Some(parse_fmt(chunk)?),
            b"data" => data = Some(chunk),
            _ => {}
        }
        // RIFF chunks are word-aligned.
        offset = end + (size & 1);
    }

    let fmt = fmt.ok_or(WavError::MissingFmt)?;
    let data = data.ok_or(WavError::MissingData)?;

    // Validates the channel count, sample rate, block alignment and the
    // codec/depth pair up front: an empty data chunk would otherwise skip
    // `decode_sample` and let an unsupported depth through.
    let (bytes_per_sample, format) = frame_layout(&fmt, data.len())?;

    // `block_align >= frame_size` bounds the frame count by the data length,
    // so this allocation is proportional to the input, never to the header.
    let frames = data.len() / fmt.block_align as usize;
    let mut samples = Vec::with_capacity(frames * fmt.channels as usize);
    for frame in 0..frames {
        let base = frame * fmt.block_align as usize;
        for channel in 0..fmt.channels as usize {
            let at = base + channel * bytes_per_sample;
            let raw = &data[at..at + bytes_per_sample];
            samples.push(decode_sample(raw, fmt.tag, fmt.bits)?);
        }
    }

    Ok(Sound::new(name, format, fmt.sample_rate, fmt.channels).with_samples(samples))
}

/// Most bytes ever read from a `fmt` chunk when streaming.
///
/// 40 bytes covers the 16-byte base plus the 24-byte WAVE_FORMAT_EXTENSIBLE
/// extension; anything larger is skipped with a seek instead of allocated.
const MAX_FMT_BYTES: usize = 40;

/// Bytes per sample and the stored sample format, validated from a `fmt`
/// chunk. `data_len` only feeds the [`WavError::BlockAlign`] report.
fn frame_layout(fmt: &Fmt, data_len: usize) -> Result<(usize, SoundFormat), WavError> {
    if fmt.channels == 0 {
        return Err(WavError::InvalidChannels(fmt.channels));
    }
    if fmt.sample_rate == 0 {
        return Err(WavError::InvalidSampleRate(fmt.sample_rate));
    }
    let bytes_per_sample = (fmt.bits as usize).div_ceil(8);
    if bytes_per_sample == 0 {
        return Err(WavError::UnsupportedBits(fmt.bits));
    }
    let frame_size = bytes_per_sample * fmt.channels as usize;
    if frame_size == 0 || (fmt.block_align as usize) < frame_size {
        // The depth is fine; the declared block cannot hold one frame. Report
        // the alignment and the measured header values, not the bit depth.
        return Err(WavError::BlockAlign {
            block_align: fmt.block_align,
            sample_rate: fmt.sample_rate,
            channels: fmt.channels,
            data_len,
        });
    }
    let format = sound_format(fmt.tag, fmt.bits)?;
    Ok((bytes_per_sample, format))
}

/// A WAV file streamed from a seekable reader.
///
/// Opening reads only the header; frames are decoded on demand into the
/// caller's buffer, so resident memory does not grow with the file. Header
/// validation and sample decoding are shared with [`decode_wav_named`]: both
/// accept and reject exactly the same files.
#[derive(Debug)]
pub struct WavStream<R> {
    reader: R,
    /// Absolute byte offset of the (last) `data` chunk payload.
    data_start: u64,
    frame_count: u64,
    /// Bytes per frame in `data` (`nBlockAlign`).
    block_align: usize,
    bytes_per_sample: usize,
    channels: u16,
    sample_rate: u32,
    tag: u16,
    bits: u16,
    format: SoundFormat,
    position: u64,
    /// Reused read buffer, at most one block long.
    raw: Vec<u8>,
}

impl<R: Read + Seek> WavStream<R> {
    /// Opens a WAV stream, reading and validating only the header.
    ///
    /// Header errors match [`decode_wav_named`] exactly. The reader must be
    /// seekable so chunks can be skipped without reading them.
    pub fn new(mut reader: R) -> Result<Self, WavError> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;

        let mut riff = [0u8; 12];
        read_exact_or_too_short(&mut reader, &mut riff)?;
        if &riff[0..4] != b"RIFF" {
            return Err(WavError::NotRiff);
        }
        if &riff[8..12] != b"WAVE" {
            return Err(WavError::NotWave);
        }

        let mut fmt: Option<Fmt> = None;
        let mut data: Option<(u64, u64)> = None;
        let mut offset = 12u64;
        while offset.checked_add(8).is_some_and(|end| end <= file_len) {
            reader.seek(SeekFrom::Start(offset))?;
            let mut header = [0u8; 8];
            read_exact_or_too_short(&mut reader, &mut header)?;
            let id = [header[0], header[1], header[2], header[3]];
            let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
            let start = offset + 8;
            // Absurd sizes overflow or run past the file: rejected, exactly
            // like the in-memory decoder's slice bounds check.
            let end = start.checked_add(size).ok_or(WavError::TooShort)?;
            if end > file_len {
                return Err(WavError::TooShort);
            }
            match &id {
                b"fmt " => {
                    // Read at most what `parse_fmt` can use; a hostile `fmt`
                    // chunk size never drives the allocation.
                    let want = size.min(MAX_FMT_BYTES as u64) as usize;
                    let mut chunk = vec![0u8; want];
                    read_exact_or_too_short(&mut reader, &mut chunk)?;
                    fmt = Some(parse_fmt(&chunk)?);
                }
                b"data" => data = Some((start, size)),
                _ => {}
            }
            // RIFF chunks are word-aligned.
            offset = end.saturating_add(size & 1);
        }

        let fmt = fmt.ok_or(WavError::MissingFmt)?;
        let (data_start, data_len) = data.ok_or(WavError::MissingData)?;
        let data_len_usize = usize::try_from(data_len).unwrap_or(usize::MAX);
        let (bytes_per_sample, format) = frame_layout(&fmt, data_len_usize)?;
        let block_align = fmt.block_align as usize;
        Ok(Self {
            reader,
            data_start,
            frame_count: data_len / block_align as u64,
            block_align,
            bytes_per_sample,
            channels: fmt.channels,
            sample_rate: fmt.sample_rate,
            tag: fmt.tag,
            bits: fmt.bits,
            format,
            position: 0,
            raw: Vec::new(),
        })
    }

    /// Total whole frames in the `data` chunk.
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Current frame cursor.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Interleaved channel count.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Stored sample format.
    pub fn format(&self) -> SoundFormat {
        self.format
    }
}

impl<'a> WavStream<std::io::Cursor<&'a [u8]>> {
    /// Opens a WAV stream over an in-memory slice.
    pub fn from_slice(bytes: &'a [u8]) -> Result<Self, WavError> {
        Self::new(std::io::Cursor::new(bytes))
    }
}

impl<R: Read + Seek> StreamSource for WavStream<R> {
    type Error = WavError;

    fn spec(&self) -> StreamSpec {
        StreamSpec {
            sample_rate: self.sample_rate,
            channels: self.channels,
            frame_count: Some(self.frame_count),
        }
    }

    fn read_frames(&mut self, out: &mut [f32]) -> Result<usize, WavError> {
        let channels = self.channels as usize;
        if channels == 0 || out.is_empty() {
            return Ok(0);
        }
        let remaining = self.frame_count.saturating_sub(self.position);
        let mut frames = ((out.len() / channels) as u64).min(remaining) as usize;
        if frames == 0 {
            return Ok(0);
        }
        // Keep one read's byte count representable on 32-bit targets.
        frames = frames.min(usize::MAX / self.block_align);
        if frames == 0 {
            return Ok(0);
        }
        let byte_len = frames * self.block_align;
        let offset = self
            .position
            .checked_mul(self.block_align as u64)
            .and_then(|relative| self.data_start.checked_add(relative))
            .ok_or(WavError::TooShort)?;
        self.reader.seek(SeekFrom::Start(offset))?;
        self.raw.resize(byte_len, 0);
        // The data chunk was validated against the file at open, so this only
        // fails if the file shrank underneath us: reported, not guessed.
        self.reader.read_exact(&mut self.raw)?;

        let mut written = 0;
        let frame_samples = channels * self.bytes_per_sample;
        for frame in self.raw.chunks_exact(self.block_align) {
            for sample in frame[..frame_samples].chunks_exact(self.bytes_per_sample) {
                out[written] = decode_sample(sample, self.tag, self.bits)?;
                written += 1;
            }
        }
        self.position += frames as u64;
        Ok(frames)
    }

    fn seek_frame(&mut self, frame: u64) -> Result<u64, WavError> {
        // Clamped and lazy (the next read seeks): a seek past the end lands on
        // the last frame instead of failing.
        self.position = frame.min(self.frame_count);
        Ok(self.position)
    }
}

/// Reads exactly `buf.len()` bytes, reporting a short reader as
/// [`WavError::TooShort`] like the in-memory decoder's slice bounds checks.
fn read_exact_or_too_short(reader: &mut impl Read, buf: &mut [u8]) -> Result<(), WavError> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => return Err(WavError::TooShort),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(WavError::Io(e)),
        }
    }
    Ok(())
}

/// Maps a codec tag and bit depth to the stored sample format, rejecting
/// combinations [`decode_sample`] cannot read.
fn sound_format(tag: u16, bits: u16) -> Result<SoundFormat, WavError> {
    match tag {
        1 => match bits {
            8 => Ok(SoundFormat::PCM8),
            16 => Ok(SoundFormat::PCM16),
            24 => Ok(SoundFormat::PCM24),
            32 => Ok(SoundFormat::PCM32),
            bits => Err(WavError::UnsupportedBits(bits)),
        },
        // 64-bit floats are widened/narrowed to the stored `f32`.
        3 => match bits {
            32 | 64 => Ok(SoundFormat::Float32),
            bits => Err(WavError::UnsupportedBits(bits)),
        },
        tag => Err(WavError::UnsupportedFormat(tag)),
    }
}

fn parse_fmt(chunk: &[u8]) -> Result<Fmt, WavError> {
    if chunk.len() < 16 {
        return Err(WavError::MissingFmt);
    }
    let mut tag = u16::from_le_bytes([chunk[0], chunk[1]]);
    let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
    let sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
    let block_align = u16::from_le_bytes([chunk[12], chunk[13]]);
    let bits = u16::from_le_bytes([chunk[14], chunk[15]]);

    // WAVE_FORMAT_EXTENSIBLE: the real codec is the first word of the
    // SubFormat GUID, 24 bytes into the extension.
    if tag == 0xFFFE && chunk.len() >= 40 {
        tag = u16::from_le_bytes([chunk[24], chunk[25]]);
    }

    Ok(Fmt {
        tag,
        channels,
        sample_rate,
        block_align,
        bits,
    })
}

fn decode_sample(raw: &[u8], tag: u16, bits: u16) -> Result<f32, WavError> {
    match tag {
        1 => match bits {
            8 => Ok((raw[0] as f32 - 128.0) / 128.0),
            16 => Ok(i16::from_le_bytes([raw[0], raw[1]]) as f32 / 32768.0),
            24 => {
                let v = (raw[0] as i32) | ((raw[1] as i32) << 8) | ((raw[2] as i32) << 16);
                let v = (v << 8) >> 8;
                Ok(v as f32 / 8_388_608.0)
            }
            32 => Ok(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as f32
                / 2_147_483_648.0),
            bits => Err(WavError::UnsupportedBits(bits)),
        },
        3 => match bits {
            32 => Ok(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])),
            64 => Ok(f64::from_le_bytes([
                raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
            ]) as f32),
            bits => Err(WavError::UnsupportedBits(bits)),
        },
        tag => Err(WavError::UnsupportedFormat(tag)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{LoopError, LoopRegion, StreamSource, StreamingConfig, StreamingSource};
    use std::cell::Cell;
    use std::io::Cursor;
    use std::rc::Rc;

    /// A reader that counts how many bytes were actually consumed.
    struct CountingReader<R> {
        inner: R,
        read: Rc<Cell<u64>>,
    }

    impl<R> CountingReader<R> {
        fn new(inner: R) -> (Self, Rc<Cell<u64>>) {
            let read = Rc::new(Cell::new(0));
            (
                Self {
                    inner,
                    read: read.clone(),
                },
                read,
            )
        }
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read.set(self.read.get() + n as u64);
            Ok(n)
        }
    }

    impl<R: Seek> Seek for CountingReader<R> {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// Decodes a whole WAV through the streaming path.
    fn stream_samples(wav: &[u8], frames_per_block: usize) -> Vec<f32> {
        let source = WavStream::from_slice(wav).unwrap();
        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block,
                max_resident_blocks: 3,
            },
        );
        let mut samples = Vec::new();
        while let Some(block) = stream.next_block().unwrap() {
            samples.extend_from_slice(&block.samples);
        }
        samples
    }

    fn pcm16_wav(samples: &[i16], rate: u32, channels: u16) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let block_align = channels * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * block_align as u32).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(id);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn wav_file(fmt: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&chunk(b"fmt ", fmt));
        out.extend_from_slice(&chunk(b"data", data));
        out
    }

    fn fmt_payload(tag: u16, channels: u16, rate: u32, block_align: u16, bits: u16) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&rate.saturating_mul(block_align as u32).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out
    }

    fn extensible_fmt(tag: u16, channels: u16, rate: u32, block_align: u16, bits: u16) -> Vec<u8> {
        let mut out = fmt_payload(0xFFFE, channels, rate, block_align, bits);
        out.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        out.extend_from_slice(&bits.to_le_bytes()); // wValidBitsPerSample
        out.extend_from_slice(&0u32.to_le_bytes()); // dwChannelMask
        out.extend_from_slice(&(tag as u32).to_le_bytes());
        // KSDATAFORMAT_SUBTYPE_* GUID tail: 0000-0010-8000-00aa00389b71.
        out.extend_from_slice(&[
            0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
        ]);
        out
    }

    struct Lcg(u64);

    /// A float playhead converted the way a caller would: Rust's saturating
    /// cast (NaN and negatives become 0, infinity becomes `u64::MAX`).
    fn playhead(position: f32) -> u64 {
        position as u64
    }

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }

        fn pick(&mut self, n: usize) -> usize {
            (self.next() as usize) % n
        }

        fn byte(&mut self) -> u8 {
            self.next() as u8
        }
    }

    #[test]
    fn decodes_pcm16_mono() {
        let wav = pcm16_wav(&[0, 16384, -16384, 32767], 22050, 1);
        let sound = decode_wav(&wav).unwrap();
        assert_eq!(sound.channels, 1);
        assert_eq!(sound.sample_rate, 22050);
        assert_eq!(sound.samples.len(), 4);
        assert!((sound.samples[0]).abs() < 1e-6);
        assert!((sound.samples[1] - 0.5).abs() < 1e-4);
        assert!((sound.samples[2] + 0.5).abs() < 1e-4);
        assert!(sound.samples[3] > 0.99);
    }

    #[test]
    fn decodes_pcm16_stereo_interleaved() {
        let wav = pcm16_wav(&[1000, -1000, 2000, -2000], 48000, 2);
        let sound = decode_wav(&wav).unwrap();
        assert_eq!(sound.channels, 2);
        assert_eq!(sound.frame_count(), 2);
        assert!(sound.samples[0] > 0.0 && sound.samples[1] < 0.0);
        assert!(sound.samples[2] > sound.samples[0]);
    }

    #[test]
    fn rejects_non_riff() {
        assert!(matches!(decode_wav(b"not a wav file"), Err(WavError::NotRiff) | Err(WavError::TooShort)));
    }

    #[test]
    fn rejects_truncated_data_chunk() {
        let mut wav = pcm16_wav(&[1, 2, 3, 4], 8000, 1);
        wav.truncate(wav.len() - 3);
        assert!(matches!(decode_wav(&wav), Err(WavError::TooShort)));
    }

    #[test]
    fn rejects_zero_channels_and_sample_rate() {
        let fmt = fmt_payload(1, 0, 48000, 2, 16);
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[0, 0])),
            Err(WavError::InvalidChannels(0))
        ));
        let fmt = fmt_payload(1, 1, 0, 2, 16);
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[0, 0])),
            Err(WavError::InvalidSampleRate(0))
        ));
    }

    #[test]
    fn zero_block_align_and_zero_bits_are_rejected() {
        // `block_align == 0` must be rejected before the frame division.
        let fmt = fmt_payload(1, 1, 8000, 0, 16);
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[0, 0])),
            Err(WavError::BlockAlign {
                block_align: 0,
                sample_rate: 8000,
                channels: 1,
                data_len: 2
            })
        ));
        let fmt = fmt_payload(1, 1, 8000, 1, 16); // block_align < frame_size
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[0, 0])),
            Err(WavError::BlockAlign {
                block_align: 1,
                sample_rate: 8000,
                channels: 1,
                data_len: 2
            })
        ));
        let fmt = fmt_payload(1, 1, 8000, 1, 0);
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[0])),
            Err(WavError::UnsupportedBits(0))
        ));
    }

    #[test]
    fn a_short_block_align_names_the_block_not_the_bit_depth() {
        // 2 channels x 16 bits needs four bytes per frame. The file declares a
        // three-byte block - one byte short of a whole frame - and its `data`
        // chunk holds one such block, so it is also one byte short of a frame.
        // The bit depth is valid, so the error must name the alignment.
        let fmt = fmt_payload(1, 2, 48000, 3, 16);
        let error = decode_wav(&wav_file(&fmt, &[0, 0, 0])).unwrap_err();
        let text = error.to_string();
        match error {
            WavError::BlockAlign {
                block_align,
                sample_rate,
                channels,
                data_len,
            } => assert_eq!(
                (block_align, sample_rate, channels, data_len),
                (3, 48_000, 2, 3),
                "the report must carry the measured header values"
            ),
            other => panic!(
                "a block-align fault must not be reported as {other} (the depth is valid 16-bit)"
            ),
        }
        assert_eq!(
            text,
            "WAV block alignment is not frame aligned: 3-byte blocks, \
             2 channel(s) at 48000 Hz, 3 data bytes"
        );
    }

    #[test]
    fn a_hostile_declared_chunk_size_is_rejected() {
        let mut wav = pcm16_wav(&[1, 2], 8000, 1);
        let at = wav.windows(4).position(|w| w == b"data").unwrap();
        wav[at + 4..at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(decode_wav(&wav), Err(WavError::TooShort)));

        let mut wav = pcm16_wav(&[1, 2], 8000, 1);
        let at = wav.windows(4).position(|w| w == b"fmt ").unwrap();
        wav[at + 4..at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(decode_wav(&wav), Err(WavError::TooShort)));
    }

    #[test]
    fn a_partial_trailing_frame_is_ignored() {
        // Stereo PCM16 with five samples: two whole frames plus one leftover.
        let data: Vec<u8> = [100i16, -100, 200, -200, 300]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let fmt = fmt_payload(1, 2, 48000, 4, 16);
        let sound = decode_wav(&wav_file(&fmt, &data)).unwrap();
        assert_eq!(sound.frame_count(), 2);
        assert_eq!(sound.samples.len(), 4);
        assert_eq!(sound.samples[2], 200.0 / 32768.0);
    }

    #[test]
    fn float_formats_decode_and_bad_depths_are_rejected() {
        let values = [0.5f32, -0.25, 1.5];
        let data: Vec<u8> = values.iter().flat_map(|s| s.to_le_bytes()).collect();
        let fmt = fmt_payload(3, 1, 48000, 4, 32);
        let sound = decode_wav(&wav_file(&fmt, &data)).unwrap();
        assert_eq!(sound.format, SoundFormat::Float32);
        assert_eq!(sound.samples, values);

        // 64-bit floats are narrowed to the stored f32.
        let values = [0.5f64, -0.125];
        let data: Vec<u8> = values.iter().flat_map(|s| s.to_le_bytes()).collect();
        let fmt = fmt_payload(3, 1, 48000, 8, 64);
        let sound = decode_wav(&wav_file(&fmt, &data)).unwrap();
        assert_eq!(sound.samples, vec![0.5, -0.125]);

        // An unsupported float depth is rejected even when the data chunk is
        // empty and the per-sample decoder never runs.
        let fmt = fmt_payload(3, 1, 48000, 2, 16);
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &[])),
            Err(WavError::UnsupportedBits(16))
        ));
    }

    #[test]
    fn pcm_bit_depths_decode_with_correct_sign_extension() {
        // 8-bit WAV is unsigned and biased by 128.
        let fmt = fmt_payload(1, 1, 8000, 1, 8);
        let sound = decode_wav(&wav_file(&fmt, &[0, 128, 255])).unwrap();
        assert_eq!(sound.format, SoundFormat::PCM8);
        assert_eq!(sound.samples, vec![-1.0, 0.0, 127.0 / 128.0]);

        // 24-bit -1 and i24::MIN sign-extend from three bytes.
        let fmt = fmt_payload(1, 1, 48000, 3, 24);
        let sound = decode_wav(&wav_file(&fmt, &[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x80])).unwrap();
        assert_eq!(sound.format, SoundFormat::PCM24);
        assert_eq!(sound.samples[0], -1.0 / 8_388_608.0);
        assert_eq!(sound.samples[1], -1.0);

        // 32-bit i32::MIN is negative full scale.
        let fmt = fmt_payload(1, 1, 48000, 4, 32);
        let sound = decode_wav(&wav_file(&fmt, &i32::MIN.to_le_bytes())).unwrap();
        assert_eq!(sound.format, SoundFormat::PCM32);
        assert_eq!(sound.samples, vec![-1.0]);
    }

    #[test]
    fn extensible_fmt_reads_the_subformat_guid() {
        let data: Vec<u8> = [1000i16, -1000]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let sound = decode_wav(&wav_file(&extensible_fmt(1, 1, 48000, 2, 16), &data)).unwrap();
        assert_eq!(sound.format, SoundFormat::PCM16);
        assert_eq!(sound.channels, 1);
        assert_eq!(sound.samples.len(), 2);

        // A truncated extension leaves the extensible tag unsupported.
        let mut fmt = fmt_payload(0xFFFE, 1, 48000, 2, 16);
        fmt.extend_from_slice(&0u16.to_le_bytes());
        assert!(matches!(
            decode_wav(&wav_file(&fmt, &data)),
            Err(WavError::UnsupportedFormat(0xFFFE))
        ));
    }

    #[test]
    fn odd_sized_chunks_are_word_aligned() {
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(b"WAVE");
        file.extend_from_slice(&chunk(b"JUNK", &[1, 2, 3])); // odd, padded
        file.extend_from_slice(&chunk(b"fmt ", &fmt_payload(1, 1, 8000, 1, 8)));
        file.extend_from_slice(&chunk(b"data", &[128, 255, 0])); // odd, padded
        let sound = decode_wav(&file).unwrap();
        assert_eq!(sound.samples, vec![0.0, 127.0 / 128.0, -1.0]);

        // The padding byte may be missing at end of file: the data chunk is
        // complete, so its payload still decodes.
        file.pop();
        assert_eq!(decode_wav(&file).unwrap().samples.len(), 3);
    }

    #[test]
    fn data_before_fmt_is_accepted() {
        let data: Vec<u8> = [123i16].iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(b"WAVE");
        file.extend_from_slice(&chunk(b"data", &data));
        file.extend_from_slice(&chunk(b"fmt ", &fmt_payload(1, 1, 8000, 2, 16)));
        let sound = decode_wav(&file).unwrap();
        assert_eq!(sound.samples, vec![123.0 / 32768.0]);
    }

    #[test]
    fn huge_channel_counts_allocate_only_for_the_data() {
        // 65535 channels of 8-bit samples: one frame exactly fills the chunk.
        let channels = u16::MAX;
        let data = vec![0u8; channels as usize];
        let fmt = fmt_payload(1, channels, 8000, channels, 8);
        let sound = decode_wav(&wav_file(&fmt, &data)).unwrap();
        assert_eq!(sound.channels, channels);
        assert_eq!(sound.frame_count(), 1);
        assert_eq!(sound.samples.len(), channels as usize);
    }

    #[test]
    fn hostile_headers_never_panic_and_stay_bounded() {
        let mut rng = Lcg(0xA5A5_1234_5678_9ABC);
        let tags = [0u16, 1, 3, 6, 0xFFFE, 0xFFFF];
        let depths = [0u16, 1, 7, 8, 12, 16, 24, 32, 64, 0xFFFF];
        let channel_counts = [0u16, 1, 2, 3, 8, 0xFFFF];
        let rates = [0u32, 1, 8000, 44100, u32::MAX];
        let aligns = [0u16, 0, 1, 2, 3, 4, 8, 16, 0xFFFF];
        for _ in 0..5000 {
            let tag = tags[rng.pick(tags.len())];
            let bits = depths[rng.pick(depths.len())];
            let channels = channel_counts[rng.pick(channel_counts.len())];
            let rate = rates[rng.pick(rates.len())];
            let align = aligns[rng.pick(aligns.len())];
            let fmt_len = rng.pick(48);
            let data_len = rng.pick(65);
            let mut fmt = vec![0u8; fmt_len];
            for byte in &mut fmt {
                *byte = rng.byte();
            }
            if fmt_len >= 2 {
                fmt[0..2].copy_from_slice(&tag.to_le_bytes());
            }
            if fmt_len >= 4 {
                fmt[2..4].copy_from_slice(&channels.to_le_bytes());
            }
            if fmt_len >= 8 {
                fmt[4..8].copy_from_slice(&rate.to_le_bytes());
            }
            if fmt_len >= 14 {
                fmt[12..14].copy_from_slice(&align.to_le_bytes());
            }
            if fmt_len >= 16 {
                fmt[14..16].copy_from_slice(&bits.to_le_bytes());
            }
            let data: Vec<u8> = (0..data_len).map(|_| rng.byte()).collect();
            let mut file = wav_file(&fmt, &data);
            if rng.pick(3) == 0 {
                let keep = rng.pick(file.len() + 1);
                file.truncate(keep);
            }
            let decoded = std::panic::catch_unwind(|| decode_wav(&file));
            let Ok(decoded) = decoded else {
                panic!(
                    "decode panicked: tag={tag} bits={bits} channels={channels} \
                     rate={rate} align={align} fmt_len={fmt_len} data_len={data_len}"
                );
            };
            if let Ok(sound) = decoded {
                assert!(sound.channels > 0);
                assert!(sound.sample_rate > 0);
                assert!(sound.duration.is_finite());
                let channels = sound.channels as usize;
                assert_eq!(sound.samples.len() % channels, 0);
                assert!(
                    sound.samples.len() <= data_len,
                    "decoded {} samples from {data_len} data bytes",
                    sound.samples.len()
                );
            }
        }
    }

    // ---- pull-based streaming -------------------------------------------

    #[test]
    fn streaming_matches_the_in_memory_decoder_for_every_supported_format() {
        let mut cases = Vec::new();
        // PCM8, PCM16 mono and stereo (with one partial trailing frame),
        // PCM24, PCM32, float32, float64 and WAVE_FORMAT_EXTENSIBLE.
        cases.push(wav_file(&fmt_payload(1, 1, 8000, 1, 8), &[0, 128, 255, 7]));
        let pcm16: Vec<u8> = [0i16, 1000, -1000, 32767, -32768, 42]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        cases.push(wav_file(&fmt_payload(1, 1, 44100, 2, 16), &pcm16));
        let stereo: Vec<u8> = [1i16, -1, 2, -2, 3]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        cases.push(wav_file(&fmt_payload(1, 2, 48000, 4, 16), &stereo));
        cases.push(wav_file(
            &fmt_payload(1, 1, 48000, 3, 24),
            &[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x80, 1, 2, 3],
        ));
        cases.push(wav_file(
            &fmt_payload(1, 1, 48000, 4, 32),
            &i32::MIN.to_le_bytes(),
        ));
        let floats: Vec<u8> = [0.5f32, -0.25, 1.5]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        cases.push(wav_file(&fmt_payload(3, 1, 48000, 4, 32), &floats));
        let doubles: Vec<u8> = [0.5f64, -0.125]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        cases.push(wav_file(&fmt_payload(3, 1, 48000, 8, 64), &doubles));
        cases.push(wav_file(&extensible_fmt(1, 1, 48000, 2, 16), &[10, 0]));
        // An empty data chunk is a valid zero-frame stream.
        cases.push(wav_file(&fmt_payload(1, 1, 8000, 1, 8), &[]));
        // Odd-sized chunks (word-aligned) and `data` before `fmt`.
        let mut odd = Vec::new();
        odd.extend_from_slice(b"RIFF");
        odd.extend_from_slice(&0u32.to_le_bytes());
        odd.extend_from_slice(b"WAVE");
        odd.extend_from_slice(&chunk(b"JUNK", &[1, 2, 3]));
        odd.extend_from_slice(&chunk(b"data", &[128, 255, 0]));
        odd.extend_from_slice(&chunk(b"fmt ", &fmt_payload(1, 1, 8000, 1, 8)));
        cases.push(odd);

        for wav in cases {
            let expected = decode_wav(&wav).unwrap().samples;
            for frames_per_block in [1usize, 2, 3, 7, 4096] {
                assert_eq!(
                    stream_samples(&wav, frames_per_block),
                    expected,
                    "block size {frames_per_block}"
                );
            }
        }
    }

    #[test]
    fn a_long_wav_streams_with_bounded_resident_blocks() {
        let frames = 200_000u64;
        let channels = 2usize;
        let samples: Vec<i16> = (0..frames as usize * channels)
            .map(|i| ((i % 1601) as i16) - 800)
            .collect();
        let wav = pcm16_wav(&samples, 48_000, channels as u16);

        let (reader, bytes_read) = CountingReader::new(Cursor::new(wav));
        let source = WavStream::new(reader).unwrap();
        let block_frames = 1024;
        let max_blocks = 3;
        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block: block_frames,
                max_resident_blocks: max_blocks,
            },
        );
        let capacity = stream.resident_capacity();
        assert!(
            capacity < (frames as usize * channels) / 4,
            "the resident buffer must be a fraction of the stream"
        );

        let mut played = 0u64;
        let mut blocks = 0u64;
        let mut first = true;
        while let Some(block) = stream.next_block().unwrap() {
            if first {
                first = false;
                // Only the header and the resident blocks were read so far.
                assert!(
                    bytes_read.get() <= 44 + (max_blocks * block_frames * 4) as u64,
                    "read {} bytes before the first block was consumed",
                    bytes_read.get()
                );
            }
            assert!(block.frame_count() <= block_frames);
            played += block.frame_count() as u64;
            blocks += 1;
            assert!(stream.resident_blocks() <= max_blocks);
            assert!(stream.resident_samples() <= capacity);
        }
        assert_eq!(played, frames);
        assert_eq!(blocks, frames.div_ceil(block_frames as u64));
        // Every data byte was read exactly once.
        assert_eq!(bytes_read.get(), 44 + frames * channels as u64 * 2);
        assert_eq!(stream.next_block().unwrap(), None);
    }

    #[test]
    fn streaming_seek_repositions_and_clamps() {
        let samples: Vec<i16> = (0..1000).map(|i| i as i16).collect();
        let wav = pcm16_wav(&samples, 8000, 1);
        let expected: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let source = WavStream::from_slice(&wav).unwrap();
        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block: 64,
                max_resident_blocks: 2,
            },
        );

        assert_eq!(stream.seek(400).unwrap(), 400);
        let block = stream.next_block().unwrap().unwrap();
        assert_eq!(block.start_frame, 400);
        assert_eq!(block.samples.as_slice(), &expected[400..464]);

        // Seeking past the end is clamped, never an error.
        assert_eq!(stream.seek(u64::MAX).unwrap(), 1000);
        assert_eq!(stream.next_block().unwrap(), None);
    }

    #[test]
    fn streaming_loops_within_the_region() {
        let samples: Vec<i16> = (0..1000).map(|i| i as i16).collect();
        let wav = pcm16_wav(&samples, 8000, 1);
        let expected: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let source = WavStream::from_slice(&wav).unwrap();
        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block: 64,
                max_resident_blocks: 2,
            },
        );

        stream.set_loop(Some(LoopRegion::new(100, 200))).unwrap();
        stream.seek(100).unwrap();
        let mut starts = Vec::new();
        for _ in 0..6 {
            let block = stream.next_block().unwrap().unwrap();
            assert!(block.start_frame + block.frame_count() as u64 <= 200);
            let start = block.start_frame as usize;
            assert_eq!(
                block.samples.as_slice(),
                &expected[start..start + block.frame_count()]
            );
            starts.push(block.start_frame);
        }
        assert_eq!(starts, vec![100, 164, 100, 164, 100, 164]);

        // A zero-length loop is refused and the region survives.
        assert_eq!(
            stream.set_loop(Some(LoopRegion::new(150, 150))),
            Err(LoopError::EmptyLoop {
                start: 150,
                end: 150
            })
        );
        assert_eq!(stream.loop_region(), Some(LoopRegion::new(100, 200)));
    }

    #[test]
    fn streaming_reports_the_same_hostile_header_errors_as_the_in_memory_decoder() {
        fn check(bytes: &[u8]) -> WavError {
            let expected = decode_wav(bytes).unwrap_err();
            let streamed = WavStream::from_slice(bytes).unwrap_err();
            assert_eq!(streamed.to_string(), expected.to_string());
            streamed
        }

        // Way too short to be RIFF.
        assert!(matches!(check(&[]), WavError::TooShort));

        // Truncated data chunk.
        let mut wav = pcm16_wav(&[1, 2, 3, 4], 8000, 1);
        wav.truncate(wav.len() - 3);
        assert!(matches!(check(&wav), WavError::TooShort));

        // Absurd declared chunk sizes.
        let mut wav = pcm16_wav(&[1, 2], 8000, 1);
        let at = wav.windows(4).position(|w| w == b"data").unwrap();
        wav[at + 4..at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(check(&wav), WavError::TooShort));
        let mut wav = pcm16_wav(&[1, 2], 8000, 1);
        let at = wav.windows(4).position(|w| w == b"fmt ").unwrap();
        wav[at + 4..at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(check(&wav), WavError::TooShort));

        // Zero channels / sample rate.
        assert!(matches!(
            check(&wav_file(&fmt_payload(1, 0, 48000, 2, 16), &[0, 0])),
            WavError::InvalidChannels(0)
        ));
        assert!(matches!(
            check(&wav_file(&fmt_payload(1, 1, 0, 2, 16), &[0, 0])),
            WavError::InvalidSampleRate(0)
        ));

        // A block that cannot hold one frame.
        assert!(matches!(
            check(&wav_file(&fmt_payload(1, 2, 48000, 3, 16), &[0, 0, 0])),
            WavError::BlockAlign { .. }
        ));

        // Unsupported codec.
        assert!(matches!(
            check(&wav_file(&fmt_payload(6, 1, 8000, 1, 8), &[0])),
            WavError::UnsupportedFormat(6)
        ));
    }

    #[test]
    fn a_huge_fmt_chunk_is_skipped_not_slurped() {
        let mut fmt = fmt_payload(1, 1, 8000, 2, 16);
        fmt.resize(64 * 1024, 0);
        let data: Vec<u8> = [123i16, -123]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(b"WAVE");
        file.extend_from_slice(&chunk(b"fmt ", &fmt));
        file.extend_from_slice(&chunk(b"data", &data));

        let (reader, bytes_read) = CountingReader::new(Cursor::new(file));
        let mut source = WavStream::new(reader).unwrap();
        // Header only: 12 (RIFF) + 8 (fmt header) + 40 (fmt payload cap)
        // + 8 (data header).
        assert_eq!(bytes_read.get(), 68);
        let mut out = [0.0f32; 2];
        assert_eq!(source.read_frames(&mut out).unwrap(), 2);
        assert_eq!(out, [123.0 / 32768.0, -123.0 / 32768.0]);
    }

    #[test]
    fn a_file_truncated_after_open_reports_unexpected_eof() {
        let wav = pcm16_wav(&[1, 2, 3, 4, 5, 6], 8000, 1);
        assert_eq!(wav.len(), 44 + 12);
        let mut source = WavStream::new(Cursor::new(wav)).unwrap();
        // Drop everything after the first frame.
        source.reader.get_mut().truncate(44 + 2);
        let mut out = [0.0f32; 6];
        match source.read_frames(&mut out) {
            Err(WavError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
            other => panic!("expected UnexpectedEof, got {other:?}"),
        }
    }

    #[test]
    fn the_last_data_chunk_wins_like_the_in_memory_decoder() {
        let first: Vec<u8> = [1i16, 2].iter().flat_map(|s| s.to_le_bytes()).collect();
        let second: Vec<u8> = [3i16].iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut file = Vec::new();
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(b"WAVE");
        file.extend_from_slice(&chunk(b"fmt ", &fmt_payload(1, 1, 8000, 2, 16)));
        file.extend_from_slice(&chunk(b"data", &first));
        file.extend_from_slice(&chunk(b"data", &second));
        let expected = decode_wav(&file).unwrap().samples;
        assert_eq!(expected, vec![3.0 / 32768.0]);
        assert_eq!(stream_samples(&file, 1), expected);
    }

    // ---- hostile streaming sweep ----------------------------------------

    #[test]
    fn every_truncated_prefix_is_typed_and_both_readers_agree() {
        let files = [
            pcm16_wav(&[1, 2, 3, 4, 5, 6, 7, 8], 8000, 2),
            wav_file(&fmt_payload(1, 1, 8000, 1, 8), &[0, 128, 255]),
            wav_file(&extensible_fmt(1, 1, 48000, 2, 16), &[10, 0]),
        ];
        for wav in files {
            for len in 0..=wav.len() {
                let prefix = &wav[..len];
                let in_memory = decode_wav(prefix);
                let streamed = WavStream::from_slice(prefix);
                match (&in_memory, &streamed) {
                    (Err(a), Err(b)) => assert_eq!(
                        a.to_string(),
                        b.to_string(),
                        "readers disagree on the error at prefix {len} of {} bytes",
                        wav.len()
                    ),
                    (Ok(a), Ok(b)) => assert_eq!(
                        b.frame_count() as usize * b.channels() as usize,
                        a.samples.len(),
                        "readers disagree on the frame count at prefix {len}"
                    ),
                    _ => panic!(
                        "readers disagree at prefix {len}: in-memory ok={} streamed ok={}",
                        in_memory.is_ok(),
                        streamed.is_ok()
                    ),
                }
            }
            assert!(WavStream::from_slice(&wav).is_ok());
        }
    }

    #[test]
    fn data_cut_at_every_block_boundary_streams_exactly_the_remaining_frames() {
        let channels = 2usize;
        let total_frames = 24usize;
        let samples: Vec<i16> = (0..total_frames * channels)
            .map(|i| (i as i16) * 37 - 500)
            .collect();
        let full = pcm16_wav(&samples, 48_000, channels as u16);
        let expected: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let data_at = full.windows(4).position(|w| w == b"data").unwrap();

        for cut in 0..=total_frames {
            // 0: cut on the block boundary; 1: a trailing partial block byte.
            for extra in [0usize, 1] {
                if extra == 1 && cut == total_frames {
                    continue;
                }
                let cut_bytes = cut * channels * 2 + extra;
                let mut wav = full.clone();
                wav.truncate(data_at + 8 + cut_bytes);
                wav[data_at + 4..data_at + 8].copy_from_slice(&(cut_bytes as u32).to_le_bytes());
                let riff_len = (wav.len() - 8) as u32;
                wav[4..8].copy_from_slice(&riff_len.to_le_bytes());

                let source = WavStream::from_slice(&wav).unwrap();
                assert_eq!(source.frame_count(), cut as u64);
                let mut stream = StreamingSource::new(
                    source,
                    StreamingConfig {
                        frames_per_block: 3,
                        max_resident_blocks: 2,
                    },
                );
                let mut got = Vec::new();
                while let Some(block) = stream.next_block().unwrap() {
                    assert!(block.start_frame + block.frame_count() as u64 <= cut as u64);
                    assert!(stream.resident_samples() <= stream.resident_capacity());
                    got.extend_from_slice(&block.samples);
                }
                assert_eq!(got, expected[..cut * channels], "cut {cut} extra {extra}");
                assert_eq!(stream.next_block().unwrap(), None);
            }
        }
    }

    #[test]
    fn a_file_cut_after_open_at_every_block_boundary_reports_typed_io_errors() {
        let frames = 10usize;
        let samples: Vec<i16> = (0..frames).map(|i| (i as i16) * 100).collect();
        let wav = pcm16_wav(&samples, 8000, 1);
        let data_start = wav.windows(4).position(|w| w == b"data").unwrap() + 8;

        for cut in 0..frames {
            let mut source = WavStream::new(Cursor::new(wav.clone())).unwrap();
            source.reader.get_mut().truncate(data_start + cut);
            assert_eq!(source.seek_frame(cut as u64).unwrap(), cut as u64);
            let mut out = [0.0f32; 4];
            match source.read_frames(&mut out) {
                Err(WavError::Io(error)) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof)
                }
                other => panic!("cut at {cut}: expected UnexpectedEof, got {other:?}"),
            }
            assert_eq!(
                source.position(),
                cut as u64,
                "a failed read does not advance"
            );
        }

        // Cutting exactly at the data end leaves the stream intact.
        let mut source = WavStream::new(Cursor::new(wav)).unwrap();
        source.reader.get_mut().truncate(data_start + frames);
        assert_eq!(source.seek_frame(frames as u64).unwrap(), frames as u64);
        assert_eq!(source.read_frames(&mut [0.0; 4]).unwrap(), 0);
    }

    #[test]
    fn a_zero_length_read_returns_zero_without_touching_the_reader() {
        let wav = pcm16_wav(&[1, 2, 3, 4], 8000, 1);
        let (reader, bytes_read) = CountingReader::new(Cursor::new(wav));
        let mut source = WavStream::new(reader).unwrap();
        let header = bytes_read.get();
        assert!(header > 0);
        assert_eq!(source.read_frames(&mut []).unwrap(), 0);
        assert_eq!(source.read_frames(&mut []).unwrap(), 0);
        assert_eq!(
            bytes_read.get(),
            header,
            "an empty buffer must not read or seek"
        );
        assert_eq!(source.position(), 0);
        // A non-empty read still works afterwards.
        let mut out = [0.0f32; 2];
        assert_eq!(source.read_frames(&mut out).unwrap(), 2);
        assert_eq!(bytes_read.get(), header + 4);
    }

    #[test]
    fn streaming_seek_clamps_every_target_including_float_derived_ones() {
        let frames = 37u64;
        let samples: Vec<i16> = (0..frames).map(|i| (i as i16) * 9).collect();
        let wav = pcm16_wav(&samples, 8000, 1);
        let expected: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let (reader, bytes_read) = CountingReader::new(Cursor::new(wav));
        let mut source = WavStream::new(reader).unwrap();
        let header = bytes_read.get();

        // NaN and negative playheads saturate to 0, infinity to u64::MAX.
        let targets = [
            0u64,
            1,
            frames - 1,
            frames,
            frames + 1,
            u64::MAX,
            playhead(f32::NAN),
            playhead(-1.0),
            playhead(f32::INFINITY),
            playhead(f32::NEG_INFINITY),
        ];
        for target in targets {
            assert_eq!(source.seek_frame(target).unwrap(), target.min(frames));
            assert_eq!(source.position(), target.min(frames));
            assert_eq!(bytes_read.get(), header, "seeking is lazy");
        }

        // Reading at the last frame yields exactly the tail, then zero.
        source.seek_frame(frames - 1).unwrap();
        let mut out = [0.0f32; 4];
        assert_eq!(source.read_frames(&mut out).unwrap(), 1);
        assert_eq!(out[0], expected[frames as usize - 1]);
        assert_eq!(source.read_frames(&mut out).unwrap(), 0);
        // Clamped past the end: a plain zero, no error and no read.
        source.seek_frame(u64::MAX).unwrap();
        let before = bytes_read.get();
        assert_eq!(source.read_frames(&mut out).unwrap(), 0);
        assert_eq!(bytes_read.get(), before);
    }

    #[test]
    fn extreme_metadata_streams_with_bounded_blocks() {
        // `StreamSpec` is integer-typed, so "non-finite" metadata cannot be
        // represented; the extremes are zero (sanitised) and the maxima
        // (preserved), and neither may overflow the block sizing.
        let channels = u16::MAX;
        let data = vec![0u8; channels as usize]; // exactly one 8-bit frame
        let fmt = fmt_payload(1, channels, u32::MAX, channels, 8);
        let wav = wav_file(&fmt, &data);
        let source = WavStream::from_slice(&wav).unwrap();
        assert_eq!(source.channels(), channels);
        assert_eq!(source.sample_rate(), u32::MAX);

        let mut stream = StreamingSource::new(
            source,
            StreamingConfig {
                frames_per_block: usize::MAX,
                max_resident_blocks: usize::MAX,
            },
        );
        assert_eq!(stream.spec().channels, channels);
        assert_eq!(stream.spec().sample_rate, u32::MAX);
        assert!(stream.frames_per_block() * channels as usize <= 1_048_576);
        let block = stream.next_block().unwrap().unwrap();
        assert_eq!(block.channels, channels);
        assert_eq!(block.frame_count(), 1);
        assert!(stream.resident_samples() <= stream.resident_capacity());
        assert_eq!(stream.next_block().unwrap(), None);
    }

    #[test]
    fn non_finite_float_samples_stream_bit_exactly() {
        let values = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            f32::MAX,
            f32::MIN_POSITIVE,
        ];
        let data: Vec<u8> = values.iter().flat_map(|s| s.to_le_bytes()).collect();
        let wav = wav_file(&fmt_payload(3, 1, 48000, 4, 32), &data);

        let in_memory = decode_wav(&wav).unwrap();
        assert!(in_memory.duration.is_finite());
        let mut stream = StreamingSource::new(
            WavStream::from_slice(&wav).unwrap(),
            StreamingConfig {
                frames_per_block: 2,
                max_resident_blocks: 2,
            },
        );
        let mut streamed = Vec::new();
        while let Some(block) = stream.next_block().unwrap() {
            streamed.extend_from_slice(&block.samples);
        }
        assert_eq!(streamed.len(), values.len());
        for (a, b) in streamed.iter().zip(in_memory.samples.iter()) {
            assert_eq!(a.to_bits(), b.to_bits(), "NaN payloads survive unchanged");
        }

        // 64-bit NaN/inf narrow to f32 without panicking.
        let doubles: Vec<u8> = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let wav = wav_file(&fmt_payload(3, 1, 48000, 8, 64), &doubles);
        let decoded = decode_wav(&wav).unwrap();
        assert!(decoded.samples[0].is_nan());
        assert_eq!(decoded.samples[1], f32::INFINITY);
        assert_eq!(decoded.samples[2], f32::NEG_INFINITY);
        let streamed = stream_samples(&wav, 1);
        assert_eq!(streamed.len(), 3);
        assert!(streamed[0].is_nan());
        assert_eq!(streamed[1], f32::INFINITY);
        assert_eq!(streamed[2], f32::NEG_INFINITY);
    }

    /// One seeded run of repeated open/seek/read/drop over mutated WAVs.
    fn run_wav_hostile_sweep(seed: u64) -> Vec<String> {
        let mut rng = Lcg(seed);
        let mut log = Vec::new();
        for case in 0..80 {
            let frames = rng.pick(24);
            let channels = 1 + rng.pick(3) as u16;
            let samples: Vec<i16> = (0..frames * channels as usize)
                .map(|i| (i as i16).wrapping_mul(53).wrapping_sub(700))
                .collect();
            let mut wav = pcm16_wav(&samples, 8000, channels);
            for _ in 0..rng.pick(3) {
                let at = rng.pick(wav.len());
                wav[at] = rng.byte();
            }
            if rng.pick(4) == 0 {
                let keep = rng.pick(wav.len() + 1);
                wav.truncate(keep);
            }
            let mut ops = Vec::new();
            for _ in 0..8 {
                ops.push((rng.pick(5), rng.next(), rng.pick(17)));
            }

            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut source = match WavStream::new(Cursor::new(wav.clone())) {
                    Ok(source) => source,
                    Err(error) => return format!("case {case}: open error: {error}"),
                };
                let mut text = format!("case {case}: open ok, {} frames", source.frame_count());
                for (kind, target, len) in &ops {
                    match *kind {
                        0 => match source.seek_frame(*target) {
                            Ok(reached) => text.push_str(&format!(" seek {target}->{reached}")),
                            Err(error) => text.push_str(&format!(" seek error {error}")),
                        },
                        1 | 2 => {
                            let mut out = vec![0.0f32; *len];
                            match source.read_frames(&mut out) {
                                Ok(written) => text.push_str(&format!(" read {len}->{written}")),
                                Err(error) => text.push_str(&format!(" read error {error}")),
                            }
                        }
                        3 => {
                            // The file shrinks under the open stream.
                            let keep =
                                (*target as usize) % (source.reader.get_ref().len() + 1);
                            source.reader.get_mut().truncate(keep);
                            text.push_str(&format!(" shrink {keep}"));
                        }
                        _ => match WavStream::new(Cursor::new(wav.clone())) {
                            Ok(next) => {
                                source = next;
                                text.push_str(" reopen");
                            }
                            Err(error) => text.push_str(&format!(" reopen error {error}")),
                        },
                    }
                }
                // Finally prove a vanished payload is a typed error, not a
                // panic, and that the cursor does not move on a failed read.
                source.seek_frame(0).unwrap();
                source.reader.get_mut().clear();
                let mut out = vec![0.0f32; 4];
                match source.read_frames(&mut out) {
                    Err(error) => text.push_str(&format!(" final read error: {error}")),
                    Ok(0) if source.frame_count() == 0 => {
                        text.push_str(" final read at empty stream")
                    }
                    Ok(written) => panic!("a vanished file returned {written} frames"),
                }
                assert_eq!(source.position(), 0);
                text
            }));
            match outcome {
                Ok(text) => log.push(text),
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "non-string panic".into());
                    panic!("hostile WAV case {case} panicked: {message}");
                }
            }
        }
        log
    }

    #[test]
    fn the_hostile_wav_stream_sweep_is_deterministic() {
        let first = run_wav_hostile_sweep(0xA5A5_5EED);
        assert_eq!(
            first,
            run_wav_hostile_sweep(0xA5A5_5EED),
            "the same seed must replay bit-exactly"
        );
        assert_ne!(
            first,
            run_wav_hostile_sweep(0xA5A5_5EEE),
            "the seed must select the cases"
        );
        assert!(first.iter().any(|line| line.contains("open ok")));
        assert!(first.iter().any(|line| line.contains("open error")));
        assert!(first.iter().any(|line| line.contains("read error")));
    }
}
