//! Minimal little-endian binary reader/writer with LEB128 varints.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Truncated,
    BadMagic,
    BadVersion(u8),
    InvalidKind(u8),
    InvalidField(&'static str),
    UnknownEntity(u32),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::Truncated => f.write_str("packet is truncated"),
            NetError::BadMagic => f.write_str("packet has a bad magic"),
            NetError::BadVersion(v) => write!(f, "unsupported packet version {v}"),
            NetError::InvalidKind(k) => write!(f, "invalid entity kind {k}"),
            NetError::InvalidField(name) => write!(f, "invalid field: {name}"),
            NetError::UnknownEntity(id) => write!(f, "delta references unknown entity {id}"),
        }
    }
}

impl std::error::Error for NetError {}

/// Growable byte writer.
#[derive(Default, Debug, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn write_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn write_u16(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_i16(&mut self, value: i16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Unsigned LEB128.
    pub fn write_varint(&mut self, mut value: u32) {
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                self.buf.push(byte);
                break;
            }
            self.buf.push(byte | 0x80);
        }
    }

    /// Zig-zag encoded signed varint.
    pub fn write_zigzag(&mut self, value: i32) {
        let zig = ((value << 1) ^ (value >> 31)) as u32;
        self.write_varint(zig);
    }
}

/// Borrowed byte reader with bounds-checked accessors.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    pub fn read_raw(&mut self, count: usize) -> Result<&'a [u8], NetError> {
        let end = self.pos.checked_add(count).ok_or(NetError::Truncated)?;
        if end > self.bytes.len() {
            return Err(NetError::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn read_u8(&mut self) -> Result<u8, NetError> {
        Ok(self.read_raw(1)?[0])
    }

    pub fn read_u16(&mut self) -> Result<u16, NetError> {
        let b = self.read_raw(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_i16(&mut self) -> Result<i16, NetError> {
        let b = self.read_raw(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, NetError> {
        let b = self.read_raw(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_i32(&mut self) -> Result<i32, NetError> {
        let b = self.read_raw(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Unsigned LEB128, rejecting overflow and non-minimal (overlong)
    /// encodings.
    ///
    /// The decoder is canonical: a value has exactly one accepted encoding,
    /// the one [`Writer::write_varint`] produces. A terminating byte whose
    /// payload is zero after the first byte would decode to a value that fits
    /// in fewer bytes, so it is rejected rather than silently normalised.
    pub fn read_varint(&mut self) -> Result<u32, NetError> {
        let mut value = 0u32;
        let mut shift = 0u32;
        loop {
            let byte = self.read_u8()?;
            if shift == 28 && byte > 0x0F {
                return Err(NetError::InvalidField("varint overflow"));
            }
            value |= ((byte & 0x7F) as u32) << shift;
            if byte & 0x80 == 0 {
                if byte == 0 && shift > 0 {
                    // Trailing zero group: the same value is encodable in
                    // fewer bytes, so this is an overlong encoding.
                    return Err(NetError::InvalidField("varint is not minimal"));
                }
                return Ok(value);
            }
            shift += 7;
            if shift >= 35 {
                return Err(NetError::InvalidField("varint too long"));
            }
        }
    }

    pub fn read_zigzag(&mut self) -> Result<i32, NetError> {
        let zig = self.read_varint()?;
        Ok(((zig >> 1) as i32) ^ -((zig & 1) as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_roundtrip() {
        for value in [0, 1, 127, 128, 300, 16_384, 1 << 21, u32::MAX] {
            let mut w = Writer::new();
            w.write_varint(value);
            let mut r = Reader::new(w.as_slice());
            assert_eq!(r.read_varint().unwrap(), value);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn zigzag_roundtrips_signed_values() {
        for value in [0, -1, 1, -64, 64, i32::MIN, i32::MAX] {
            let mut w = Writer::new();
            w.write_zigzag(value);
            let mut r = Reader::new(w.as_slice());
            assert_eq!(r.read_zigzag().unwrap(), value);
        }
    }

    #[test]
    fn truncated_reads_fail_cleanly() {
        let bytes = [1u8, 0x80];
        let mut r = Reader::new(&bytes);
        assert_eq!(r.read_u8().unwrap(), 1);
        assert_eq!(r.read_varint(), Err(NetError::Truncated));
    }

    #[test]
    fn overlong_varint_is_rejected() {
        // Genuinely overlong encodings: the terminating byte adds no bits.
        for bytes in [
            &[0x80u8, 0x00][..],             // 0 in two bytes
            &[0x81, 0x00],                   // 1 in two bytes
            &[0xFF, 0x00],                   // 127 in two bytes
            &[0x80, 0x80, 0x00],             // 0 in three bytes
            &[0x80, 0x80, 0x80, 0x80, 0x00], // 0 at the 32-bit width
        ] {
            let mut r = Reader::new(bytes);
            assert_eq!(
                r.read_varint(),
                Err(NetError::InvalidField("varint is not minimal")),
                "accepted overlong encoding {bytes:02X?}"
            );
        }

        // Overflow is rejected as well (the original case this test covered).
        let bytes = [0xFF, 0xFF, 0xFF, 0xFF, 0x7F];
        let mut r = Reader::new(&bytes);
        assert_eq!(
            r.read_varint(),
            Err(NetError::InvalidField("varint overflow"))
        );
    }

    #[test]
    fn canonical_varint_boundaries_are_accepted() {
        // Every value at a width boundary round-trips exactly once.
        for value in [
            0,
            1,
            127,
            128,
            16_383,
            16_384,
            (1 << 21) - 1,
            1 << 21,
            u32::MAX,
        ] {
            let mut w = Writer::new();
            w.write_varint(value);
            let encoded = w.as_slice().to_vec();
            let mut r = Reader::new(&encoded);
            assert_eq!(r.read_varint(), Ok(value));
            assert!(r.is_empty(), "canonical encoding consumed exactly");
        }
    }
}
