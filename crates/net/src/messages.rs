//! Typed messages carried by the reliable transport.

use crate::serialize::{NetError, Reader, Writer};
use crate::snapshot::Delta;

pub const MESSAGE_DELTA: u8 = 1;
pub const MESSAGE_PING: u8 = 2;

/// Application-level payload; the transport only sees opaque bytes.
#[derive(Debug, Clone, PartialEq)]
pub enum NetMessage {
    /// One planned world-state delta packet.
    Delta(Delta),
    /// Round-trip probe.
    Ping { id: u32 },
}

impl NetMessage {
    /// Encodes the message, refusing a delta section larger than
    /// [`crate::snapshot::MAX_DELTA_ENTRIES`].
    pub fn encode(&self) -> Result<Vec<u8>, NetError> {
        let mut w = Writer::new();
        match self {
            NetMessage::Delta(delta) => {
                w.write_u8(MESSAGE_DELTA);
                w.write_raw(&delta.to_bytes()?);
            }
            NetMessage::Ping { id } => {
                w.write_u8(MESSAGE_PING);
                w.write_varint(*id);
            }
        }
        Ok(w.into_inner())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut r = Reader::new(bytes);
        match r.read_u8()? {
            MESSAGE_DELTA => {
                let rest = r.read_raw(r.remaining())?;
                Ok(NetMessage::Delta(Delta::from_bytes(rest)?))
            }
            MESSAGE_PING => {
                let id = r.read_varint()?;
                if !r.is_empty() {
                    return Err(NetError::InvalidField("trailing bytes"));
                }
                Ok(NetMessage::Ping { id })
            }
            _ => Err(NetError::InvalidField("message tag")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::EntityState;

    #[test]
    fn ping_roundtrips() {
        let message = NetMessage::Ping { id: 42 };
        assert_eq!(
            NetMessage::decode(&message.encode().unwrap()).unwrap(),
            message
        );
    }

    #[test]
    fn delta_roundtrips() {
        let delta = Delta {
            tick: 9,
            baseline_tick: 8,
            added: vec![(3, EntityState::default())],
            ..Delta::default()
        };
        let message = NetMessage::Delta(delta);
        assert_eq!(
            NetMessage::decode(&message.encode().unwrap()).unwrap(),
            message
        );
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut ping = NetMessage::Ping { id: 3 }.encode().unwrap();
        ping.push(0);
        assert!(NetMessage::decode(&ping).is_err());

        let mut delta = NetMessage::Delta(Delta::default()).encode().unwrap();
        delta.push(0);
        assert!(NetMessage::decode(&delta).is_err());
    }

    #[test]
    fn oversized_delta_sections_are_refused() {
        let message = NetMessage::Delta(Delta {
            removed: vec![0; crate::snapshot::MAX_DELTA_ENTRIES + 1],
            ..Delta::default()
        });
        assert!(matches!(message.encode(), Err(NetError::InvalidField(_))));
    }

    #[test]
    fn unknown_and_truncated_messages_are_rejected() {
        assert!(NetMessage::decode(&[99]).is_err());
        assert!(NetMessage::decode(&[]).is_err());
        assert!(NetMessage::decode(&[MESSAGE_DELTA, 1, 2]).is_err());
    }
}
