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
        return Err(WavError::UnsupportedBits(fmt.bits));
    }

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

    let format = match fmt.tag {
        1 => match fmt.bits {
            8 => SoundFormat::PCM8,
            16 => SoundFormat::PCM16,
            24 => SoundFormat::PCM24,
            32 => SoundFormat::PCM32,
            bits => return Err(WavError::UnsupportedBits(bits)),
        },
        3 => SoundFormat::Float32,
        tag => return Err(WavError::UnsupportedFormat(tag)),
    };

    Ok(Sound::new(name, format, fmt.sample_rate, fmt.channels).with_samples(samples))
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
}
