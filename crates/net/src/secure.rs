//! Secure session constructors backed by the production primitives.
//!
//! [`Session`] and [`SessionTable`] are generic over [`Aead`] and
//! [`KeyExchange`]; this module pins them to the vetted RustCrypto
//! implementations from [`crate::rustcrypto`]:
//!
//! - [`ChaCha20Poly1305Aead`]: ChaCha20-Poly1305 with HKDF-SHA256 key derivation
//! - [`X25519KeyExchange`]: X25519 Diffie-Hellman
//!
//! Production callers should prefer [`SecureSession::client_secure`],
//! [`SecureSession::server_secure`] and [`SecureSessionTable::secure`] over
//! assembling the primitives by hand. The insecure primitives used by the
//! session tests are test-only and must never be used outside `#[cfg(test)]`.
//!
//! A client must be given a [`TrustPolicy`] and an [`Identity`] verifier; a
//! server must be given a signing [`Identity`]. Constructing a session without
//! them fails closed at handshake time instead of falling back to
//! unauthenticated encryption.
//!
//! [`Aead`]: crate::crypto::Aead
//! [`KeyExchange`]: crate::crypto::KeyExchange

use std::sync::Arc;

use crate::auth::TrustPolicy;
use crate::crypto::Identity;
use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};
use crate::session::{Session, SessionConfig, SessionTable};

/// A [`Session`] using the production AEAD and key exchange.
pub type SecureSession = Session<ChaCha20Poly1305Aead, X25519KeyExchange>;

/// A [`SessionTable`] using the production AEAD and key exchange.
pub type SecureSessionTable = SessionTable<ChaCha20Poly1305Aead, X25519KeyExchange>;

impl SecureSession {
    /// Client endpoint sealed with ChaCha20-Poly1305 and X25519, trusting the
    /// server identity according to `trust`.
    pub fn client_secure(
        config: SessionConfig,
        trust: TrustPolicy,
        verifier: Arc<dyn Identity>,
    ) -> Self {
        Self::client_with_trust(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            trust,
            verifier,
        )
    }

    /// Server endpoint sealed with ChaCha20-Poly1305 and X25519, signing the
    /// handshake transcript with `identity`.
    pub fn server_secure(config: SessionConfig, identity: Arc<dyn Identity>) -> Self {
        Self::server_with_identity(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            identity,
        )
    }
}

impl SecureSessionTable {
    /// Table with the default session cap, using ChaCha20-Poly1305 and X25519.
    pub fn secure(config: SessionConfig, identity: Arc<dyn Identity>) -> Self {
        Self::with_identity(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            identity,
        )
    }

    /// Table holding at most `max_sessions` sessions, using the same
    /// production primitives.
    pub fn secure_with_capacity(
        config: SessionConfig,
        identity: Arc<dyn Identity>,
        max_sessions: usize,
    ) -> Self {
        Self::with_capacity_and_identity(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            max_sessions,
            identity,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::test_identity::TestIdentity;
    use crate::session::SessionOutput;
    use crate::transport::{LinkConfig, Loopback, ReliableChannelConfig};

    fn config() -> SessionConfig {
        SessionConfig {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }

    fn link() -> (Loopback, SecureSession, SecureSession) {
        let loopback = Loopback::new(
            ReliableChannelConfig::default(),
            LinkConfig {
                latency: 0.02,
                jitter: 0.01,
                loss: 0.1,
                duplicate: 0.05,
                reorder: 0.02,
            },
            0xBEEF,
        );
        let client = SecureSession::client_secure(
            config(),
            TrustPolicy::Ephemeral,
            Arc::new(TestIdentity::new(11)),
        );
        let server = SecureSession::server_secure(config(), Arc::new(TestIdentity::new(12)));
        (loopback, client, server)
    }

    /// One simulated step: deliver, process, queue replies, run heartbeats.
    fn pump(
        loopback: &mut Loopback,
        client: &mut SecureSession,
        server: &mut SecureSession,
        now: f64,
        client_payloads: &mut Vec<Vec<u8>>,
        server_payloads: &mut Vec<Vec<u8>>,
    ) {
        loopback.step(1.0 / 120.0);
        for message in loopback.server.take_delivered() {
            for output in server.receive(&message, now) {
                match output {
                    SessionOutput::Send(message) => loopback.server.queue(message).unwrap(),
                    SessionOutput::Payload(payload) => server_payloads.push(payload),
                    _ => {}
                }
            }
        }
        for message in loopback.client.take_delivered() {
            for output in client.receive(&message, now) {
                match output {
                    SessionOutput::Send(message) => loopback.client.queue(message).unwrap(),
                    SessionOutput::Payload(payload) => client_payloads.push(payload),
                    _ => {}
                }
            }
        }
        for output in client.tick(now) {
            if let SessionOutput::Send(message) = output {
                loopback.client.queue(message).unwrap();
            }
        }
        for output in server.tick(now) {
            if let SessionOutput::Send(message) = output {
                loopback.server.queue(message).unwrap();
            }
        }
    }

    #[test]
    fn secure_handshake_data_replay_and_rekey_over_loopback() {
        let (mut loopback, mut client, mut server) = link();
        let mut client_payloads = Vec::new();
        let mut server_payloads = Vec::new();
        let mut now = 0.0;
        for message in client.start(now) {
            loopback.client.queue(message).unwrap();
        }

        // Complete handshake with the production cipher and key exchange.
        for _ in 0..3000 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut client_payloads,
                &mut server_payloads,
            );
            if client.is_established() && server.is_established() {
                break;
            }
        }
        assert!(client.is_established(), "client handshake");
        assert!(server.is_established(), "server handshake");
        assert_eq!(client.session_id(), server.session_id());

        // Data roundtrip.
        let frame = client.seal(b"secure payload", now).unwrap();
        loopback.client.queue(frame.clone()).unwrap();
        for _ in 0..600 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut client_payloads,
                &mut server_payloads,
            );
            if !server_payloads.is_empty() {
                break;
            }
        }
        assert_eq!(server_payloads, vec![b"secure payload".to_vec()]);

        // Replaying the exact same sealed frame must not deliver it twice.
        loopback.client.queue(frame).unwrap();
        let delivered = server_payloads.len();
        for _ in 0..600 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut client_payloads,
                &mut server_payloads,
            );
        }
        assert_eq!(
            server_payloads.len(),
            delivered,
            "replayed frame must be rejected"
        );

        // One REKEY rotates both sides.
        assert_eq!(client.epoch(), 0);
        assert_eq!(server.epoch(), 0);
        let rekey = client.rekey(now).unwrap();
        loopback.client.queue(rekey).unwrap();
        for _ in 0..1200 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut client_payloads,
                &mut server_payloads,
            );
            if server.epoch() == 1 {
                break;
            }
        }
        assert_eq!(server.epoch(), 1, "server must adopt the new epoch");
        assert_eq!(client.epoch(), 1, "client switched when it sent REKEY");

        // Data flows again under the rotated key.
        let frame = client.seal(b"after rekey", now).unwrap();
        loopback.client.queue(frame).unwrap();
        for _ in 0..600 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut client_payloads,
                &mut server_payloads,
            );
            if server_payloads.last().map(Vec::as_slice) == Some(b"after rekey".as_slice()) {
                break;
            }
        }
        assert_eq!(
            server_payloads.last().unwrap().as_slice(),
            b"after rekey",
            "data must flow in the new epoch"
        );
    }

    #[test]
    fn secure_session_table_establishes_and_routes() {
        let now = 0.0;
        let server_identity = Arc::new(TestIdentity::new(12));
        let mut table = SecureSessionTable::secure(config(), server_identity);
        let mut client = SecureSession::client_secure(
            config(),
            TrustPolicy::Ephemeral,
            Arc::new(TestIdentity::new(11)),
        );

        let hello = client.start(now).pop().unwrap();
        let (id, welcome) = table
            .handle(&hello, now)
            .into_iter()
            .find_map(|(id, output)| match output {
                SessionOutput::Send(message) => Some((id, message)),
                _ => None,
            })
            .expect("welcome");
        let confirm = client
            .receive(&welcome, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        let outputs = table.handle(&confirm, now);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::Established));
        let ack = outputs
            .iter()
            .find_map(|(_, output)| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("confirm ack");
        client.receive(&ack, now);
        assert!(client.is_established());
        assert!(table.is_established(id));

        let sealed = client.seal(b"through the table", now).unwrap();
        let outputs = table.handle(&sealed, now);
        assert!(outputs.iter().any(|(session_id, output)| *session_id == id
            && *output == SessionOutput::Payload(b"through the table".to_vec())));
    }

    /// §7.1: a pinned identity over the real primitives establishes, agrees on
    /// the derived session id and carries data.
    #[test]
    fn pinned_identity_handshake_over_production_primitives() {
        let now = 0.0;
        let pin = TestIdentity::new(12).public_key_bytes();
        let mut client = SecureSession::client_secure(
            config(),
            TrustPolicy::Pinned(pin),
            Arc::new(TestIdentity::new(11)),
        );
        let mut server = SecureSession::server_secure(config(), Arc::new(TestIdentity::new(12)));

        let hello = client.start(now).pop().unwrap();
        let welcome = server
            .receive(&hello, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("welcome");
        let confirm = client
            .receive(&welcome, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        let outputs = server.receive(&confirm, now);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = outputs
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("ack");
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());

        let sealed = client.seal(b"pinned over real crypto", now).unwrap();
        assert!(server
            .receive(&sealed, now)
            .contains(&SessionOutput::Payload(
                b"pinned over real crypto".to_vec()
            )));
    }
}
