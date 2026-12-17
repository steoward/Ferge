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
//! A client must be given an [`AuthenticatedTrust`] policy and an [`Identity`]
//! verifier; a server must be given a signing [`Identity`]. Constructing a
//! session without them fails closed at handshake time instead of falling back
//! to unauthenticated encryption.
//!
//! [`AuthenticatedTrust`] is deliberately a strict subset of [`TrustPolicy`]:
//! it cannot express [`TrustPolicy::Ephemeral`], so
//! [`SecureSession::client_secure`] has no way to silently run an
//! unauthenticated handshake. A caller that really wants opportunistic
//! encryption has to name it: see [`SecureSession::client_unauthenticated`].
//!
//! [`SecureSession`] is a type alias for the generic [`Session`], so the
//! generic constructors ([`Session::client_with_trust`] and friends) remain
//! callable on the alias with any [`TrustPolicy`], including `Ephemeral`. The
//! type-level guarantee above covers the secure constructors, not the alias:
//! use [`SecureSession::client_secure`] when the guarantee matters.
//!
//! [`Aead`]: crate::crypto::Aead
//! [`KeyExchange`]: crate::crypto::KeyExchange

use std::sync::Arc;

use crate::auth::{TofuStore, TrustPolicy};
use crate::crypto::Identity;
use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};
use crate::session::{Session, SessionConfig, SessionTable};
use crate::session_transport::SessionTransport;
use crate::transport::{ReliableChannel, ReliableChannelConfig};

/// Trust configuration accepted by [`SecureSession::client_secure`].
///
/// This is the authenticated subset of [`TrustPolicy`]: it cannot represent
/// [`TrustPolicy::Ephemeral`], so passing it to the secure constructor cannot
/// silently select an unauthenticated handshake. There is intentionally no
/// `Default` implementation - the caller has to choose a policy explicitly -
/// and a [`TrustPolicy`] must be converted with [`TryFrom`], which refuses the
/// ephemeral variant.
///
/// For the explicitly unauthenticated case use
/// [`SecureSession::client_unauthenticated`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthenticatedTrust {
    /// Only this exact server identity key is accepted.
    Pinned([u8; 32]),
    /// Trust on first use, with a store that can be shared and persisted.
    Tofu(TofuStore),
}

/// A [`TrustPolicy`] was refused because it cannot authenticate the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnauthenticatedTrust;

impl std::fmt::Display for UnauthenticatedTrust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "ephemeral trust accepts any signed identity; \
             use SecureSession::client_unauthenticated to opt in explicitly",
        )
    }
}

impl std::error::Error for UnauthenticatedTrust {}

impl From<AuthenticatedTrust> for TrustPolicy {
    fn from(trust: AuthenticatedTrust) -> Self {
        match trust {
            AuthenticatedTrust::Pinned(pin) => Self::Pinned(pin),
            AuthenticatedTrust::Tofu(store) => Self::Tofu(store),
        }
    }
}

impl TryFrom<TrustPolicy> for AuthenticatedTrust {
    type Error = UnauthenticatedTrust;

    fn try_from(trust: TrustPolicy) -> Result<Self, Self::Error> {
        match trust {
            TrustPolicy::Pinned(pin) => Ok(Self::Pinned(pin)),
            TrustPolicy::Tofu(store) => Ok(Self::Tofu(store)),
            TrustPolicy::Ephemeral => Err(UnauthenticatedTrust),
        }
    }
}

/// A [`Session`] using the production AEAD and key exchange.
pub type SecureSession = Session<ChaCha20Poly1305Aead, X25519KeyExchange>;

/// A [`SessionTable`] using the production AEAD and key exchange.
pub type SecureSessionTable = SessionTable<ChaCha20Poly1305Aead, X25519KeyExchange>;

/// A [`SessionTransport`] using the production AEAD and key exchange.
///
/// This is the usable end-to-end stack: a session sealed with
/// ChaCha20-Poly1305 over X25519 carried by a reliable channel, with the
/// transport header authenticated from the session key once the handshake
/// establishes (see [`crate::session_transport`]).
pub type SecureSessionTransport = SessionTransport<ChaCha20Poly1305Aead, X25519KeyExchange>;

impl SecureSession {
    /// Client endpoint sealed with ChaCha20-Poly1305 and X25519, authenticating
    /// the server identity according to `trust`.
    ///
    /// `trust` cannot be [`TrustPolicy::Ephemeral`]; use
    /// [`Self::client_unauthenticated`] for that explicit opt-in.
    pub fn client_secure(
        config: SessionConfig,
        trust: AuthenticatedTrust,
        verifier: Arc<dyn Identity>,
    ) -> Self {
        Self::client_with_trust(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            trust.into(),
            verifier,
        )
    }

    /// Client endpoint that deliberately runs **unauthenticated** encryption.
    ///
    /// This is the explicit opt-in for [`TrustPolicy::Ephemeral`]: any
    /// correctly signed identity is accepted, so an on-path attacker who
    /// completes its own self-consistent handshake is indistinguishable from
    /// the real server. The name is meant to be visible at the call site; use
    /// [`Self::client_secure`] with a pinned or TOFU policy otherwise.
    pub fn client_unauthenticated(config: SessionConfig, verifier: Arc<dyn Identity>) -> Self {
        Self::client_with_trust(
            config,
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            TrustPolicy::Ephemeral,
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

impl SecureSessionTransport {
    /// Client end of the composed stack: ChaCha20-Poly1305 over X25519,
    /// authenticating the server identity according to `trust`, carried by a
    /// reliable channel configured with `channel`.
    ///
    /// `trust` cannot be [`TrustPolicy::Ephemeral`]; use
    /// [`SecureSession::client_unauthenticated`] plus [`SessionTransport::new`]
    /// for that explicit opt-in.
    pub fn client_secure(
        config: SessionConfig,
        trust: AuthenticatedTrust,
        verifier: Arc<dyn Identity>,
        channel: ReliableChannelConfig,
    ) -> Self {
        Self::new(
            SecureSession::client_secure(config, trust, verifier),
            ReliableChannel::new(channel),
        )
    }

    /// Server end of the composed stack, signing the handshake with
    /// `identity` and carried by a reliable channel configured with `channel`.
    pub fn server_secure(
        config: SessionConfig,
        identity: Arc<dyn Identity>,
        channel: ReliableChannelConfig,
    ) -> Self {
        Self::new(
            SecureSession::server_secure(config, identity),
            ReliableChannel::new(channel),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::test_identity::TestIdentity;
    use crate::auth::HandshakeError;
    use crate::session::SessionOutput;
    use crate::transport::{LinkConfig, Loopback, ReliableChannelConfig};

    /// First `Send` output, i.e. the message that goes on the wire.
    fn sent(outputs: Vec<SessionOutput>) -> Option<Vec<u8>> {
        outputs.into_iter().find_map(|output| match output {
            SessionOutput::Send(message) => Some(message),
            _ => None,
        })
    }

    fn config() -> SessionConfig {
        SessionConfig {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }

    /// Server session for single-round-trip handshake tests.
    ///
    /// The shipped default enforces the HELLO cookie challenge; these tests
    /// drive one HELLO/WELCOME exchange and assert its exact output, so they
    /// use the pre-cookie mode explicitly. [`link`] keeps the default, and the
    /// enforced challenge has its own tests in `session`.
    fn mechanics_server(identity: Arc<TestIdentity>) -> SecureSession {
        SecureSession::server_secure(config(), identity).without_hello_cookie()
    }

    fn link() -> (Loopback, SecureSession, SecureSession) {
        link_with(11, 12)
    }

    /// A link whose peers use the given identity seeds.
    ///
    /// Distinct seeds give distinct identities and, with them, distinct
    /// ephemeral keys, so two calls are two genuinely different sessions — the
    /// property a re-handshake rotation depends on.
    fn link_with(client_seed: u8, server_seed: u8) -> (Loopback, SecureSession, SecureSession) {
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
        let client =
            SecureSession::client_unauthenticated(config(), Arc::new(TestIdentity::new(client_seed)));
        let server = SecureSession::server_secure(config(), Arc::new(TestIdentity::new(server_seed)));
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
    fn secure_handshake_data_replay_and_rehandshake_over_loopback() {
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

        // Rotation is a re-handshake: the caller builds new sessions and runs
        // the handshake again. Both ends are replaced, and nothing is announced
        // inside the old channel — there is no rotation message left to lose,
        // so a lost frame cannot wedge a rotation that does not exist in-band.
        let old_frame = client.seal(b"sealed before the rotation", now).unwrap();
        let old_session_id = client.session_id();
        let (mut new_loopback, mut new_client, mut new_server) = link_with(21, 22);
        let mut new_client_payloads = Vec::new();
        let mut new_server_payloads = Vec::new();
        for message in new_client.start(0.0) {
            new_loopback.client.queue(message).unwrap();
        }
        let mut new_now = 0.0;
        for _ in 0..3000 {
            new_now += 1.0 / 120.0;
            pump(
                &mut new_loopback,
                &mut new_client,
                &mut new_server,
                new_now,
                &mut new_client_payloads,
                &mut new_server_payloads,
            );
            if new_client.is_established() && new_server.is_established() {
                break;
            }
        }
        assert!(
            new_client.is_established() && new_server.is_established(),
            "the re-handshake must establish"
        );
        assert_ne!(
            new_client.session_id(),
            old_session_id,
            "a fresh handshake derives a fresh session"
        );
        assert_eq!(new_client.epoch(), 0, "a new session starts at epoch 0");

        // A frame sealed on the old key does not belong to the new session.
        assert!(
            new_server.receive(&old_frame, new_now).is_empty(),
            "the pre-rotation frame must not open through the new session"
        );

        // Data flows again in the new session, both ways.
        let frame = new_client.seal(b"after rotation", new_now).unwrap();
        new_loopback.client.queue(frame).unwrap();
        for _ in 0..600 {
            new_now += 1.0 / 120.0;
            pump(
                &mut new_loopback,
                &mut new_client,
                &mut new_server,
                new_now,
                &mut new_client_payloads,
                &mut new_server_payloads,
            );
            if new_server_payloads.last().map(Vec::as_slice) == Some(b"after rotation".as_slice()) {
                break;
            }
        }
        assert_eq!(
            new_server_payloads.last().unwrap().as_slice(),
            b"after rotation",
            "data must flow in the re-handshaked session"
        );
    }

    #[test]
    fn secure_session_table_establishes_and_routes() {
        let now = 0.0;
        let server_identity = Arc::new(TestIdentity::new(12));
        let mut table = SecureSessionTable::secure(config(), server_identity).without_hello_cookie();
        let mut client =
            SecureSession::client_unauthenticated(config(), Arc::new(TestIdentity::new(11)));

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
            AuthenticatedTrust::Pinned(pin),
            Arc::new(TestIdentity::new(11)),
        );
        let mut server = mechanics_server(Arc::new(TestIdentity::new(12)));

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

    /// F3: the "secure" constructor must have no path to an unauthenticated
    /// handshake. `Ephemeral` is refused rather than silently accepted, and the
    /// only way to get it is the explicitly named insecure constructor.
    #[test]
    fn secure_constructor_refuses_ephemeral_trust() {
        assert_eq!(
            AuthenticatedTrust::try_from(TrustPolicy::Ephemeral),
            Err(UnauthenticatedTrust),
            "Ephemeral must not convert into a secure trust configuration"
        );
        // The refusal is explicit and carries a message naming the opt-in.
        assert!(UnauthenticatedTrust.to_string().contains("client_unauthenticated"));
    }

    /// F3: the authenticated policies still convert losslessly (and a TOFU
    /// store stays shared, so a pin accepted by the session is observable).
    #[test]
    fn secure_constructor_accepts_authenticated_policies() {
        let pin = [9u8; 32];
        assert_eq!(
            AuthenticatedTrust::try_from(TrustPolicy::Pinned(pin)),
            Ok(AuthenticatedTrust::Pinned(pin))
        );
        let store = TofuStore::with_pin(pin);
        let converted = AuthenticatedTrust::try_from(TrustPolicy::Tofu(store.clone()))
            .expect("TOFU is an authenticated policy");
        assert_eq!(converted, AuthenticatedTrust::Tofu(store.clone()));
        assert_eq!(
            TrustPolicy::from(converted),
            TrustPolicy::Tofu(store),
            "conversion must not lose the shared pin"
        );
    }

    /// F3: the explicit insecure constructor is the ephemeral path, and it is
    /// labelled as such by its name rather than hidden behind a default.
    #[test]
    fn unauthenticated_constructor_is_explicit_and_establishable() {
        let now = 0.0;
        let mut client =
            SecureSession::client_unauthenticated(config(), Arc::new(TestIdentity::new(11)));
        let mut server = mechanics_server(Arc::new(TestIdentity::new(12)));

        let hello = client.start(now).pop().expect("hello");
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
        assert!(server.receive(&confirm, now).contains(&SessionOutput::Established));
    }

    /// A pinned client must reject a server presenting another identity key,
    /// even when that server signs its own WELCOME correctly: the pin is
    /// checked before any key is derived and no CONFIRM is emitted.
    #[test]
    fn pinned_client_rejects_a_different_server_identity() {
        let now = 0.0;
        let pin = TestIdentity::new(12).public_key_bytes();
        let mut client = SecureSession::client_secure(
            config(),
            AuthenticatedTrust::Pinned(pin),
            Arc::new(TestIdentity::new(11)),
        );
        let mut impostor = mechanics_server(Arc::new(TestIdentity::new(13)));

        let hello = client.start(now).pop().expect("hello");
        let welcome = sent(impostor.receive(&hello, now)).expect("self-consistent welcome");
        let outputs = client.receive(&welcome, now);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)),
            "a different identity must fail the pin, not fall back: {outputs:?}"
        );
        assert!(
            !outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))),
            "no CONFIRM may be sent after a pin mismatch"
        );
        assert!(!client.is_established());
    }

    /// The TOFU store handed to the secure constructor is shared with the
    /// caller: a pin accepted during a real handshake stays observable
    /// afterwards (so it can be persisted instead of reopening first use on
    /// the next connection).
    #[test]
    fn tofu_pin_is_shared_with_the_caller_through_a_handshake() {
        let now = 0.0;
        let store = TofuStore::new();
        let mut client = SecureSession::client_secure(
            config(),
            AuthenticatedTrust::Tofu(store.clone()),
            Arc::new(TestIdentity::new(11)),
        );
        let mut server = mechanics_server(Arc::new(TestIdentity::new(12)));

        let hello = client.start(now).pop().expect("hello");
        let welcome = sent(server.receive(&hello, now)).expect("welcome");
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        assert!(server.receive(&confirm, now).contains(&SessionOutput::Established));

        let server_key = TestIdentity::new(12).public_key_bytes();
        assert_eq!(store.trusted(), Some(server_key));
        assert_eq!(client.trusted_server_key(), Some(server_key));
    }

    /// A TOFU store that is already pinned to another key must fail the
    /// handshake and keep its pin: never a silent downgrade to first use.
    #[test]
    fn tofu_store_pinned_to_another_key_never_downgrades_to_first_use() {
        let now = 0.0;
        let existing = [0xAB; 32];
        let store = TofuStore::with_pin(existing);
        let mut client = SecureSession::client_secure(
            config(),
            AuthenticatedTrust::Tofu(store.clone()),
            Arc::new(TestIdentity::new(11)),
        );
        let mut server = mechanics_server(Arc::new(TestIdentity::new(12)));

        let hello = client.start(now).pop().expect("hello");
        let welcome = sent(server.receive(&hello, now)).expect("welcome");
        let outputs = client.receive(&welcome, now);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)),
            "a stored pin mismatch must fail closed: {outputs:?}"
        );
        assert_eq!(
            store.trusted(),
            Some(existing),
            "the rejected key must never replace the stored pin"
        );
        assert!(!client.is_established());
    }
}
