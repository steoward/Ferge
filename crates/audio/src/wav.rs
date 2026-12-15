//! RIFF/WAVE decoder.
//!
//! Decodes the PCM and IEEE-float WAV files the engine can stream or load
//! through `ow-asset` into the interleaved `f32` samples stored in
//! [`Sound`]. Compressed WAV payloads (ADPCM, MP3, ...) are rejected with a
//! clear error instead of being played as noise.

use std::fmt;
use std::path::Path;

use crate::sound::{Sound, SoundFormat};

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
            data_len: data.len(),
        });
    }
    // Validate the codec/depth pair up front: an empty data chunk would
    // otherwise skip `decode_sample` and let an unsupported depth through.
    let format = sound_format(fmt.tag, fmt.bits)?;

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
}
