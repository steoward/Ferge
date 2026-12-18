//! Session management and authenticated packet protection.
//!
//! A [`Session`] runs a small authenticated handshake over a reliable
//! channel, then wraps application payloads with an [`Aead`]:
//!
//! ```text
//! client                                      server
//!   HELLO  { version, suites, nonce, public key } ->
//!                                               <- WELCOME { version, suites,
//!                                                    derived session id, nonce,
//!                                                    public key, identity, sig }
//!   verify transcript + identity signature
//!   key = AEAD(shared(secret), salt = T2, info)
//!   SEALED { CONFIRM = H(T2 ‖ id) }             ->
//!                                               <- SEALED { CONFIRM_ACK = H(T2 ‖ id) }
//!   SEALED { DATA | PING | PONG | CLOSE } <-> SEALED { ... }
//! ```
//!
//! Protocol version 3 (current) binds the whole transcript (version, both
//! suite ids, both roles, both ephemeral public keys, both independent nonces
//! and the server identity key) into `T2`; version 2 is the documented legacy
//! wire protocol and binds its own version the same way. The session id and
//! the HKDF salt are derived from `T2`; the client re-derives and re-verifies
//! both instead of trusting the WELCOME header. CONFIRM bodies are
//! role-labelled transcript digests, so they also prove agreement on the
//! transcript, not merely key possession. Version 1 is unauthenticated and is
//! never accepted.
//!
//! Every sealed frame carries the session id and a per-direction sequence
//! number. The nonce is derived from (sender role, sequence) and the header is
//! authenticated as associated data, so tampering, cross-session injection and
//! replays are rejected by a 64-bit sliding [`ReplayWindow`].
//!
//! A session keeps the key its handshake installed for its whole life: **key
//! rotation is a re-handshake.** Older versions also rotated in-band, by
//! sealing a `REKEY` frame (tag 7) that made both ends derive the next key and
//! switch epoch; that required a reliable delivery of the announcement inside an
//! unreliable channel, and a lost announcement left the sender on a key the peer
//! could not open. The frame, the derivation and the previous-epoch fallback are
//! gone. A caller that wants a new key closes the session and runs [`Session`]
//! again. The receive path still recognises tag 7 and refuses it with
//! [`SessionFault::RemovedMessage`], because a peer that still speaks the old
//! version deserves an error rather than silence.
//!
//! The HELLO is guarded by a stateless cookie challenge, on by default for
//! every server ([`Session::without_hello_cookie`],
//! [`SessionTable::without_hello_cookie`] turn it off):
//!
//! ```text
//! client                                      server
//!   HELLO  { version, suites, nonce, public key } ->
//!                                               <- HELLO_CHALLENGE { cookie }
//!   HELLO  { version, suites, nonce, public key, cookie } ->
//!                                               <- WELCOME { ... }
//! ```
//!
//! The cookie is a truncated HKDF-SHA256 PRF, keyed by a server secret rotated
//! per time bucket, over the client nonce, its ephemeral key and the bucket
//! number. The server compares it in constant time against the current and
//! previous bucket and only then generates its own key pair, so a forged or
//! expired cookie never costs an X25519 operation. The cookie is an optional
//! suffix of the HELLO encoding: a peer that never receives a challenge keeps
//! sending the original encoding. Version 3 is the cookie protocol: a
//! version-3 HELLO must complete the challenge before any key pair exists.
//! Version 2 is the documented legacy exception and is never challenged, so
//! pre-cookie peers keep working; the per-source token bucket and the session
//! table's capacity cap remain their admission bound.
//!
//! Production callers should build sessions through the secure constructors
//! in [`crate::secure`], which plug in the vetted RustCrypto primitives from
//! [`crate::rustcrypto`] and require a trust policy plus an identity. The
//! AEAD/key-exchange pair in the tests below is intentionally insecure and
//! remains **test-only**.

use std::sync::Arc;

use crate::auth::{
    confirm_body, derive_session_id, session_key_info, transcript_key, transcript_t0,
    transcript_t1, transcript_t2, welcome_signature_message, ConfirmRole, HandshakeError,
    TrustPolicy, AUTH_SUITE_ED25519_PINNED, CIPHER_SUITE_CHACHA20POLY1305, LEGACY_PROTOCOL_VERSION,
};
use crate::crypto::{Aead, Identity, KeyExchange, HANDSHAKE_NONCE_LEN, NONCE_LEN};
use crate::serialize::{Reader, Writer};
use crate::transport::{HeaderDirection, HEADER_KEY_BYTES};

pub use crate::auth::PROTOCOL_VERSION;

const KIND_HELLO: u8 = 1;
const KIND_WELCOME: u8 = 2;
const KIND_SEALED: u8 = 3;
const KIND_HELLO_CHALLENGE: u8 = 4;

/// Length of a HELLO cookie: 128 bits of the HKDF-SHA256 PRF output.
pub const HELLO_COOKIE_LEN: usize = 16;

/// Seconds per HELLO cookie time bucket.
///
/// A cookie verifies against its own bucket and the one before it, so it
/// survives one rotation boundary; the server secret rotates every bucket.
pub const HELLO_COOKIE_PERIOD: f64 = 30.0;

/// HKDF info that derives a bucket secret from the long-lived server secret.
const HELLO_COOKIE_SECRET_LABEL: &[u8] = b"ferge-net-hello-cookie-secret-v1";
/// HKDF info prefix of the cookie PRF itself.
const HELLO_COOKIE_LABEL: &[u8] = b"ferge-net-hello-cookie-v1";

const TAG_CONFIRM: u8 = 1;
const TAG_CONFIRM_ACK: u8 = 2;
const TAG_DATA: u8 = 3;
const TAG_PING: u8 = 4;
const TAG_PONG: u8 = 5;
const TAG_CLOSE: u8 = 6;
/// Tag 7 was `REKEY`, the in-band key rotation this protocol version removed.
///
/// Nothing seals this tag any more — a session rotates by re-handshaking — but
/// the receive path still has to recognise it: a peer that speaks the older
/// protocol sends it, and ignoring an unknown tag would leave that peer's
/// rotation half-applied and invisible. The value stays reserved forever.
/// Reusing 7 for a different message would make an old peer's REKEY frame look
/// like the new message — the peer would "silently agree" to whatever that
/// message did, which is a session-hijacking class of bug. An assertion in the
/// tests pins the numbering so a future tag cannot take this value.
const TAG_RETIRED_REKEY: u8 = 7;

/// Overwrites secret bytes before releasing them.
///
/// The crate has no `zeroize` dependency (the dependency list is shared with
/// the rest of the workspace), so key material is wiped by hand: every byte is
/// overwritten with zero and the length is cleared. The retained capacity
/// therefore holds only zeros. `black_box` keeps the wipe observable so the
/// optimizer cannot elide it.
fn wipe_secret(bytes: &mut Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(bytes.as_mut_slice());
    bytes.clear();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    Client,
    Server,
}

impl SessionRole {
    fn peer(self) -> Self {
        match self {
            SessionRole::Client => SessionRole::Server,
            SessionRole::Server => SessionRole::Client,
        }
    }

    fn tag(self) -> u8 {
        match self {
            SessionRole::Client => 0xC1,
            SessionRole::Server => 0x5E,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionConfig {
    /// Seconds of silence before a heartbeat is sent.
    pub ping_interval: f64,
    /// Seconds of silence before the session is declared dead.
    pub timeout: f64,
    /// Seconds before an unfinished handshake is abandoned.
    pub handshake_timeout: f64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }
}

/// A frame this protocol version refuses, reported so a caller can say why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFault {
    /// A sealed frame carried `tag`, one of the messages this protocol version
    /// removed. The session is over: the peer speaks a wire protocol this end
    /// no longer accepts, so continuing would mean two different sessions.
    RemovedMessage {
        /// The tag byte that was removed, as it appeared on the wire.
        tag: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutput {
    /// Queue this message on the reliable channel.
    Send(Vec<u8>),
    /// Authenticated application payload.
    Payload(Vec<u8>),
    /// The handshake completed.
    Established,
    /// The peer closed the session.
    Closed,
    /// A frame was refused and the session ended. Terminal, like [`Self::Closed`],
    /// but it names what was wrong: see [`SessionFault`].
    Fault(SessionFault),
    /// Heartbeat or handshake deadline expired.
    TimedOut,
    /// The handshake was rejected locally. Nothing is sent on the wire.
    Failed(HandshakeError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    HelloSent,
    Handshaking,
    WelcomeSent,
    Established,
    Closed,
}

/// 64-bit sliding replay window (bit `d` set means `highest - d` was seen).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayWindow {
    highest: u64,
    bitmap: u64,
    initialized: bool,
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn highest(&self) -> Option<u64> {
        self.initialized.then_some(self.highest)
    }

    /// Whether `sequence` is fresh (not too old, not already seen).
    pub fn would_accept(&self, sequence: u64) -> bool {
        if !self.initialized {
            return true;
        }
        if sequence > self.highest {
            return true;
        }
        let distance = self.highest - sequence;
        distance < 64 && (self.bitmap & (1 << distance)) == 0
    }

    /// Records a sequence number that was accepted.
    pub fn mark(&mut self, sequence: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest = sequence;
            self.bitmap = 1;
            return;
        }
        if sequence > self.highest {
            let shift = sequence - self.highest;
            self.bitmap = if shift >= 64 { 0 } else { self.bitmap << shift };
            self.bitmap |= 1;
            self.highest = sequence;
        } else {
            let distance = self.highest - sequence;
            if distance < 64 {
                self.bitmap |= 1 << distance;
            }
        }
    }
}

/// One endpoint of an encrypted session.
pub struct Session<A: Aead, K: KeyExchange> {
    role: SessionRole,
    /// Wire protocol version this endpoint speaks: 3 by default, 2 only when a
    /// test drives the documented legacy path. A server adopts the version of
    /// the HELLO it accepts.
    version: u16,
    config: SessionConfig,
    aead: A,
    key_exchange: K,
    state: State,
    session_id: u32,
    key: Vec<u8>,
    /// Current key epoch; every sealed frame carries it.
    ///
    /// A session keeps the epoch its handshake installed, which is 0: the
    /// field survives because the epoch is part of the wire format and of the
    /// nonce/AAD domain, not because a session can move to another one.
    epoch: u16,
    send_sequence: u32,
    receive_window: ReplayWindow,
    local_nonce: [u8; HANDSHAKE_NONCE_LEN],
    remote_nonce: [u8; HANDSHAKE_NONCE_LEN],
    local_public: Vec<u8>,
    peer_public: Vec<u8>,
    /// T1: transcript after HELLO.
    t1: [u8; 32],
    /// T2: the final transcript, also the HKDF salt.
    transcript: [u8; 32],
    /// How the client decides whether the server identity is acceptable.
    trust: Option<TrustPolicy>,
    /// Server signing identity, or the client's signature verifier.
    identity: Option<Arc<dyn Identity>>,
    /// The last local handshake error, if any.
    failed: Option<HandshakeError>,
    started_at: f64,
    /// Whether `started_at` is meaningful (a start/HELLO was processed).
    started: bool,
    last_received: f64,
    last_sent: f64,
    /// Whether a cookie-less HELLO is answered with a stateless challenge.
    hello_cookie: bool,
    /// Server cookie secret; all zero until drawn from the key exchange.
    cookie_secret: [u8; 32],
    /// Client: the cookie echoed from the last challenge.
    cookie: Option<[u8; HELLO_COOKIE_LEN]>,
}

impl<A: Aead, K: KeyExchange> Session<A, K> {
    /// Client without a trust policy or verifier.
    ///
    /// It can send a HELLO but fails closed on WELCOME with
    /// [`HandshakeError::IdentityRequired`]; use [`Self::client_with_trust`]
    /// for a handshake that can actually establish.
    pub fn client(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::new(SessionRole::Client, config, aead, key_exchange)
    }

    /// Client that trusts the server identity according to `trust`, verifying
    /// signatures with `verifier`.
    pub fn client_with_trust(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        trust: TrustPolicy,
        verifier: Arc<dyn Identity>,
    ) -> Self {
        let mut session = Self::new(SessionRole::Client, config, aead, key_exchange);
        session.trust = Some(trust);
        session.identity = Some(verifier);
        session
    }

    /// Server without a signing identity.
    ///
    /// It rejects HELLOs with [`HandshakeError::IdentityRequired`]; use
    /// [`Self::server_with_identity`] for a handshake that can establish.
    pub fn server(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::new(SessionRole::Server, config, aead, key_exchange)
    }

    /// Server that authenticates WELCOMEs with `identity`.
    pub fn server_with_identity(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        identity: Arc<dyn Identity>,
    ) -> Self {
        let mut session = Self::new(SessionRole::Server, config, aead, key_exchange);
        session.identity = Some(identity);
        session
    }

    /// Turns on the stateless HELLO cookie challenge for this server: a
    /// cookie-less version-3 HELLO is answered with a challenge instead of a
    /// WELCOME, and no server key pair is generated until the echoed cookie
    /// verifies. Version 2 is the documented legacy path and is never
    /// challenged.
    ///
    /// This is the default for a server session; the call is kept for
    /// symmetry with [`Self::without_hello_cookie`] and for readers.
    ///
    /// The cookie secret is drawn from [`KeyExchange::handshake_nonce`] on the
    /// first challenge; a [`SessionTable`] shares one secret across the
    /// sessions it creates (see [`SessionTable::with_hello_cookie`]).
    pub fn with_hello_cookie(mut self) -> Self {
        self.hello_cookie = true;
        self
    }

    /// Turns the HELLO cookie challenge off for this server.
    ///
    /// Only for a deployment that already bounds HELLO work another way (a
    /// front proxy that challenges connections, or a pre-cookie peer set) and
    /// for tests that drive raw handshake bytes: without the cookie, an
    /// unauthenticated HELLO costs the server an ephemeral key pair. Version-3
    /// peers are then answered with a WELCOME directly, exactly as version-2
    /// peers always are.
    pub fn without_hello_cookie(mut self) -> Self {
        self.hello_cookie = false;
        self
    }

    fn new(role: SessionRole, config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self {
            role,
            version: PROTOCOL_VERSION,
            config,
            aead,
            key_exchange,
            state: State::Idle,
            session_id: 0,
            key: Vec::new(),
            epoch: 0,
            send_sequence: 0,
            receive_window: ReplayWindow::new(),
            local_nonce: [0; HANDSHAKE_NONCE_LEN],
            remote_nonce: [0; HANDSHAKE_NONCE_LEN],
            local_public: Vec::new(),
            peer_public: Vec::new(),
            t1: [0; 32],
            transcript: [0; 32],
            trust: None,
            identity: None,
            failed: None,
            started_at: 0.0,
            started: false,
            last_received: 0.0,
            last_sent: 0.0,
            hello_cookie: role == SessionRole::Server,
            cookie_secret: [0; 32],
            cookie: None,
        }
    }

    /// The last local handshake error, if the handshake was rejected.
    ///
    /// A new handshake attempt clears it: a rejection leaves a server endpoint
    /// `Idle` (and a client endpoint retryable), so the answer always describes
    /// the attempt in progress rather than one that a later success replaced.
    pub fn failure(&self) -> Option<HandshakeError> {
        self.failed
    }

    /// The configured trust policy, including the TOFU store.
    ///
    /// A [`crate::auth::TofuStore`] is shared by clones, so a pin stored during
    /// the handshake stays readable here (and from the caller's copy) after the
    /// session is done; persist it with
    /// [`crate::auth::TofuStore::to_persisted`].
    pub fn trust_policy(&self) -> Option<&TrustPolicy> {
        self.trust.as_ref()
    }

    /// The server identity key currently remembered by a TOFU policy, if any.
    pub fn trusted_server_key(&self) -> Option<[u8; 32]> {
        match self.trust.as_ref()? {
            TrustPolicy::Tofu(store) => store.trusted(),
            TrustPolicy::Pinned(_) | TrustPolicy::Ephemeral => None,
        }
    }

    pub fn role(&self) -> SessionRole {
        self.role
    }

    pub fn is_established(&self) -> bool {
        self.state == State::Established
    }

    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    /// Whether this session still holds secret key material.
    ///
    /// True while the current or previous-epoch session key is retained. Every
    /// terminal path (handshake failure, [`Self::close`], timeout, exhausted
    /// rotation) wipes both, and `Drop` wipes them as a backstop, so a retained
    /// session can be checked for zeroization. The key-exchange ephemeral
    /// secret is released through `KeyExchange::forget_secret` on the same
    /// paths, but the generic trait cannot observe it, so it is not part of
    /// this answer.
    pub fn retains_secret(&self) -> bool {
        !self.key.is_empty()
    }

    /// The 32-bit session id, once the handshake derived it: a routing
    /// label, not a credential.
    ///
    /// The id is public on the wire (in WELCOME and in every sealed frame
    /// header) and only selects which session a message belongs to. It
    /// authenticates nothing by itself: a sealed frame is accepted only if it
    /// also opens under this session's AEAD key, and the server identity is
    /// accepted only by the configured [`TrustPolicy`]. `None` before the
    /// handshake derives it, and for the reserved value 0, which
    /// [`crate::auth::derive_session_id`] never yields.
    pub fn session_id(&self) -> Option<u32> {
        (self.session_id != 0).then_some(self.session_id)
    }

    /// The transport header-MAC key for the datagrams this endpoint sends
    /// (`security-net` #4).
    ///
    /// `None` unless the session is established at the current protocol version:
    /// a legacy peer has no authenticated-header framing on the wire, so a
    /// channel composed with it must stay untagged rather than shift its bytes
    /// under a peer that would parse them silently. The compositor installs this
    /// with `ReliableChannel::set_header_auth`, paired with
    /// [`Self::peer_header_key`] for the opposite direction.
    pub fn local_header_key(&self) -> Option<[u8; HEADER_KEY_BYTES]> {
        self.header_key(true)
    }

    /// The transport header-MAC key for the datagrams this endpoint receives.
    pub fn peer_header_key(&self) -> Option<[u8; HEADER_KEY_BYTES]> {
        self.header_key(false)
    }

    /// One derivation site for both directions: `local` picks the key this
    /// endpoint writes with, otherwise the one it accepts.
    fn header_key(&self, local: bool) -> Option<[u8; HEADER_KEY_BYTES]> {
        if self.state != State::Established || self.version != PROTOCOL_VERSION {
            return None;
        }
        let direction = match (self.role, local) {
            (SessionRole::Client, true) => HeaderDirection::ClientToServer,
            (SessionRole::Client, false) => HeaderDirection::ServerToClient,
            (SessionRole::Server, true) => HeaderDirection::ServerToClient,
            (SessionRole::Server, false) => HeaderDirection::ClientToServer,
        };
        crate::transport::derive_header_key(&self.key, direction)
    }

    /// Client: generates the key pair and returns the HELLO message.
    /// Server: returns nothing (it answers a HELLO).
    pub fn start(&mut self, now: f64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if self.role == SessionRole::Client && self.state == State::Idle {
            // Same rule as the server HELLO arm: a new attempt owns the verdict.
            self.failed = None;
            self.local_public = self.key_exchange.generate();
            if self.local_public.is_empty() {
                // OS randomness failed: fail closed instead of panicking or
                // sending a HELLO with no ephemeral key.
                self.key_exchange.forget_secret();
                self.failed = Some(HandshakeError::CryptoFailure);
                return out;
            }
            self.local_nonce = self.key_exchange.handshake_nonce();
            if self.local_nonce == [0; HANDSHAKE_NONCE_LEN] {
                // No HELLO can be built from a zero nonce; release the
                // just-generated ephemeral instead of leaving it in an Idle,
                // retryable session.
                self.reset_handshake();
                self.failed = Some(HandshakeError::TranscriptMismatch);
                return out;
            }
            let Some(local_key) = transcript_key(&self.local_public).copied() else {
                // A key of any other width cannot be bound into the
                // fixed-width transcript unambiguously.
                self.reset_handshake();
                self.failed = Some(HandshakeError::CryptoFailure);
                return out;
            };
            self.t1 = transcript_t1(
                &transcript_t0(
                    self.version,
                    AUTH_SUITE_ED25519_PINNED,
                    CIPHER_SUITE_CHACHA20POLY1305,
                ),
                &local_key,
                &self.local_nonce,
            );
            self.started_at = now;
            self.started = true;
            self.last_sent = now;
            self.state = State::HelloSent;
            out.push(self.build_hello());
        }
        out
    }

    fn build_hello(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(self.version);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(&self.local_nonce);
        w.write_varint(self.local_public.len() as u32);
        w.write_raw(&self.local_public);
        // The cookie is an optional suffix: absent on the first HELLO, echoed
        // verbatim after a challenge.
        if let Some(cookie) = self.cookie {
            w.write_varint(cookie.len() as u32);
            w.write_raw(&cookie);
        }
        w.into_inner()
    }

    /// Stateless challenge answering a cookie-less HELLO.
    ///
    /// It carries only the cookie: nothing about this server is remembered
    /// between the challenge and the retried HELLO.
    fn build_hello_challenge(
        &self,
        nonce: &[u8; HANDSHAKE_NONCE_LEN],
        public: &[u8],
        now: f64,
    ) -> Option<Vec<u8>> {
        let bucket = cookie_bucket(now);
        let secret = bucket_secret(&self.cookie_secret, bucket)?;
        let cookie = hello_cookie(&secret, nonce, public, bucket)?;
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO_CHALLENGE);
        w.write_u16(self.version);
        w.write_raw(&cookie);
        Some(w.into_inner())
    }

    /// Makes sure a server cookie secret exists, drawing one from the key
    /// exchange's randomness on first use. Fails closed on the zero sentinel.
    fn ensure_cookie_secret(&mut self) -> bool {
        if self.cookie_secret != [0; HANDSHAKE_NONCE_LEN] {
            return true;
        }
        match fresh_cookie_secret(&mut self.key_exchange) {
            Some(secret) => {
                self.cookie_secret = secret;
                true
            }
            None => false,
        }
    }

    fn build_welcome(&self) -> Option<Vec<u8>> {
        let identity = self.identity.as_ref()?;
        let identity_pk = identity.public_key();
        let signature = identity.sign(&welcome_signature_message(&self.transcript))?;
        let mut w = Writer::new();
        w.write_u8(KIND_WELCOME);
        w.write_u16(self.version);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_u32(self.session_id);
        w.write_raw(&self.local_nonce);
        w.write_varint(self.local_public.len() as u32);
        w.write_raw(&self.local_public);
        w.write_raw(&identity_pk);
        w.write_raw(&signature);
        Some(w.into_inner())
    }

    /// HKDF salt: the final transcript, so every handshake field feeds the key.
    fn salt(&self) -> [u8; 32] {
        self.transcript
    }

    fn key_info(&self) -> Vec<u8> {
        session_key_info(AUTH_SUITE_ED25519_PINNED, CIPHER_SUITE_CHACHA20POLY1305)
    }

    /// Derives and installs the session key from an already validated shared
    /// secret, or reports failure.
    ///
    /// A key is installed only when the AEAD could derive a non-empty key from
    /// a non-empty shared secret. Callers must abort the handshake on `false`
    /// and never proceed with an empty key.
    fn install_key(&mut self, shared: &[u8]) -> bool {
        let Some(key) = self.aead.derive_key(shared, &self.salt(), &self.key_info()) else {
            self.key_exchange.forget_secret();
            return false;
        };
        if key.is_empty() {
            self.key_exchange.forget_secret();
            return false;
        }
        wipe_secret(&mut self.key);
        self.key = key;
        self.key_exchange.forget_secret();
        true
    }

    /// Records a local handshake failure and reports it. The wire stays silent.
    fn fail(&mut self, error: HandshakeError, close: bool) -> Vec<SessionOutput> {
        self.failed = Some(error);
        self.forget_secrets();
        if close {
            self.state = State::Closed;
        }
        vec![SessionOutput::Failed(error)]
    }

    /// Releases every piece of secret material this session holds.
    ///
    /// Called on every terminal path (failure, close, timeout, rotation) and
    /// from `Drop`, so a retained `Session` never keeps a usable key.
    fn forget_secrets(&mut self) {
        self.key_exchange.forget_secret();
        wipe_secret(&mut self.key);
    }

    /// Clears material from an aborted HELLO so a forged message leaves no
    /// half-initialized session behind.
    fn reset_handshake(&mut self) {
        wipe_secret(&mut self.key);
        self.key_exchange.forget_secret();
        self.peer_public.clear();
        self.local_public.clear();
        self.remote_nonce = [0; HANDSHAKE_NONCE_LEN];
        self.local_nonce = [0; HANDSHAKE_NONCE_LEN];
        self.t1 = [0; 32];
        self.transcript = [0; 32];
        self.session_id = 0;
    }

    /// Whether `public` is acceptable for the configured key exchange.
    fn valid_peer_public(&self, public: &[u8]) -> bool {
        if public.is_empty() {
            return false;
        }
        match self.key_exchange.public_key_len() {
            Some(expected) => public.len() == expected,
            None => true,
        }
    }

    fn seal_frame(&mut self, tag: u8, body: &[u8]) -> Option<Vec<u8>> {
        if self.key.is_empty() {
            return None;
        }
        // Never reuse a (key, nonce) pair: stop at the sequence limit instead
        // of wrapping. Only a new handshake installs a fresh key and resets
        // the counter, so the limit is terminal for this session.
        if self.send_sequence == u32::MAX {
            return None;
        }
        let sequence = self.send_sequence;
        self.send_sequence += 1;
        let epoch = self.epoch;
        let nonce = nonce_for(self.role, epoch, sequence);
        let aad = aad_for(self.session_id, epoch, sequence);
        let mut plaintext = Vec::with_capacity(1 + body.len());
        plaintext.push(tag);
        plaintext.extend_from_slice(body);
        let ciphertext = self.aead.seal(&self.key, &nonce, &aad, &plaintext);
        if ciphertext.is_empty() {
            // The AEAD refused the key or input. Never emit a tagless body:
            // the frame fails, and the consumed sequence is never reused.
            return None;
        }

        let mut w = Writer::new();
        w.write_u8(KIND_SEALED);
        w.write_u32(self.session_id);
        w.write_u16(epoch);
        w.write_u32(sequence);
        w.write_raw(&ciphertext);
        Some(w.into_inner())
    }

    /// Handles one message from the peer.
    pub fn receive(&mut self, message: &[u8], now: f64) -> Vec<SessionOutput> {
        let mut out = Vec::new();
        if self.state == State::Closed {
            return out;
        }
        let mut reader = Reader::new(message);
        let Ok(kind) = reader.read_u8() else {
            return out;
        };
        match kind {
            KIND_HELLO => {
                if self.role != SessionRole::Server || self.state != State::Idle {
                    return out;
                }
                // A fresh HELLO supersedes whatever an earlier attempt reported:
                // the rejection below stays observable until the endpoint is
                // driven again.
                self.failed = None;
                // Version first: a foreign-version HELLO may not parse under
                // the current layout, but it must still be reported as
                // unsupported rather than silently dropped. Version 3 is
                // current; version 2 is the documented legacy path.
                let Some(version) = message
                    .get(1..3)
                    .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
                else {
                    return out;
                };
                if version != PROTOCOL_VERSION && version != LEGACY_PROTOCOL_VERSION {
                    return self.fail(HandshakeError::UnsupportedVersion, false);
                }
                let Some(hello) = parse_hello(message) else {
                    return out;
                };
                if hello.auth_suite != AUTH_SUITE_ED25519_PINNED
                    || hello.cipher_suite != CIPHER_SUITE_CHACHA20POLY1305
                {
                    return self.fail(HandshakeError::SuiteMismatch, false);
                }
                let nonce = hello.nonce;
                let public = hello.public;
                if self.identity.is_none() {
                    return self.fail(HandshakeError::IdentityRequired, false);
                }
                if !self.valid_peer_public(public) {
                    return self.fail(HandshakeError::InvalidPeerPublicKey, false);
                }
                if nonce == [0; HANDSHAKE_NONCE_LEN] {
                    return self.fail(HandshakeError::TranscriptMismatch, false);
                }
                let Some(peer_key) = transcript_key(public).copied() else {
                    // `public_key_len() == None` admits any length, but the
                    // fixed-width transcript can only bind exactly 32 bytes.
                    return self.fail(HandshakeError::InvalidPeerPublicKey, false);
                };
                self.version = version;
                // Version 3 is the cookie protocol: while the endpoint
                // enforces cookies, a v3 HELLO must complete the stateless
                // challenge before any key pair exists. Version 2 predates the
                // exchange and stays accepted without a cookie.
                let cookie_required = self.hello_cookie && version != LEGACY_PROTOCOL_VERSION;
                if cookie_required {
                    match hello.cookie {
                        None => {
                            // No cookie yet: answer with a stateless challenge
                            // and generate nothing. No handshake state is kept.
                            if !self.ensure_cookie_secret() {
                                return self.fail(HandshakeError::CookieInvalid, false);
                            }
                            let Some(challenge) = self.build_hello_challenge(&nonce, public, now)
                            else {
                                return self.fail(HandshakeError::CookieInvalid, false);
                            };
                            out.push(SessionOutput::Send(challenge));
                            return out;
                        }
                        Some(cookie) => {
                            // Constant-time PRF check over this nonce and key
                            // and a live time bucket, before the expensive key
                            // generation.
                            if !verify_hello_cookie(
                                &self.cookie_secret,
                                &nonce,
                                public,
                                &cookie,
                                now,
                            ) {
                                return self.fail(HandshakeError::CookieInvalid, false);
                            }
                        }
                    }
                }
                self.remote_nonce = nonce;
                self.peer_public = public.to_vec();
                // From here on the message was plausible enough to start the
                // handshake deadline, even if the key turns out unusable.
                self.started_at = now;
                self.started = true;
                self.local_public = self.key_exchange.generate();
                if self.local_public.is_empty() {
                    self.reset_handshake();
                    return self.fail(HandshakeError::CryptoFailure, false);
                }
                self.local_nonce = self.key_exchange.handshake_nonce();
                if self.local_nonce == [0; HANDSHAKE_NONCE_LEN]
                    || self.local_nonce == self.remote_nonce
                {
                    self.reset_handshake();
                    return self.fail(HandshakeError::TranscriptMismatch, false);
                }
                // The peer key must be contributory before anything is signed:
                // never sign a handshake that cannot derive a key.
                let Some(mut shared) = self.key_exchange.shared_secret(&self.peer_public) else {
                    self.reset_handshake();
                    return self.fail(HandshakeError::InvalidPeerPublicKey, false);
                };
                self.t1 = transcript_t1(
                    &transcript_t0(
                        self.version,
                        AUTH_SUITE_ED25519_PINNED,
                        CIPHER_SUITE_CHACHA20POLY1305,
                    ),
                    &peer_key,
                    &self.remote_nonce,
                );
                let Some(identity_pk) =
                    self.identity.as_ref().map(|identity| identity.public_key())
                else {
                    self.reset_handshake();
                    return self.fail(HandshakeError::IdentityRequired, false);
                };
                let Some(local_key) = transcript_key(&self.local_public).copied() else {
                    self.reset_handshake();
                    return self.fail(HandshakeError::CryptoFailure, false);
                };
                self.transcript =
                    transcript_t2(&self.t1, &local_key, &self.local_nonce, &identity_pk);
                self.session_id = derive_session_id(&self.transcript);
                let installed = self.install_key(&shared);
                wipe_secret(&mut shared);
                if !installed {
                    self.reset_handshake();
                    return self.fail(HandshakeError::InvalidPeerPublicKey, false);
                }
                self.last_received = now;
                self.last_sent = now;
                let Some(welcome) = self.build_welcome() else {
                    self.reset_handshake();
                    return self.fail(HandshakeError::IdentityRequired, false);
                };
                self.state = State::WelcomeSent;
                out.push(SessionOutput::Send(welcome));
            }
            KIND_HELLO_CHALLENGE => {
                if self.role != SessionRole::Client || self.state != State::HelloSent {
                    return out;
                }
                let Ok(version) = reader.read_u16() else {
                    return out;
                };
                if version != self.version {
                    return self.fail(HandshakeError::UnsupportedVersion, true);
                }
                let Ok(cookie) = reader.read_raw(HELLO_COOKIE_LEN) else {
                    return out;
                };
                if !reader.is_empty() {
                    return out;
                }
                let mut cookie_bytes = [0u8; HELLO_COOKIE_LEN];
                cookie_bytes.copy_from_slice(cookie);
                self.cookie = Some(cookie_bytes);
                // Retry with the same nonce and ephemeral key: only the cookie
                // is added, so the server's PRF over them still matches.
                self.last_sent = now;
                out.push(SessionOutput::Send(self.build_hello()));
            }
            KIND_WELCOME => {
                if self.role != SessionRole::Client || self.state != State::HelloSent {
                    return out;
                }
                let Ok(version) = reader.read_u16() else {
                    return out;
                };
                if version != self.version {
                    return self.fail(HandshakeError::UnsupportedVersion, true);
                }
                let (Ok(auth_suite), Ok(cipher_suite)) = (reader.read_u8(), reader.read_u8())
                else {
                    return out;
                };
                if auth_suite != AUTH_SUITE_ED25519_PINNED
                    || cipher_suite != CIPHER_SUITE_CHACHA20POLY1305
                {
                    return self.fail(HandshakeError::SuiteMismatch, true);
                }
                let Ok(session_id) = reader.read_u32() else {
                    return out;
                };
                let Ok(nonce) = reader.read_raw(HANDSHAKE_NONCE_LEN) else {
                    return out;
                };
                let nonce: [u8; HANDSHAKE_NONCE_LEN] = nonce.try_into().expect("32 bytes");
                let Ok(length) = reader.read_varint() else {
                    return out;
                };
                let Ok(public) = reader.read_raw(length as usize) else {
                    return out;
                };
                let Ok(identity_pk) = reader.read_raw(32) else {
                    return out;
                };
                let Ok(signature) = reader.read_raw(64) else {
                    return out;
                };
                if !reader.is_empty() {
                    return out;
                }
                if !self.valid_peer_public(public) {
                    return self.fail(HandshakeError::InvalidPeerPublicKey, true);
                }
                if nonce == [0; HANDSHAKE_NONCE_LEN] || nonce == self.local_nonce {
                    return self.fail(HandshakeError::TranscriptMismatch, true);
                }
                let Some(peer_key) = transcript_key(public).copied() else {
                    // `public_key_len() == None` admits any length, but the
                    // fixed-width transcript can only bind exactly 32 bytes.
                    return self.fail(HandshakeError::InvalidPeerPublicKey, true);
                };
                let identity_pk: [u8; 32] = identity_pk.try_into().expect("32 bytes");
                let signature: [u8; 64] = signature.try_into().expect("64 bytes");
                let Some(trust) = self.trust.as_ref() else {
                    return self.fail(HandshakeError::IdentityRequired, true);
                };
                // The pin/store decides first; a mismatch never falls back.
                // The first-use decision is re-checked atomically after the
                // signature verifies (see below).
                let trust_decision = match trust {
                    TrustPolicy::Pinned(pin) => {
                        if *pin != identity_pk {
                            Err(HandshakeError::PinnedKeyMismatch)
                        } else {
                            Ok(false)
                        }
                    }
                    TrustPolicy::Tofu(store) => store.check(&identity_pk),
                    TrustPolicy::Ephemeral => Ok(false),
                };
                if let Err(error) = trust_decision {
                    return self.fail(error, true);
                }
                let Some(verifier) = self.identity.clone() else {
                    return self.fail(HandshakeError::IdentityRequired, true);
                };
                // Re-derive T2 and the session id: never trust the header.
                let transcript = transcript_t2(&self.t1, &peer_key, &nonce, &identity_pk);
                let derived_session_id = derive_session_id(&transcript);
                if derived_session_id != session_id {
                    return self.fail(HandshakeError::TranscriptMismatch, true);
                }
                let signature_message = welcome_signature_message(&transcript);
                if !verifier.verify(&identity_pk, &signature_message, &signature) {
                    return self.fail(HandshakeError::BadServerSignature, true);
                }
                // Only a key whose signature verified may be remembered, and
                // only once the session key was actually derived.
                let Some(mut shared) = self.key_exchange.shared_secret(&peer_key) else {
                    return self.fail(HandshakeError::InvalidPeerPublicKey, true);
                };
                self.peer_public = peer_key.to_vec();
                self.remote_nonce = nonce;
                self.transcript = transcript;
                let installed = self.install_key(&shared);
                wipe_secret(&mut shared);
                if !installed {
                    return self.fail(HandshakeError::InvalidPeerPublicKey, true);
                }
                self.session_id = derived_session_id;
                // Atomic compare-and-set after verification: a concurrent
                // first-use session may have pinned another (also verified)
                // key since our early check. The loser must fail loudly.
                let pin_result = match self.trust.as_ref() {
                    Some(TrustPolicy::Tofu(store)) => Some(store.check_and_store(identity_pk)),
                    _ => None,
                };
                if let Some(Err(error)) = pin_result {
                    return self.fail(error, true);
                }
                self.last_received = now;
                self.state = State::Handshaking;
                let body = confirm_body(&self.transcript, self.session_id, ConfirmRole::Client);
                if let Some(confirm) = self.seal_frame(TAG_CONFIRM, &body) {
                    self.last_sent = now;
                    out.push(SessionOutput::Send(confirm));
                }
            }
            KIND_SEALED => {
                let Ok(session_id) = reader.read_u32() else {
                    return out;
                };
                if session_id != self.session_id || self.key.is_empty() {
                    return out;
                }
                let Ok(epoch) = reader.read_u16() else {
                    return out;
                };
                let Ok(sequence) = reader.read_u32() else {
                    return out;
                };
                // A session holds exactly the epoch its handshake installed:
                // a frame sealed under any other epoch belongs to a session
                // this one replaced, because rotation is a re-handshake now.
                if epoch != self.epoch {
                    return out;
                }
                if !self.receive_window.would_accept(sequence as u64) {
                    return out;
                }
                let Ok(ciphertext) = reader.read_raw(reader.remaining()) else {
                    return out;
                };
                let nonce = nonce_for(self.role.peer(), epoch, sequence);
                let aad = aad_for(session_id, epoch, sequence);
                let Some(plaintext) = self.aead.open(&self.key, &nonce, &aad, ciphertext) else {
                    return out;
                };
                self.receive_window.mark(sequence as u64);
                let Some((&tag, body)) = plaintext.split_first() else {
                    return out;
                };
                // Only a frame that is meaningful in the current state keeps
                // the session alive; gated frames still consume their sequence.
                let meaningful = match tag {
                    TAG_CONFIRM => {
                        self.role == SessionRole::Server && self.state == State::WelcomeSent
                    }
                    TAG_CONFIRM_ACK => {
                        self.role == SessionRole::Client && self.state == State::Handshaking
                    }
                    TAG_DATA | TAG_PING | TAG_PONG | TAG_CLOSE => self.state == State::Established,
                    _ => false,
                };
                if meaningful {
                    self.last_received = now;
                }
                match tag {
                    TAG_CONFIRM => {
                        if self.role == SessionRole::Server && self.state == State::WelcomeSent {
                            let expected = confirm_body(
                                &self.transcript,
                                self.session_id,
                                ConfirmRole::Client,
                            );
                            if body != expected.as_slice() {
                                return self.fail(HandshakeError::TranscriptMismatch, true);
                            }
                            self.state = State::Established;
                            out.push(SessionOutput::Established);
                            let ack_body = confirm_body(
                                &self.transcript,
                                self.session_id,
                                ConfirmRole::Server,
                            );
                            if let Some(ack) = self.seal_frame(TAG_CONFIRM_ACK, &ack_body) {
                                self.last_sent = now;
                                out.push(SessionOutput::Send(ack));
                            }
                        }
                    }
                    TAG_CONFIRM_ACK => {
                        if self.role == SessionRole::Client && self.state == State::Handshaking {
                            let expected = confirm_body(
                                &self.transcript,
                                self.session_id,
                                ConfirmRole::Server,
                            );
                            if body != expected.as_slice() {
                                return self.fail(HandshakeError::TranscriptMismatch, true);
                            }
                            self.state = State::Established;
                            out.push(SessionOutput::Established);
                        }
                    }
                    TAG_DATA if self.state == State::Established => {
                        out.push(SessionOutput::Payload(body.to_vec()));
                    }
                    TAG_PING if self.state == State::Established => {
                        if let Some(pong) = self.seal_frame(TAG_PONG, &[]) {
                            self.last_sent = now;
                            out.push(SessionOutput::Send(pong));
                        }
                    }
                    TAG_PONG => {}
                    TAG_RETIRED_REKEY => {
                        // A peer that still runs the version with in-band
                        // rotation. Dropping the frame silently would leave it
                        // on a key this session no longer holds, so the two
                        // ends would disagree without either saying so: refuse
                        // it loudly and end the session instead. The tag is
                        // only readable under this session's own key, so the
                        // report cannot be forged by a third party.
                        self.state = State::Closed;
                        self.forget_secrets();
                        out.push(SessionOutput::Fault(SessionFault::RemovedMessage {
                            tag: TAG_RETIRED_REKEY,
                        }));
                    }
                    TAG_CLOSE if self.state == State::Established => {
                        self.state = State::Closed;
                        self.forget_secrets();
                        out.push(SessionOutput::Closed);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        out
    }

    /// Encrypts an application payload, or `None` before establishment or once
    /// the sequence space is exhausted.
    ///
    /// The `u32` sequence counter is the only bound: nothing reserves room for
    /// an in-band rotation any more, so a session seals until the counter
    /// reaches its limit, where [`Self::tick`] closes it instead of going mute.
    pub fn seal(&mut self, payload: &[u8], now: f64) -> Option<Vec<u8>> {
        if self.state != State::Established || self.send_sequence == u32::MAX {
            return None;
        }
        let message = self.seal_frame(TAG_DATA, payload)?;
        self.last_sent = now;
        Some(message)
    }

    /// Announces a clean close and moves to the closed state from any state.
    ///
    /// A CLOSE frame is only produced from `Established` (and only when one can
    /// be sealed); every other state closes locally so a caller treating
    /// `close()` as terminal never leaves a half-open session behind.
    pub fn close(&mut self, now: f64) -> Option<Vec<u8>> {
        if self.state == State::Closed {
            self.forget_secrets();
            return None;
        }
        let message = if self.state == State::Established {
            self.seal_frame(TAG_CLOSE, &[])
        } else {
            None
        };
        self.last_sent = now;
        self.state = State::Closed;
        self.forget_secrets();
        message
    }

    /// Current key epoch.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    // In-band key rotation is gone: `Session::rekey`, the `REKEY` frame it
    // announced, the ratchet that derived the next key (`next_key`), the
    // previous-epoch key and window kept for late frames, and the high-water
    // reservation that existed only to leave room for the announcement.
    //
    // Rotation is a re-handshake: the caller builds a new `Session` and runs
    // the handshake again, which installs a fresh key and resets both sequence
    // counters through the ordinary `install_key` path. Nothing here is
    // unreachable-but-kept for a future rotation: #8 will decide the key
    // schedule for a rotation that no longer exists in-band, and re-adding a
    // ratchet nobody calls would be that decision half-made.

    /// Drives heartbeats and deadlines.
    pub fn tick(&mut self, now: f64) -> Vec<SessionOutput> {
        let mut out = Vec::new();
        match self.state {
            State::Established => {
                // Timeout takes precedence: a silent peer is reported as
                // TimedOut even when the sequence space is also exhausted.
                if now - self.last_received > self.config.timeout {
                    self.state = State::Closed;
                    self.forget_secrets();
                    out.push(SessionOutput::TimedOut);
                } else if self.send_sequence == u32::MAX {
                    // The sequence space is terminal for this session: there
                    // is no in-band rotation to hand it a fresh counter, so
                    // close instead of going mute until the timeout fires.
                    self.state = State::Closed;
                    self.forget_secrets();
                    out.push(SessionOutput::Closed);
                } else if now - self.last_sent >= self.config.ping_interval {
                    if let Some(ping) = self.seal_frame(TAG_PING, &[]) {
                        self.last_sent = now;
                        out.push(SessionOutput::Send(ping));
                    }
                }
            }
            State::Idle => {
                // Defense in depth: a half-open session that was fed a HELLO
                // but never completed it is abandoned after the timeout.
                if self.started && now - self.started_at > self.config.handshake_timeout {
                    self.state = State::Closed;
                    self.forget_secrets();
                    out.push(SessionOutput::TimedOut);
                }
            }
            State::HelloSent | State::Handshaking | State::WelcomeSent
                if now - self.started_at > self.config.handshake_timeout =>
            {
                self.state = State::Closed;
                self.forget_secrets();
                out.push(SessionOutput::TimedOut);
            }
            _ => {}
        }
        out
    }
}

impl<A: Aead, K: KeyExchange> Drop for Session<A, K> {
    fn drop(&mut self) {
        self.forget_secrets();
        // The cookie secret is server configuration with the same sensitivity
        // as a key: wipe it (and the client's echoed cookie) on drop.
        self.cookie_secret.fill(0);
        std::hint::black_box(self.cookie_secret);
        if let Some(cookie) = self.cookie.as_mut() {
            cookie.fill(0);
            std::hint::black_box(cookie);
        }
    }
}

/// Server-side collection of sessions, keyed by session id.
///
/// HELLO messages create a session; sealed frames are routed by the session id
/// in their header. The id is a routing label, not a credential: routing finds
/// the session, and the AEAD under that session's key is what accepts the
/// frame. A HELLO whose id collides with an existing session is refused and
/// never replaces the incumbent, established or half-open.
///
/// Closed or timed-out sessions are dropped on `tick`.
///
/// HELLO admission is bounded by a per-source token bucket
/// ([`Self::with_hello_rate_limit`], [`DEFAULT_HELLO_BURST`],
/// [`DEFAULT_HELLO_RATE`]) so an unauthenticated flood cannot spend unbounded
/// key-exchange work. The bucket is keyed by the source id the caller passes to
/// [`Self::handle_from`] (the transport peer address, for a networked caller);
/// [`Self::handle`] uses [`DEFAULT_HELLO_SOURCE`] for every peer. At most
/// [`DEFAULT_HELLO_SOURCES`] sources are tracked, evicting the least recently
/// refilled bucket, and a token is only spent on a message that is at least a
/// structurally valid HELLO.
///
/// [`Self::with_hello_cookie`] additionally turns on the stateless HELLO
/// cookie: a cookie-less version-3 HELLO is answered with a challenge (a PRF
/// over the client nonce and ephemeral key under a rotating server secret) and
/// no key pair is generated; the client retries the same HELLO with the
/// cookie, which is verified in constant time for the current or previous time
/// bucket before any key exchange work. Version 2 is the documented legacy
/// path: its HELLOs predate the cookie and are accepted without one even when
/// cookies are enforced. The challenge is on by default because version 3 is
/// the cookie protocol and neither the token bucket nor the session cap can
/// stop a spoofed-source flood from spending one key exchange per HELLO;
/// [`Self::without_hello_cookie`] restores the pre-cookie behaviour for a
/// deployment that bounds that work elsewhere. A challenge is returned as
/// `(0, Send(..))` because no session exists for it.
pub struct SessionTable<A: Aead + Clone, K: KeyExchange + Clone> {
    config: SessionConfig,
    aead: A,
    key_exchange: K,
    identity: Option<Arc<dyn Identity>>,
    sessions: std::collections::BTreeMap<u32, Session<A, K>>,
    max_sessions: usize,
    /// Token-bucket capacity for HELLO admission.
    hello_burst: f64,
    /// Tokens refilled per second.
    hello_rate: f64,
    /// Per-source HELLO buckets, bounded by `max_hello_sources`.
    hello_buckets: std::collections::BTreeMap<u64, HelloBucket>,
    /// Cap on the number of tracked HELLO sources.
    max_hello_sources: usize,
    /// Whether a cookie-less HELLO is answered with a stateless challenge.
    hello_cookie: bool,
    /// Server cookie secret shared by every session this table creates (all
    /// zero until drawn).
    cookie_secret: [u8; 32],
}

/// One source's HELLO token bucket.
#[derive(Debug, Clone, Copy)]
struct HelloBucket {
    /// Tokens currently available.
    tokens: f64,
    /// Time of the last refill; always finite and never decreasing.
    refilled_at: f64,
}

/// Default cap on concurrent sessions held by a [`SessionTable`].
pub const DEFAULT_MAX_SESSIONS: usize = 64;

/// Default HELLO burst accepted by a [`SessionTable`] before rate limiting.
pub const DEFAULT_HELLO_BURST: u32 = 64;

/// Default sustained HELLO rate (per second) of a [`SessionTable`].
pub const DEFAULT_HELLO_RATE: f64 = 128.0;

/// Default cap on the number of HELLO sources a [`SessionTable`] tracks.
pub const DEFAULT_HELLO_SOURCES: usize = 64;

/// Source id used by [`SessionTable::handle`] when the caller does not
/// identify the peer: every peer then shares one bucket.
pub const DEFAULT_HELLO_SOURCE: u64 = 0;

impl<A: Aead + Clone, K: KeyExchange + Clone> SessionTable<A, K> {
    /// Table without a server identity: it rejects every HELLO (fail closed).
    pub fn new(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::with_capacity(config, aead, key_exchange, DEFAULT_MAX_SESSIONS)
    }

    /// Table that authenticates WELCOMEs with `identity`.
    pub fn with_identity(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        identity: Arc<dyn Identity>,
    ) -> Self {
        let mut table = Self::with_capacity(config, aead, key_exchange, DEFAULT_MAX_SESSIONS);
        table.identity = Some(identity);
        table
    }

    /// Builds a table that holds at most `max_sessions` sessions.
    pub fn with_capacity(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        max_sessions: usize,
    ) -> Self {
        Self {
            config,
            aead,
            key_exchange,
            identity: None,
            sessions: std::collections::BTreeMap::new(),
            max_sessions,
            hello_burst: DEFAULT_HELLO_BURST as f64,
            hello_rate: DEFAULT_HELLO_RATE,
            hello_buckets: std::collections::BTreeMap::new(),
            max_hello_sources: DEFAULT_HELLO_SOURCES,
            hello_cookie: true,
            cookie_secret: [0; 32],
        }
    }

    /// Builds a capped table that authenticates WELCOMEs with `identity`.
    pub fn with_capacity_and_identity(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        max_sessions: usize,
        identity: Arc<dyn Identity>,
    ) -> Self {
        let mut table = Self::with_capacity(config, aead, key_exchange, max_sessions);
        table.identity = Some(identity);
        table
    }

    pub fn max_sessions(&self) -> usize {
        self.max_sessions
    }

    /// Sets the HELLO admission budget: at most `burst` HELLOs are processed
    /// immediately per source, then `rate_per_second` refills each bucket.
    ///
    /// A zero burst is clamped to one and a non-positive or non-finite rate
    /// falls back to [`DEFAULT_HELLO_RATE`]: neither may dead-end every
    /// handshake or remove the bound entirely. Every tracked source starts
    /// over with a fresh bucket.
    pub fn with_hello_rate_limit(mut self, burst: u32, rate_per_second: f64) -> Self {
        self.hello_burst = burst.max(1) as f64;
        self.hello_rate = if rate_per_second.is_finite() && rate_per_second > 0.0 {
            rate_per_second
        } else {
            DEFAULT_HELLO_RATE
        };
        self.hello_buckets.clear();
        self
    }

    /// Sets how many distinct HELLO sources are tracked before the least
    /// recently refilled bucket is evicted.
    ///
    /// A zero cap is clamped to one. Eviction resets a source to a full burst
    /// on its next HELLO, so the cap trades memory against how many peers can
    /// hold a bucket at once; the total admitted work stays bounded by
    /// `sources * burst` plus `rate * elapsed`.
    pub fn with_hello_sources(mut self, max_sources: usize) -> Self {
        self.max_hello_sources = max_sources.max(1);
        self.hello_buckets.clear();
        self
    }

    /// Requires every new version-3 HELLO to echo a stateless cookie before
    /// any key exchange work.
    ///
    /// A cookie-less HELLO is answered with a challenge (tagged session id 0)
    /// instead of a WELCOME, and the client retries the same HELLO with the
    /// cookie. Version-2 HELLOs are the documented legacy exception: they
    /// predate the cookie and are never challenged. This is the default (see
    /// [`Self::without_hello_cookie`] to turn it off).
    pub fn with_hello_cookie(mut self) -> Self {
        self.hello_cookie = true;
        self
    }

    /// Answers version-3 HELLOs with a WELCOME directly, without the stateless
    /// cookie challenge.
    ///
    /// Off-default escape hatch for a deployment whose HELLO work is already
    /// bounded elsewhere (a front proxy, a trusted local peer set): without the
    /// cookie every unauthenticated HELLO costs this server an ephemeral key
    /// pair, so the token bucket ([`Self::with_hello_rate_limit`]) is the only
    /// remaining bound and a spoofed-source flood gets that work done.
    pub fn without_hello_cookie(mut self) -> Self {
        self.hello_cookie = false;
        self
    }

    /// Current HELLO budget as `(burst, refill per second)`.
    pub fn hello_rate_limit(&self) -> (u32, f64) {
        (self.hello_burst as u32, self.hello_rate)
    }

    /// Takes one HELLO token for `source`, refilling its bucket up to `now`.
    ///
    /// A non-finite `now` is ignored entirely - no token and no state change -
    /// because an infinite timestamp would fill the bucket and freeze its
    /// refill clock forever. Time moving backwards never refills (and never
    /// rewinds the clock), so a caller cannot manufacture tokens by feeding
    /// decreasing timestamps.
    fn allow_hello_from(&mut self, source: u64, now: f64) -> bool {
        if !now.is_finite() {
            return false;
        }
        if !self.hello_buckets.contains_key(&source) {
            self.make_room_for_hello_source();
            self.hello_buckets.insert(
                source,
                HelloBucket {
                    tokens: self.hello_burst,
                    refilled_at: now,
                },
            );
        }
        let bucket = self
            .hello_buckets
            .get_mut(&source)
            .expect("the bucket was just inserted");
        let elapsed = (now - bucket.refilled_at).max(0.0);
        if elapsed > 0.0 {
            bucket.tokens = (bucket.tokens + elapsed * self.hello_rate).min(self.hello_burst);
            bucket.refilled_at = now;
        }
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Evicts the least recently refilled source when the bucket map is full.
    fn make_room_for_hello_source(&mut self) {
        if self.hello_buckets.len() < self.max_hello_sources {
            return;
        }
        let oldest = self
            .hello_buckets
            .iter()
            .min_by(|a, b| {
                a.1.refilled_at
                    .total_cmp(&b.1.refilled_at)
                    .then(a.0.cmp(b.0))
            })
            .map(|(&source, _)| source);
        if let Some(oldest) = oldest {
            self.hello_buckets.remove(&oldest);
        }
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn session_ids(&self) -> Vec<u32> {
        self.sessions.keys().copied().collect()
    }

    pub fn is_established(&self, session_id: u32) -> bool {
        self.sessions
            .get(&session_id)
            .map(Session::is_established)
            .unwrap_or(false)
    }

    /// Feeds one message from any client. Outputs are tagged with the session
    /// they belong to.
    ///
    /// This entry point has no peer identity, so every HELLO from every peer
    /// spends the same [`DEFAULT_HELLO_SOURCE`] bucket: a peer that floods
    /// HELLOs delays every other peer's handshake until the bucket refills (the
    /// total admitted work stays bounded, but admission is not per peer). It is
    /// therefore only correct for a caller that already serialises one peer per
    /// table (or for local tests); a networked caller must pass the peer
    /// address to [`Self::handle_from`], which is the only way to key admission
    /// per source.
    ///
    /// Local handshake failures of rejected HELLOs are dropped here so a
    /// forged-message flood produces no response; use
    /// [`Self::handle_with_failures`] to observe them.
    pub fn handle(&mut self, message: &[u8], now: f64) -> Vec<(u32, SessionOutput)> {
        self.handle_from(DEFAULT_HELLO_SOURCE, message, now)
    }

    /// Like [`Self::handle`], but keyed by `source` (for example the transport
    /// peer address) so each peer has its own HELLO budget.
    pub fn handle_from(
        &mut self,
        source: u64,
        message: &[u8],
        now: f64,
    ) -> Vec<(u32, SessionOutput)> {
        self.handle_message(source, message, now, false)
    }

    /// Like [`Self::handle`], but also surfaces the local handshake failures
    /// of rejected HELLOs.
    ///
    /// Such diagnostics are tagged with session id 0 because no session was
    /// created for them. The wire stays silent either way: nothing is
    /// returned that should be sent to the peer.
    pub fn handle_with_failures(&mut self, message: &[u8], now: f64) -> Vec<(u32, SessionOutput)> {
        self.handle_from_with_failures(DEFAULT_HELLO_SOURCE, message, now)
    }

    /// Like [`Self::handle_with_failures`], keyed by `source`.
    pub fn handle_from_with_failures(
        &mut self,
        source: u64,
        message: &[u8],
        now: f64,
    ) -> Vec<(u32, SessionOutput)> {
        self.handle_message(source, message, now, true)
    }

    fn handle_message(
        &mut self,
        source: u64,
        message: &[u8],
        now: f64,
        report_hello_failures: bool,
    ) -> Vec<(u32, SessionOutput)> {
        let mut out = Vec::new();
        let Some(&kind) = message.first() else {
            return out;
        };
        if kind == KIND_HELLO {
            // Only a minimally valid HELLO may spend the source's budget: a
            // bare kind byte or a truncated body is dropped for free.
            if !hello_is_admissible(message) {
                return out;
            }
            if !self.allow_hello_from(source, now) {
                if report_hello_failures {
                    out.push((0, SessionOutput::Failed(HandshakeError::RateLimited)));
                }
                return out;
            }
            // `hello_is_admissible` guarantees a version field is present.
            // Version 3 is the cookie protocol; version 2 is legacy and is
            // never challenged, even when cookies are enforced.
            let version = u16::from_le_bytes([message[1], message[2]]);
            let cookie_required = self.hello_cookie && version != LEGACY_PROTOCOL_VERSION;
            if cookie_required && self.cookie_secret == [0; 32] {
                match fresh_cookie_secret(&mut self.key_exchange) {
                    Some(secret) => self.cookie_secret = secret,
                    None => {
                        if report_hello_failures {
                            out.push((0, SessionOutput::Failed(HandshakeError::CookieInvalid)));
                        }
                        return out;
                    }
                }
            }
            let mut session = match self.identity.clone() {
                Some(identity) => Session::server_with_identity(
                    self.config,
                    self.aead.clone(),
                    self.key_exchange.clone(),
                    identity,
                ),
                None => Session::server(self.config, self.aead.clone(), self.key_exchange.clone()),
            };
            // The table owns the cookie secret: the session that issues a
            // challenge is dropped, so the retried HELLO must find the same
            // secret in a fresh session.
            session.hello_cookie = self.hello_cookie;
            session.cookie_secret = self.cookie_secret;
            let outputs = session.receive(message, now);
            return self.admit_hello(session, outputs, report_hello_failures);
        }
        if kind != KIND_SEALED || message.len() < 5 {
            return out;
        }
        let session_id = u32::from_le_bytes([message[1], message[2], message[3], message[4]]);
        let mut closed = false;
        if let Some(session) = self.sessions.get_mut(&session_id) {
            for output in session.receive(message, now) {
                out.push((session_id, output));
            }
            closed = session.is_closed();
        }
        if closed {
            self.sessions.remove(&session_id);
        }
        out
    }

    /// Admits a session whose HELLO just produced `outputs`, or drops it.
    ///
    /// Only a session that actually completed the HELLO (and holds a key) may
    /// occupy a table slot; forged HELLOs are never inserted. In report mode
    /// ([`Self::handle_with_failures`]) the three id-level drops are surfaced
    /// as `(0, Failed(..))` diagnostics just like pre-admission failures; the
    /// default [`Self::handle`] stays response-free.
    fn admit_hello(
        &mut self,
        session: Session<A, K>,
        outputs: Vec<SessionOutput>,
        report_hello_failures: bool,
    ) -> Vec<(u32, SessionOutput)> {
        let mut out = Vec::new();
        if session.state != State::WelcomeSent {
            for output in outputs {
                let forward = match &output {
                    // A stateless challenge is not a session, but it is the
                    // one output that must still reach the peer: the client
                    // needs it to retry. It is tagged with the no-session id 0.
                    SessionOutput::Send(message) => message.first() == Some(&KIND_HELLO_CHALLENGE),
                    SessionOutput::Failed(_) => report_hello_failures,
                    _ => false,
                };
                if forward {
                    out.push((0, output));
                }
            }
            return out;
        }
        let Some(session_id) = session.session_id() else {
            if report_hello_failures {
                // 0 is the "no session" sentinel, so a transcript deriving it
                // cannot be admitted. There is no dedicated `HandshakeError`
                // variant for this id-level rejection.
                out.push((0, SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
            }
            return out;
        };
        // A colliding id must never replace the session already using it.
        if self.sessions.contains_key(&session_id) {
            if report_hello_failures {
                out.push((0, SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
            }
            return out;
        }
        // Bound the table; make room only by evicting a closed session.
        if self.sessions.len() >= self.max_sessions {
            let closed = self
                .sessions
                .iter()
                .find_map(|(&id, session)| session.is_closed().then_some(id));
            match closed {
                Some(id) => {
                    self.sessions.remove(&id);
                }
                None => {
                    if report_hello_failures {
                        // A full table is a local failure to finish the
                        // handshake; `HandshakeError` has no capacity variant.
                        out.push((0, SessionOutput::Failed(HandshakeError::CryptoFailure)));
                    }
                    return out;
                }
            }
        }
        out.extend(outputs.into_iter().map(|output| (session_id, output)));
        self.sessions.insert(session_id, session);
        out
    }

    /// Drives heartbeats and deadlines for every session.
    pub fn tick(&mut self, now: f64) -> Vec<(u32, SessionOutput)> {
        let mut out = Vec::new();
        let mut closed = Vec::new();
        for (&session_id, session) in self.sessions.iter_mut() {
            for output in session.tick(now) {
                out.push((session_id, output));
            }
            if session.is_closed() {
                closed.push(session_id);
            }
        }
        for session_id in closed {
            self.sessions.remove(&session_id);
        }
        out
    }

    /// Encrypts a payload for one session.
    pub fn seal(&mut self, session_id: u32, payload: &[u8], now: f64) -> Option<Vec<u8>> {
        self.sessions.get_mut(&session_id)?.seal(payload, now)
    }

    /// Announces a clean close for one session.
    pub fn close(&mut self, session_id: u32, now: f64) -> Option<Vec<u8>> {
        let (message, closed) = {
            let session = self.sessions.get_mut(&session_id)?;
            let message = session.close(now);
            (message, session.is_closed())
        };
        if closed {
            self.sessions.remove(&session_id);
        }
        message
    }
}

/// Surface fields of a HELLO, shared by the session parser and the table's
/// pre-admission validity check.
struct Hello<'a> {
    auth_suite: u8,
    cipher_suite: u8,
    nonce: [u8; HANDSHAKE_NONCE_LEN],
    public: &'a [u8],
    /// Absent in the original version-2 encoding.
    cookie: Option<[u8; HELLO_COOKIE_LEN]>,
}

/// Parses a complete HELLO, including the optional trailing cookie.
///
/// Structural only: version, suites and key material are the session's job.
/// A cookie of any other length, or trailing bytes after it, is rejected, so
/// the encoding stays canonical.
fn parse_hello(message: &[u8]) -> Option<Hello<'_>> {
    let mut reader = Reader::new(message);
    if reader.read_u8().ok()? != KIND_HELLO {
        return None;
    }
    // The version is validated by the caller before the full parse.
    reader.read_u16().ok()?;
    let auth_suite = reader.read_u8().ok()?;
    let cipher_suite = reader.read_u8().ok()?;
    let nonce = reader.read_raw(HANDSHAKE_NONCE_LEN).ok()?.try_into().ok()?;
    let length = reader.read_varint().ok()?;
    let public = reader.read_raw(length as usize).ok()?;
    let cookie = if reader.is_empty() {
        None
    } else {
        if reader.read_varint().ok()? as usize != HELLO_COOKIE_LEN {
            return None;
        }
        let cookie = reader.read_raw(HELLO_COOKIE_LEN).ok()?.try_into().ok()?;
        if !reader.is_empty() {
            return None;
        }
        Some(cookie)
    };
    Some(Hello {
        auth_suite,
        cipher_suite,
        nonce,
        public,
        cookie,
    })
}

/// Whether a HELLO may spend a token from a [`SessionTable`]'s budget.
///
/// A structurally valid HELLO qualifies. A HELLO naming an unsupported
/// protocol version cannot be parsed with the current layout, but it is
/// bounded work (the session rejects it right after the version field) and is
/// reported as a version mismatch, so it is admitted too. A truncated HELLO of
/// a *supported* version (3 current, 2 legacy) is not: it would only be
/// dropped, so it must not touch the budget.
fn hello_is_admissible(message: &[u8]) -> bool {
    if parse_hello(message).is_some() {
        return true;
    }
    message.len() >= 3
        && message[0] == KIND_HELLO
        && u16::from_le_bytes([message[1], message[2]]) != PROTOCOL_VERSION
        && u16::from_le_bytes([message[1], message[2]]) != LEGACY_PROTOCOL_VERSION
}

/// Compares two byte strings without an early exit, so the running time does
/// not depend on where they differ.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= *a ^ *b;
    }
    difference == 0
}

/// Time bucket of `now`; degenerate clocks map to bucket zero.
fn cookie_bucket(now: f64) -> u64 {
    if !now.is_finite() || now <= 0.0 {
        return 0;
    }
    (now / HELLO_COOKIE_PERIOD) as u64
}

/// HKDF-SHA256 expansion; `false` only when the output length is invalid.
fn hkdf_expand(ikm: &[u8], salt: &[u8], info: &[u8], out: &mut [u8]) -> bool {
    hkdf::Hkdf::<sha2::Sha256>::new(Some(salt), ikm)
        .expand(info, out)
        .is_ok()
}

/// Per-bucket cookie secret: the long-lived server secret rotated by the
/// bucket number, so a cookie from an old bucket cannot be recomputed from
/// the current bucket's secret.
fn bucket_secret(base: &[u8; 32], bucket: u64) -> Option<[u8; 32]> {
    let mut secret = [0u8; 32];
    hkdf_expand(
        base,
        &bucket.to_le_bytes(),
        HELLO_COOKIE_SECRET_LABEL,
        &mut secret,
    )
    .then_some(secret)
}

/// The truncated PRF a client echoes: HKDF-SHA256 keyed by the bucket secret
/// over the client nonce, its ephemeral key and the bucket number.
fn hello_cookie(
    secret: &[u8; 32],
    nonce: &[u8; HANDSHAKE_NONCE_LEN],
    public: &[u8],
    bucket: u64,
) -> Option<[u8; HELLO_COOKIE_LEN]> {
    let mut input = Vec::with_capacity(HELLO_COOKIE_LABEL.len() + 32 + 4 + public.len() + 8);
    input.extend_from_slice(HELLO_COOKIE_LABEL);
    input.extend_from_slice(nonce);
    // Bind the key length too, so the concatenation stays unambiguous even
    // for a variable-length key exchange.
    input.extend_from_slice(&(public.len() as u32).to_le_bytes());
    input.extend_from_slice(public);
    input.extend_from_slice(&bucket.to_le_bytes());
    let mut cookie = [0u8; HELLO_COOKIE_LEN];
    hkdf_expand(secret, &[], &input, &mut cookie).then_some(cookie)
}

/// Verifies `cookie` against the current and previous time bucket.
///
/// The comparison is constant time and the secret is never all zero (that is
/// the "not drawn yet" sentinel), so an uninitialised server cannot verify.
fn verify_hello_cookie(
    secret: &[u8; 32],
    nonce: &[u8; HANDSHAKE_NONCE_LEN],
    public: &[u8],
    cookie: &[u8; HELLO_COOKIE_LEN],
    now: f64,
) -> bool {
    if *secret == [0; 32] {
        return false;
    }
    let current = cookie_bucket(now);
    // The previous bucket is still accepted, so a cookie issued just before a
    // rotation does not expire on the boundary; two buckets later it is gone.
    for bucket in [current, current.saturating_sub(1)] {
        let Some(expected) = bucket_secret(secret, bucket)
            .and_then(|derived| hello_cookie(&derived, nonce, public, bucket))
        else {
            continue;
        };
        if constant_time_eq(&expected, cookie) {
            return true;
        }
    }
    false
}

/// Draws a fresh cookie secret from the key exchange's randomness.
///
/// The all-zero nonce is that source's failure sentinel, so it is refused:
/// an all-zero cookie secret would make every cookie forgeable.
fn fresh_cookie_secret<K: KeyExchange>(exchange: &mut K) -> Option<[u8; 32]> {
    let secret = exchange.handshake_nonce();
    (secret != [0; HANDSHAKE_NONCE_LEN]).then_some(secret)
}

fn nonce_for(role: SessionRole, epoch: u16, sequence: u32) -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    nonce[0] = role.tag();
    nonce[1..5].copy_from_slice(&sequence.to_le_bytes());
    nonce[5..7].copy_from_slice(&epoch.to_le_bytes());
    nonce
}

fn aad_for(session_id: u32, epoch: u16, sequence: u32) -> [u8; 10] {
    let mut aad = [0u8; 10];
    aad[..4].copy_from_slice(&session_id.to_le_bytes());
    aad[4..6].copy_from_slice(&epoch.to_le_bytes());
    aad[6..].copy_from_slice(&sequence.to_le_bytes());
    aad
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::test_identity::TestIdentity;
    use crate::transport::{LinkConfig, Loopback, ReliableChannelConfig};

    /// A 32-byte low-order X25519 point (order 8): DH with it is non-contributory.
    const LOW_ORDER_POINT: [u8; 32] = [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ];

    // -- Intentionally insecure primitives, for state-machine tests only ----

    #[derive(Clone, Copy)]
    struct TestAead;

    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x100_0000_01b3;

    fn fnv(bytes: &[u8]) -> u64 {
        let mut hash = FNV_OFFSET;
        for byte in bytes {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }

    fn stream_state(key: &[u8], nonce: &[u8; NONCE_LEN]) -> u64 {
        let mut hash = FNV_OFFSET;
        for byte in key.iter().chain(nonce.iter()) {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        if hash == 0 {
            1
        } else {
            hash
        }
    }

    fn keystream_byte(state: &mut u64) -> u8 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        (*state & 0xFF) as u8
    }

    fn tag(key: &[u8], nonce: &[u8; NONCE_LEN], aad: &[u8], data: &[u8]) -> [u8; 8] {
        let mut hash = FNV_OFFSET;
        for byte in key
            .iter()
            .chain(nonce.iter())
            .chain(aad.iter())
            .chain(data.iter())
        {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash.to_le_bytes()
    }

    impl Aead for TestAead {
        fn derive_key(&self, shared_secret: &[u8], salt: &[u8], info: &[u8]) -> Option<Vec<u8>> {
            // Mirror the production contract: no key from an empty IKM.
            if shared_secret.is_empty() {
                return None;
            }
            let mut material = Vec::new();
            material.extend_from_slice(shared_secret);
            material.extend_from_slice(salt);
            material.extend_from_slice(info);
            let mut key = Vec::with_capacity(16);
            key.extend_from_slice(&fnv(&material).to_le_bytes());
            key.extend_from_slice(&fnv(&key).to_le_bytes());
            Some(key)
        }

        fn seal(
            &self,
            key: &[u8],
            nonce: &[u8; NONCE_LEN],
            aad: &[u8],
            plaintext: &[u8],
        ) -> Vec<u8> {
            let mut state = stream_state(key, nonce);
            let mut out: Vec<u8> = plaintext
                .iter()
                .map(|byte| byte ^ keystream_byte(&mut state))
                .collect();
            out.extend_from_slice(&tag(key, nonce, aad, plaintext));
            out
        }

        fn open(
            &self,
            key: &[u8],
            nonce: &[u8; NONCE_LEN],
            aad: &[u8],
            ciphertext: &[u8],
        ) -> Option<Vec<u8>> {
            if ciphertext.len() < 8 {
                return None;
            }
            let (body, expected) = ciphertext.split_at(ciphertext.len() - 8);
            let mut state = stream_state(key, nonce);
            let plaintext: Vec<u8> = body
                .iter()
                .map(|byte| byte ^ keystream_byte(&mut state))
                .collect();
            (tag(key, nonce, aad, &plaintext).as_slice() == expected).then_some(plaintext)
        }
    }

    #[derive(Clone)]
    struct TestKeyExchange {
        private: Vec<u8>,
    }

    impl TestKeyExchange {
        fn new(seed: u8) -> Self {
            Self {
                private: vec![seed; 32],
            }
        }
    }

    impl KeyExchange for TestKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            // Public == private: deliberately not a real key exchange.
            self.private.clone()
        }

        fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>> {
            if peer_public.is_empty() {
                return None;
            }
            Some(
                self.private
                    .iter()
                    .zip(peer_public.iter().cycle())
                    .map(|(a, b)| a ^ b)
                    .collect(),
            )
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            // Deterministic per endpoint, independent of the public key:
            // distinct seeds give distinct nonces, the same seed reproduces
            // the same handshake (needed by the duplicate-id regression).
            let mut nonce = [0u8; HANDSHAKE_NONCE_LEN];
            nonce[0] = self.private[0];
            nonce[HANDSHAKE_NONCE_LEN - 1] = self.private[0].wrapping_mul(31).wrapping_add(7);
            nonce
        }
    }

    fn identity(seed: u8) -> Arc<dyn Identity> {
        Arc::new(TestIdentity::new(seed))
    }

    /// Key exchange whose generation always fails, like OS randomness failure.
    #[derive(Clone, Copy)]
    struct EmptyKeyExchange;

    impl KeyExchange for EmptyKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            Vec::new()
        }

        fn shared_secret(&self, _peer_public: &[u8]) -> Option<Vec<u8>> {
            None
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            [0x5A; HANDSHAKE_NONCE_LEN]
        }
    }

    /// Key exchange that admits variable-length peer keys (`None` policy).
    #[derive(Clone, Copy)]
    struct VariableKeyExchange;

    impl KeyExchange for VariableKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            vec![0xAB; 32]
        }

        fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>> {
            (!peer_public.is_empty()).then(|| vec![0xCD; 32])
        }

        fn public_key_len(&self) -> Option<usize> {
            None
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            [0x5A; HANDSHAKE_NONCE_LEN]
        }
    }

    /// AEAD that derives a key but always refuses to seal.
    #[derive(Clone, Copy)]
    struct SilentSealAead;

    impl Aead for SilentSealAead {
        fn derive_key(&self, shared_secret: &[u8], _salt: &[u8], _info: &[u8]) -> Option<Vec<u8>> {
            (!shared_secret.is_empty()).then(|| vec![0x11; 16])
        }

        fn seal(
            &self,
            _key: &[u8],
            _nonce: &[u8; NONCE_LEN],
            _aad: &[u8],
            _plaintext: &[u8],
        ) -> Vec<u8> {
            Vec::new()
        }

        fn open(
            &self,
            _key: &[u8],
            _nonce: &[u8; NONCE_LEN],
            _aad: &[u8],
            _ciphertext: &[u8],
        ) -> Option<Vec<u8>> {
            None
        }
    }

    /// Key exchange that records how often its secret was released.
    #[derive(Clone)]
    struct TrackingKeyExchange {
        forgotten: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl KeyExchange for TrackingKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            vec![1; 32]
        }

        fn shared_secret(&self, _peer_public: &[u8]) -> Option<Vec<u8>> {
            Some(vec![2; 32])
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            [3; HANDSHAKE_NONCE_LEN]
        }

        fn forget_secret(&mut self) {
            self.forgotten
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Key exchange that counts how many sessions generated a key pair, so a
    /// test can prove a rate-limited HELLO never reaches the crypto work.
    #[derive(Clone)]
    struct CountingKeyExchange {
        generated: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl KeyExchange for CountingKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            self.generated
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            vec![9; 32]
        }

        fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>> {
            (!peer_public.is_empty()).then(|| vec![8; 32])
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            [7; HANDSHAKE_NONCE_LEN]
        }
    }

    fn client_session(seed: u8) -> Session<TestAead, TestKeyExchange> {
        Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(seed),
            TrustPolicy::Ephemeral,
            identity(seed.wrapping_add(100)),
        )
    }

    /// Server session for handshake-mechanics tests.
    ///
    /// The shipped default enforces the HELLO cookie challenge; the mechanics
    /// tests below drive raw HELLO/WELCOME bytes, so they configure the
    /// pre-cookie mode explicitly. Cookie tests opt back in with
    /// [`Session::with_hello_cookie`], and the enforced default itself is
    /// covered by the `hello_cookie_*` and `session_table_cookie_*` tests.
    fn server_session(seed: u8) -> Session<TestAead, TestKeyExchange> {
        Session::server_with_identity(
            config(),
            TestAead,
            TestKeyExchange::new(seed),
            identity(seed),
        )
        .without_hello_cookie()
    }

    fn config() -> SessionConfig {
        SessionConfig {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }

    /// One simulated step: deliver, process, queue replies, run heartbeats.
    #[allow(clippy::too_many_arguments)]
    fn pump(
        loopback: &mut Loopback,
        client: &mut Session<TestAead, TestKeyExchange>,
        server: &mut Session<TestAead, TestKeyExchange>,
        now: f64,
        client_payloads: &mut Vec<Vec<u8>>,
        server_payloads: &mut Vec<Vec<u8>>,
    ) {
        loopback.step(1.0 / 120.0);
        for message in loopback.server.take_delivered() {
            for output in server.receive(&message, now) {
                match output {
                    SessionOutput::Send(m) => loopback.server.queue(m).unwrap(),
                    SessionOutput::Payload(p) => server_payloads.push(p),
                    _ => {}
                }
            }
        }
        for message in loopback.client.take_delivered() {
            for output in client.receive(&message, now) {
                match output {
                    SessionOutput::Send(m) => loopback.client.queue(m).unwrap(),
                    SessionOutput::Payload(p) => client_payloads.push(p),
                    _ => {}
                }
            }
        }
        for output in client.tick(now) {
            if let SessionOutput::Send(m) = output {
                loopback.client.queue(m).unwrap();
            }
        }
        for output in server.tick(now) {
            if let SessionOutput::Send(m) = output {
                loopback.server.queue(m).unwrap();
            }
        }
    }

    fn establish() -> (
        Loopback,
        Session<TestAead, TestKeyExchange>,
        Session<TestAead, TestKeyExchange>,
        f64,
    ) {
        establish_pair(1, 2)
    }

    /// Handshakes a fresh pair with the given key-exchange seeds.
    ///
    /// Distinct seeds stand in for the fresh ephemeral keys a real handshake
    /// draws, so two calls produce two different session keys — which is what
    /// makes "the old session's frames do not open in the new one" observable
    /// with deterministic test crypto.
    fn establish_pair(
        client_seed: u8,
        server_seed: u8,
    ) -> (
        Loopback,
        Session<TestAead, TestKeyExchange>,
        Session<TestAead, TestKeyExchange>,
        f64,
    ) {
        let mut loopback = Loopback::new(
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
        let mut client = client_session(client_seed);
        let mut server = server_session(server_seed);
        let mut now = 0.0;
        for message in client.start(now) {
            loopback.client.queue(message).unwrap();
        }
        for _ in 0..3000 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut Vec::new(),
                &mut Vec::new(),
            );
            if client.is_established() && server.is_established() {
                return (loopback, client, server, now);
            }
        }
        panic!("handshake did not complete");
    }

    #[test]
    fn replay_window_accepts_in_order_and_out_of_order_once() {
        let mut window = ReplayWindow::new();
        assert!(window.would_accept(0));
        window.mark(0);
        assert!(!window.would_accept(0));
        assert!(window.would_accept(1));
        window.mark(1);
        assert!(!window.would_accept(0));
        // Out of order within the window.
        assert!(window.would_accept(5));
        window.mark(5);
        assert!(!window.would_accept(5));
        assert!(window.would_accept(2));
        window.mark(2);
        assert!(!window.would_accept(2));
        // Too old.
        let mut window = ReplayWindow::new();
        window.mark(1000);
        assert!(!window.would_accept(1000 - 64));
        assert!(window.would_accept(1000 - 63));
        // Far ahead resets the bitmap.
        window.mark(5000);
        assert_eq!(window.highest(), Some(5000));
        assert!(!window.would_accept(1000));
    }

    #[test]
    fn handshake_completes_over_a_lossy_link() {
        let (_loopback, client, server, _now) = establish();
        assert!(client.is_established());
        assert!(server.is_established());
        assert_eq!(client.session_id(), server.session_id());
        assert!(client.session_id().is_some());
    }

    /// Regression: invalid or low-order peer keys must never derive a key or
    /// advance the handshake, in either direction.
    #[test]
    fn forged_handshake_keys_never_advance_the_handshake() {
        use crate::auth::SESSION_KEY_LABEL;
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange, PUBLIC_KEY_LEN};

        fn hello_with_key(public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_HELLO);
            w.write_u16(PROTOCOL_VERSION);
            w.write_u8(AUTH_SUITE_ED25519_PINNED);
            w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
            w.write_raw(&[0x11; HANDSHAKE_NONCE_LEN]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.into_inner()
        }

        fn welcome_with_key(session_id: u32, public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_WELCOME);
            w.write_u16(PROTOCOL_VERSION);
            w.write_u8(AUTH_SUITE_ED25519_PINNED);
            w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
            w.write_u32(session_id);
            w.write_raw(&[0x22; HANDSHAKE_NONCE_LEN]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.write_raw(&[0x33; 32]);
            w.write_raw(&[0x44; 64]);
            w.into_inner()
        }

        let aead = ChaCha20Poly1305Aead::new();
        // The key an attacker would get by running HKDF over the empty IKM.
        assert_eq!(aead.derive_key(&[], b"salt", SESSION_KEY_LABEL), None);

        let mut one = [0u8; PUBLIC_KEY_LEN];
        one[0] = 1;
        let keys: [&[u8]; 6] = [
            &[],
            &[0xAA; PUBLIC_KEY_LEN - 1],
            &[0xAA; PUBLIC_KEY_LEN + 1],
            &[0u8; PUBLIC_KEY_LEN],
            &LOW_ORDER_POINT,
            &one,
        ];

        for key in keys {
            // Server: a forged HELLO must not produce a WELCOME or a key.
            let mut server = Session::server_with_identity(
                config(),
                ChaCha20Poly1305Aead::new(),
                X25519KeyExchange::new(),
                identity(2),
            )
            // Pre-cookie mode: this pins the silence/error sequence for keys
            // that fail before any cookie round trip.
            .without_hello_cookie();
            let outputs = server.receive(&hello_with_key(key), 1.0);
            assert!(
                !outputs
                    .iter()
                    .any(|output| matches!(output, SessionOutput::Send(_))),
                "forged HELLO with a {}-byte key produced {outputs:?}",
                key.len()
            );
            assert_eq!(server.state, State::Idle);
            assert!(server.key.is_empty());
            assert_eq!(
                server.session_id(),
                None,
                "a forged HELLO must not reserve a session id"
            );
            assert!(!server.is_established());

            // Client: a forged WELCOME must not produce a CONFIRM or a key.
            let mut client = Session::client_with_trust(
                config(),
                ChaCha20Poly1305Aead::new(),
                X25519KeyExchange::new(),
                TrustPolicy::Ephemeral,
                identity(3),
            );
            assert_eq!(client.start(1.0).len(), 1);
            let outputs = client.receive(&welcome_with_key(7, key), 1.1);
            assert!(
                !outputs
                    .iter()
                    .any(|output| matches!(output, SessionOutput::Send(_))),
                "forged WELCOME with a {}-byte key produced {outputs:?}",
                key.len()
            );
            assert!(client.key.is_empty());
            assert_eq!(client.session_id(), None);
            assert!(!client.is_established());
            assert!(client.seal(b"data", 1.2).is_none());
        }
    }

    #[test]
    fn data_roundtrips_and_replays_are_rejected() {
        let (_loopback, mut client, mut server, now) = establish();
        let sealed = client.seal(b"hello ped", now).unwrap();
        let first = server.receive(&sealed, now);
        assert!(first.contains(&SessionOutput::Payload(b"hello ped".to_vec())));
        // The exact same frame is a replay.
        let second = server.receive(&sealed, now);
        assert!(second.is_empty(), "replay must be rejected: {second:?}");
    }

    #[test]
    fn tampered_or_cross_session_frames_are_rejected() {
        let (_loopback, mut client, mut server, now) = establish();
        let sealed = client.seal(b"payload", now).unwrap();

        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(server.receive(&tampered, now).is_empty());

        let mut wrong_session = sealed.clone();
        wrong_session[1] ^= 0xFF;
        assert!(server.receive(&wrong_session, now).is_empty());

        // The untouched frame still works (rejected frames do not consume it).
        let accepted = server.receive(&sealed, now);
        assert!(accepted.contains(&SessionOutput::Payload(b"payload".to_vec())));
    }

    #[test]
    fn heartbeat_keeps_the_session_alive_and_idle_times_out() {
        let (_loopback, mut client, mut server, now) = establish();
        // Advance past the ping interval but not the timeout.
        let tick_time = now + 0.6;
        let outputs = client.tick(tick_time);
        let ping = outputs
            .iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("heartbeat should produce a ping");
        let replies = server.receive(&ping, tick_time);
        let pong = replies
            .iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("peer should answer the ping with a pong");
        client.receive(&pong, tick_time);

        // Silence past the timeout kills the session.
        let dead = now + config().timeout + 1.0;
        assert!(server.tick(dead).contains(&SessionOutput::TimedOut));
        assert!(server.is_closed());
    }

    /// A rejected HELLO leaves the endpoint `Idle` and retryable, so a later
    /// accepted handshake must not keep reporting the earlier rejection:
    /// [`Session::failure`] promises the state of *this* handshake, and a caller
    /// that reads it after `Established` would otherwise destroy a healthy
    /// session.
    #[test]
    fn a_session_that_establishes_after_a_rejected_hello_reports_no_failure() {
        let now = 0.0;
        let mut server =
            Session::server_with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let mut client = client_session(1);
        let hello = client.start(now).pop().unwrap();

        // A HELLO with a zero nonce is rejected without closing the endpoint.
        let mut forged = hello.clone();
        forged[5..5 + HANDSHAKE_NONCE_LEN].fill(0);
        assert!(server
            .receive(&forged, now)
            .contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert_eq!(server.failure(), Some(HandshakeError::TranscriptMismatch));
        assert_eq!(server.state, State::Idle, "the endpoint stays retryable");

        // The same endpoint then completes a real handshake.
        let welcome = sent(server.receive(&hello, now)).expect("welcome");
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        assert!(server
            .receive(&confirm, now)
            .contains(&SessionOutput::Established));
        assert!(server.is_established());
        assert_eq!(
            server.failure(),
            None,
            "an established session must not report a superseded rejection"
        );
    }

    #[test]
    fn close_is_announced_and_stops_the_session() {
        let (_loopback, mut client, mut server, now) = establish();
        let close = client.close(now).unwrap();
        assert!(client.is_closed());
        let outputs = server.receive(&close, now);
        assert!(outputs.contains(&SessionOutput::Closed));
        assert!(server.is_closed());
        assert!(client.seal(b"after close", now).is_none());
    }

    #[test]
    fn sequence_exhaustion_stops_sealing_until_a_rehandshake() {
        let (_loopback, mut client, _server, now) = establish();

        client.send_sequence = u32::MAX;
        assert!(client.seal(b"at the limit", now).is_none());
        assert_eq!(client.send_sequence, u32::MAX, "counter must not wrap");

        // The bound is the sequence space itself: nothing is reserved above it
        // for an announcement, so the counter stops exactly at the limit.
        client.send_sequence = u32::MAX - 1;
        assert!(client.seal(b"last data", now).is_some());
        assert_eq!(client.send_sequence, u32::MAX);

        // Only a new handshake installs a fresh key and a fresh counter; that
        // is what the caller does instead of rotating in-band. The handshake
        // itself costs one sequence (its CONFIRM frame), so the counter is
        // near zero rather than at the limit.
        let (_link, mut fresh, _server, fresh_now) = establish_pair(3, 4);
        assert!(
            fresh.send_sequence <= 2,
            "a new session starts a fresh counter, not at {}",
            fresh.send_sequence
        );
        assert!(fresh.seal(b"after the rehandshake", fresh_now).is_some());
    }

    fn first_send(outputs: Vec<(u32, SessionOutput)>) -> Option<(u32, Vec<u8>)> {
        outputs.into_iter().find_map(|(id, output)| match output {
            SessionOutput::Send(message) => Some((id, message)),
            _ => None,
        })
    }

    #[test]
    fn session_table_routes_multiple_clients() {
        // Handshake-mechanics test: drive the pre-cookie mode.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let mut clients: Vec<Session<TestAead, TestKeyExchange>> =
            (0..2).map(|i| client_session(10 + i)).collect();
        let now = 0.0;
        let mut ids = Vec::new();
        for client in clients.iter_mut() {
            let hello = client.start(now).pop().unwrap();
            let (_, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
            let confirm = client
                .receive(&welcome, now)
                .into_iter()
                .find_map(|output| match output {
                    SessionOutput::Send(m) => Some(m),
                    _ => None,
                })
                .expect("confirm");
            let outputs = table.handle(&confirm, now);
            let (id, ack) = first_send(outputs.clone()).expect("ack");
            assert!(outputs
                .iter()
                .any(|(_, output)| *output == SessionOutput::Established));
            client.receive(&ack, now);
            assert!(client.is_established());
            ids.push(id);
        }
        assert_eq!(table.len(), 2);
        assert_ne!(ids[0], ids[1]);

        // Sealed data is routed by the session id in the header.
        let sealed = clients[1].seal(b"from second client", now).unwrap();
        let outputs = table.handle(&sealed, now);
        assert!(outputs.iter().any(|(id, output)| *id == ids[1]
            && *output == SessionOutput::Payload(b"from second client".to_vec())));

        // Closing one session removes it from the table.
        let close = table.close(ids[0], now).unwrap();
        assert_eq!(table.len(), 1);
        assert!(clients[0]
            .receive(&close, now)
            .contains(&SessionOutput::Closed));

        // The idle session times out and is evicted.
        let outputs = table.tick(now + 100.0);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::TimedOut));
        assert!(table.is_empty());
    }

    #[test]
    fn session_table_never_exceeds_its_capacity() {
        let mut table = SessionTable::with_capacity_and_identity(
            config(),
            TestAead,
            TestKeyExchange::new(7),
            4,
            identity(2),
        )
        .without_hello_cookie();
        assert_eq!(table.max_sessions(), 4);
        let now = 0.0;
        for seed in 0..32u8 {
            let mut client = client_session(seed);
            let hello = client.start(now).pop().unwrap();
            table.handle(&hello, now);
            assert!(table.len() <= 4, "table grew past its cap");
        }
        assert_eq!(table.len(), 4);
    }

    #[test]
    fn duplicate_session_id_does_not_replace_the_established_session() {
        // Handshake-mechanics test: drive the pre-cookie mode.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let now = 0.0;
        let mut first = client_session(10);
        let hello = first.start(now).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
        let confirm = first
            .receive(&welcome, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        table.handle(&confirm, now);
        assert!(table.is_established(id));

        // Same key material derives the same session id.
        let mut second = client_session(10);
        let hello = second.start(now).pop().unwrap();
        assert!(
            table.handle(&hello, now).is_empty(),
            "colliding HELLO must be dropped"
        );
        assert_eq!(table.len(), 1);
        assert!(table.is_established(id), "established session must survive");
    }

    /// Admission refuses a collision with a half-open incumbent too: the id
    /// mapping is never replaced, so the original handshake still completes
    /// and only it ever owns the id.
    #[test]
    fn admission_refuses_a_collision_with_a_half_open_incumbent() {
        // Handshake-mechanics test: drive the pre-cookie mode.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let now = 0.0;
        let mut first = client_session(10);
        let hello = first.start(now).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
        assert!(
            !table.is_established(id),
            "the incumbent is still half-open"
        );

        // Same key material and nonce derive the same id while the incumbent
        // has not established yet: the collision must still be refused.
        let mut second = client_session(10);
        let hello = second.start(now).pop().unwrap();
        assert!(
            table.handle(&hello, now).is_empty(),
            "a colliding HELLO must be dropped"
        );
        assert_eq!(table.session_ids(), vec![id]);
        assert_eq!(table.len(), 1);

        // The original client's CONFIRM completes the handshake under the id
        // it already owns; the refused session never got a WELCOME.
        let confirm = sent(first.receive(&welcome, now)).expect("confirm");
        let outputs = table.handle(&confirm, now);
        assert!(outputs
            .iter()
            .any(|(tag, output)| *tag == id && *output == SessionOutput::Established));
        assert!(table.is_established(id));
    }

    #[test]
    fn session_handshake_over_real_udp_sockets() {
        use crate::transport::{ReliableChannelConfig, UdpEndpoint, UdpLink};

        let client_socket = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let server_socket = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let client_address = client_socket.local_addr().unwrap();
        let server_address = server_socket.local_addr().unwrap();
        let mut client_link = UdpLink::from_endpoint(
            client_socket,
            server_address,
            ReliableChannelConfig::default(),
        );
        let mut server_link = UdpLink::from_endpoint(
            server_socket,
            client_address,
            ReliableChannelConfig::default(),
        );

        let mut client = client_session(1);
        let mut server = server_session(2);
        let mut now = 0.0;
        for message in client.start(now) {
            client_link.queue(message).unwrap();
        }

        let mut server_payloads = Vec::new();
        let (mut client_up, mut server_up) = (false, false);
        for _ in 0..4000 {
            now += 1.0 / 120.0;
            client_link.poll(now).unwrap();
            server_link.poll(now).unwrap();
            server_link.receive(now).unwrap();
            client_link.receive(now).unwrap();
            for message in server_link.take_delivered() {
                for output in server.receive(&message, now) {
                    match output {
                        SessionOutput::Send(m) => server_link.queue(m).unwrap(),
                        SessionOutput::Established => server_up = true,
                        SessionOutput::Payload(p) => server_payloads.push(p),
                        _ => {}
                    }
                }
            }
            for message in client_link.take_delivered() {
                for output in client.receive(&message, now) {
                    match output {
                        SessionOutput::Send(m) => client_link.queue(m).unwrap(),
                        SessionOutput::Established => client_up = true,
                        _ => {}
                    }
                }
            }
            if client_up && server_up {
                break;
            }
        }
        assert!(
            client_up && server_up,
            "session handshake did not complete over UDP"
        );

        let sealed = client.seal(b"over real udp", now).unwrap();
        client_link.queue(sealed).unwrap();
        for _ in 0..2000 {
            now += 1.0 / 120.0;
            client_link.poll(now).unwrap();
            server_link.poll(now).unwrap();
            server_link.receive(now).unwrap();
            client_link.receive(now).unwrap();
            for message in server_link.take_delivered() {
                for output in server.receive(&message, now) {
                    if let SessionOutput::Payload(p) = output {
                        server_payloads.push(p);
                    }
                }
            }
            if !server_payloads.is_empty() {
                break;
            }
        }
        assert_eq!(server_payloads, vec![b"over real udp".to_vec()]);
    }

    #[test]
    fn a_retired_rekey_frame_ends_the_session_with_a_named_fault() {
        let (_loopback, mut client, mut server, now) = establish();
        // The frame a peer that still speaks the removed protocol sends: sealed
        // by the real encoder under this session's own key and epoch, carrying
        // tag 7. Nothing here is synthesized — this is the byte string on the
        // wire, and it is the only way the tag is readable at all.
        let retired = client.seal_frame(TAG_RETIRED_REKEY, &[]).unwrap();

        let outputs = server.receive(&retired, now);
        assert_eq!(
            outputs,
            vec![SessionOutput::Fault(SessionFault::RemovedMessage {
                tag: 7
            })],
            "a removed in-band rotation must be reported, not ignored"
        );
        assert!(server.is_closed(), "the session cannot outlive the refusal");
        assert!(
            server.key.is_empty(),
            "a refused frame must not leave the session key behind"
        );
        assert_eq!(server.epoch(), 0, "no rotation may be inferred from it");

        // An unrecognised tag is a different thing: this version ignores tags
        // it never knew, and only tag 7 is named. Without this leg the fault
        // above could be a generic "any unknown tag kills the session".
        let (_loopback, mut client, mut server, now) = establish();
        let unknown = client.seal_frame(200, &[]).unwrap();
        let outputs = server.receive(&unknown, now);
        assert!(
            outputs.is_empty(),
            "an unknown tag must stay ignored: {outputs:?}"
        );
        assert!(
            !server.is_closed(),
            "an unknown tag must not end the session"
        );
    }

    #[test]
    fn the_retired_rekey_tag_is_reserved_and_no_live_message_takes_it() {
        // Wave-18's lesson: a tag number that comes back as a different message
        // makes an old peer's frame look like the new one. The value is
        // reserved, and the retirement arm refuses it before it can mean
        // anything else (see the fault pin above).
        assert_eq!(TAG_RETIRED_REKEY, 7, "the retired tag keeps its value");
        let live = [
            ("CONFIRM", TAG_CONFIRM),
            ("CONFIRM_ACK", TAG_CONFIRM_ACK),
            ("DATA", TAG_DATA),
            ("PING", TAG_PING),
            ("PONG", TAG_PONG),
            ("CLOSE", TAG_CLOSE),
        ];
        for (name, tag) in live {
            assert_ne!(
                tag, TAG_RETIRED_REKEY,
                "{name} took the retired REKEY tag {TAG_RETIRED_REKEY}"
            );
        }
        // And the reservation is enforced in behaviour, not only in this list:
        // a frame carrying the retired value is refused even though the value
        // is a plain byte on the wire.
        let (_loopback, mut client, mut server, now) = establish();
        let reserved = client.seal_frame(7, &[]).unwrap();
        assert!(
            server
                .receive(&reserved, now)
                .contains(&SessionOutput::Fault(SessionFault::RemovedMessage {
                    tag: 7
                })),
            "the reserved value must be refused, not accepted as a new message"
        );
    }

    #[test]
    fn rotation_is_a_rehandshake_and_the_new_session_carries_traffic() {
        // The first session, established and carrying traffic.
        let (_loopback, mut client, mut server, now) = establish();
        let before = client.seal(b"before the rotation", now).unwrap();
        assert!(server
            .receive(&before, now)
            .contains(&SessionOutput::Payload(b"before the rotation".to_vec())));
        let old_id = client.session_id();

        // Rotation: the caller builds new sessions and handshakes again. Both
        // ends are replaced, and — this is the property the in-band rotation
        // never had — not one byte of the old channel participates, so there is
        // no rotation message whose loss could wedge either end.
        let (_new_link, mut new_client, mut new_server, new_now) = establish_pair(3, 4);
        assert!(new_client.is_established() && new_server.is_established());
        assert_ne!(
            new_client.session_id(),
            old_id,
            "a fresh handshake must derive a fresh session"
        );
        assert_eq!(new_client.epoch(), 0, "a new session starts at epoch 0");

        // The old key does not carry into the new session.
        assert!(
            new_server.receive(&before, new_now).is_empty(),
            "a frame sealed before the rotation must not be usable after it"
        );

        // Traffic flows in the new session, both ways.
        let after = new_client.seal(b"after the rotation", new_now).unwrap();
        assert!(new_server
            .receive(&after, new_now)
            .contains(&SessionOutput::Payload(b"after the rotation".to_vec())));
        let back = new_server.seal(b"acknowledged", new_now).unwrap();
        assert!(new_client
            .receive(&back, new_now)
            .contains(&SessionOutput::Payload(b"acknowledged".to_vec())));

        // And the old pair was never waiting on anything: it still seals, so
        // nothing was left half-rotated when the caller moved on.
        assert!(client.seal(b"the old pair is untouched", now).is_some());
    }

    /// Runs the handshake up to (but not including) the final CONFIRM: both
    /// sides hold the session key but are not established yet. The pending
    /// CONFIRM frame is returned so a test can finish the handshake.
    fn partial_handshake() -> (
        Session<TestAead, TestKeyExchange>,
        Session<TestAead, TestKeyExchange>,
        Vec<u8>,
    ) {
        let mut client = client_session(1);
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = server
            .receive(&hello, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("welcome");
        let confirm = client
            .receive(&welcome, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        assert_eq!(client.state, State::Handshaking);
        assert_eq!(server.state, State::WelcomeSent);
        assert!(!client.key.is_empty() && !server.key.is_empty());
        (client, server, confirm)
    }

    #[test]
    fn data_ping_and_close_are_ignored_before_establishment() {
        let (mut client, mut server, confirm) = partial_handshake();
        let now = 1.0;
        let cases: [(u8, &[u8]); 3] = [(TAG_DATA, b"early"), (TAG_PING, &[]), (TAG_CLOSE, &[])];

        let mut early_data = Vec::new();
        for (tag, body) in cases {
            let frame = client.seal_frame(tag, body).unwrap();
            if tag == TAG_DATA {
                early_data = frame.clone();
            }
            let outputs = server.receive(&frame, now);
            assert!(
                outputs.is_empty(),
                "server reacted to pre-establishment tag {tag}: {outputs:?}"
            );
        }
        assert!(!server.is_established());
        assert!(!server.is_closed());

        for (tag, body) in cases {
            let frame = server.seal_frame(tag, body).unwrap();
            let outputs = client.receive(&frame, now);
            assert!(
                outputs.is_empty(),
                "client reacted to pre-establishment tag {tag}: {outputs:?}"
            );
        }
        assert!(!client.is_established());
        assert!(!client.is_closed());

        // The gated frames consumed their sequences but not establishment:
        // the held CONFIRM still completes the handshake afterwards.
        let ack = server
            .receive(&confirm, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm ack");
        assert!(server.is_established());
        client.receive(&ack, now);
        assert!(client.is_established());

        // Established traffic flows...
        let frame = client.seal(b"after", now).unwrap();
        assert!(server
            .receive(&frame, now)
            .contains(&SessionOutput::Payload(b"after".to_vec())));
        // ...and the early DATA stays rejected: its sequence was consumed.
        assert!(server.receive(&early_data, now).is_empty());
    }

    #[test]
    fn hello_and_welcome_with_trailing_bytes_are_rejected() {
        let mut client = client_session(1);
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();

        let mut padded = hello.clone();
        padded.push(0xAA);
        assert!(server.receive(&padded, 0.0).is_empty());
        assert_eq!(
            server.state,
            State::Idle,
            "padded HELLO must not be accepted"
        );
        assert_eq!(server.session_id(), None);

        let welcome = server
            .receive(&hello, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("welcome");
        assert_eq!(server.state, State::WelcomeSent);

        let mut padded = welcome;
        padded.push(0xAA);
        assert!(client.receive(&padded, 0.0).is_empty());
        assert_eq!(
            client.state,
            State::HelloSent,
            "padded WELCOME must not be accepted"
        );
        assert!(client.key.is_empty());
    }

    #[test]
    fn no_high_water_reservation_remains_for_a_rotation() {
        // The old mark existed to keep room for the REKEY announcement. With no
        // announcement there is no reservation: a session seals right up to the
        // last sequence instead of stopping 1024 short of it.
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX - 2;
        assert!(client.seal(b"one", now).is_some());
        assert!(client.seal(b"two", now).is_some());
        assert_eq!(client.send_sequence, u32::MAX, "both seals were allowed");
        assert!(client.seal(b"past the limit", now).is_none());
        assert_eq!(
            client.send_sequence,
            u32::MAX,
            "a refused seal must not consume a sequence"
        );
    }

    #[test]
    fn sequence_exhaustion_closes_instead_of_stalling() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        let outputs = client.tick(now);
        assert!(outputs.contains(&SessionOutput::Closed));
        assert!(client.is_closed());
        assert!(client.seal(b"never sent", now).is_none());
    }

    #[test]
    fn close_at_sequence_exhaustion_still_closes() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        assert!(
            client.close(now).is_none(),
            "no CLOSE frame can be sealed at the limit"
        );
        assert!(client.is_closed(), "the local session must still close");
    }

    #[test]
    fn session_table_close_at_exhaustion_evicts_the_session() {
        let (_loopback, _client, server, now) = establish();
        let id = server.session_id().unwrap();
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2));
        table.sessions.insert(id, server);
        table.sessions.get_mut(&id).unwrap().send_sequence = u32::MAX;
        assert!(table.close(id, now).is_none());
        assert!(table.is_empty(), "a locally closed session must be dropped");
    }

    #[test]
    fn timeout_takes_precedence_over_sequence_exhaustion() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        let outputs = client.tick(now + config().timeout + 1.0);
        assert!(outputs.contains(&SessionOutput::TimedOut));
        assert!(client.is_closed());
    }

    #[test]
    fn forged_hello_flood_does_not_lock_out_legitimate_clients() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};

        fn hello(nonce: u8, public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_HELLO);
            w.write_u16(PROTOCOL_VERSION);
            w.write_u8(AUTH_SUITE_ED25519_PINNED);
            w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
            w.write_raw(&[nonce; HANDSHAKE_NONCE_LEN]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.into_inner()
        }

        let mut table = SessionTable::with_capacity_and_identity(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            4,
            identity(2),
        )
        // This test is about table lock-out, not the HELLO budget: keep all
        // 1000 attempts admitted so the forged-flood coverage is unchanged.
        .with_hello_rate_limit(2000, 2000.0)
        // The legitimate-client half below asserts a WELCOME, so drive the
        // pre-cookie mode (the enforced default has its own tests).
        .without_hello_cookie();
        for i in 0..1000u32 {
            let outputs = table.handle(&hello((i % 251) as u8, &LOW_ORDER_POINT), 0.0);
            assert!(outputs.is_empty(), "forged HELLO {i} produced a response");
        }
        assert!(
            table.is_empty(),
            "forged HELLOs must not occupy table slots"
        );
        assert!(table.tick(1000.0).is_empty());

        // A legitimate client still connects after the flood.
        let mut client = Session::client_with_trust(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            TrustPolicy::Ephemeral,
            identity(3),
        );
        let hello = client.start(0.0).pop().unwrap();
        let (id, welcome) =
            first_send(table.handle(&hello, 0.0)).expect("a legitimate client must still connect");
        let confirm = client
            .receive(&welcome, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        let (_, ack) = first_send(table.handle(&confirm, 0.0)).expect("ack");
        client.receive(&ack, 0.0);
        assert!(client.is_established());
        assert!(table.is_established(id));
    }

    #[test]
    fn hello_rate_limit_bounds_crypto_work_and_refills_over_time() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let generated = Arc::new(AtomicUsize::new(0));
        let mut table = SessionTable::with_capacity_and_identity(
            config(),
            TestAead,
            CountingKeyExchange {
                generated: generated.clone(),
            },
            8,
            identity(2),
        )
        .with_hello_rate_limit(2, 1.0)
        // Counting key generations requires the admitted HELLO to reach the key
        // exchange, which the enforced cookie challenge would defer.
        .without_hello_cookie();

        // Five well-formed HELLOs at one instant: only the two-token burst is
        // admitted, so only two sessions ever generate a key pair.
        for seed in 0..5u8 {
            let mut client = client_session(seed);
            let hello = client.start(0.0).pop().unwrap();
            table.handle(&hello, 0.0);
        }
        assert_eq!(
            generated.load(Ordering::Relaxed),
            2,
            "rate-limited HELLOs must not reach key generation"
        );
        assert_eq!(table.len(), 2, "only admitted HELLOs occupy slots");

        // A rate-limited HELLO stays silent by default and is reported in
        // report mode instead of being confused with a crypto failure.
        let mut late = client_session(9);
        let hello = late.start(0.0).pop().unwrap();
        assert!(table.handle(&hello, 0.0).is_empty());
        assert_eq!(
            table.handle_with_failures(&hello, 0.0),
            vec![(0, SessionOutput::Failed(HandshakeError::RateLimited))]
        );
        assert_eq!(generated.load(Ordering::Relaxed), 2);

        // One second later the bucket has refilled one token.
        assert!(first_send(table.handle(&hello, 1.0)).is_some());
        assert_eq!(generated.load(Ordering::Relaxed), 3);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn hello_rate_limit_sanitizes_degenerate_configuration() {
        let table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie()
                .with_hello_rate_limit(0, f64::NAN);
        assert_eq!(table.hello_rate_limit(), (1, DEFAULT_HELLO_RATE));

        // Time moving backwards never manufactures tokens.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_rate_limit(1, 1.0);
        assert!(table.allow_hello_from(DEFAULT_HELLO_SOURCE, 10.0));
        assert!(!table.allow_hello_from(DEFAULT_HELLO_SOURCE, 9.0));
        assert!(!table.allow_hello_from(DEFAULT_HELLO_SOURCE, 9.5));
        assert!(
            table.allow_hello_from(DEFAULT_HELLO_SOURCE, 11.0),
            "one second after the last refill"
        );
    }

    /// Fuzz-style pin for the message parser: deterministic pseudo-random
    /// bytes of every short length must never panic a server or client.
    #[test]
    fn arbitrary_messages_never_panic_a_session() {
        let mut seed = 0x0BAD_F00Du32;
        let mut server = server_session(2);
        let mut client = client_session(1);
        for len in 0..=160usize {
            for _ in 0..16 {
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    bytes.push((seed >> 24) as u8);
                }
                let _ = server.receive(&bytes, 0.0);
                let _ = client.receive(&bytes, 0.0);
            }
        }
    }

    #[test]
    fn idle_half_open_sessions_time_out() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};

        let mut server = Session::server_with_identity(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            identity(2),
        )
        // Handshake-mechanics test: drive the pre-cookie mode.
        .without_hello_cookie();
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(&[7; HANDSHAKE_NONCE_LEN]);
        w.write_varint(LOW_ORDER_POINT.len() as u32);
        w.write_raw(&LOW_ORDER_POINT);
        let outputs = server.receive(&w.into_inner(), 0.0);
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert_eq!(server.state, State::Idle);

        assert!(server.tick(1.0).is_empty(), "not timed out yet");
        assert!(server
            .tick(config().handshake_timeout + 1.0)
            .contains(&SessionOutput::TimedOut));
        assert!(server.is_closed());
    }

    #[test]
    fn close_from_a_pre_established_state_closes_locally() {
        let mut idle = client_session(1);
        assert!(idle.close(0.0).is_none());
        assert!(idle.is_closed());
        assert!(idle.close(0.0).is_none(), "closing twice is a no-op");

        let (_client, mut server, _confirm) = partial_handshake();
        assert_eq!(server.state, State::WelcomeSent);
        assert!(server.close(1.0).is_none());
        assert!(server.is_closed());
    }

    #[test]
    fn session_table_close_evicts_a_half_open_session() {
        // Handshake-mechanics test: drive the pre-cookie mode.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let mut client = client_session(10);
        let hello = client.start(0.0).pop().unwrap();
        let (id, _welcome) = first_send(table.handle(&hello, 0.0)).expect("welcome");
        assert_eq!(table.len(), 1);
        assert!(table.close(id, 0.0).is_none());
        assert!(table.is_empty());
    }

    #[test]
    fn pongs_stop_at_the_sequence_limit() {
        let (_loopback, mut client, mut server, now) = establish();
        client.send_sequence = u32::MAX;
        let ping = server.seal_frame(TAG_PING, &[]).unwrap();
        let outputs = client.receive(&ping, now);
        assert!(
            outputs.is_empty(),
            "no PONG can be sealed at the limit: {outputs:?}"
        );
        assert_eq!(
            client.send_sequence,
            u32::MAX,
            "a heartbeat must not wrap the counter"
        );
        // Ending the session is `tick`'s decision, not a side effect of a PONG.
        assert!(!client.is_closed());
    }

    #[test]
    fn failed_key_generation_fails_the_client_start() {
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            EmptyKeyExchange,
            TrustPolicy::Ephemeral,
            identity(1),
        );
        assert!(client.start(0.0).is_empty());
        assert_eq!(client.failure(), Some(HandshakeError::CryptoFailure));
        assert_eq!(client.state, State::Idle);
        assert!(client.key.is_empty());
    }

    #[test]
    fn failed_key_generation_leaves_no_half_open_session() {
        let mut server =
            Session::server_with_identity(config(), TestAead, EmptyKeyExchange, identity(2))
                .without_hello_cookie();
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(&[7; HANDSHAKE_NONCE_LEN]);
        w.write_varint(32);
        w.write_raw(&[9; 32]);
        let outputs = server.receive(&w.into_inner(), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::CryptoFailure)));
        assert_eq!(server.state, State::Idle);
        assert_eq!(server.session_id(), None);
    }

    #[test]
    fn failed_seal_fails_the_frame_and_never_reuses_the_sequence() {
        let mut session = Session::client_with_trust(
            config(),
            SilentSealAead,
            TestKeyExchange::new(1),
            TrustPolicy::Ephemeral,
            identity(1),
        );
        session.key = vec![0x42; 16];
        assert!(session.seal_frame(TAG_DATA, b"payload").is_none());
        assert_eq!(
            session.send_sequence, 1,
            "the refused sequence is consumed, never reused"
        );
    }

    #[test]
    fn terminal_paths_release_session_keys() {
        let (_loopback, mut client, mut server, now) = establish();
        assert!(!server.key.is_empty());
        server.close(now);
        assert!(server.key.is_empty(), "close must wipe the session key");

        assert!(!client.key.is_empty());
        client.tick(now + config().timeout + 1.0);
        assert!(client.is_closed());
        assert!(client.key.is_empty(), "timeout must wipe the session key");
    }

    #[test]
    fn retains_secret_tracks_key_material_across_terminal_paths() {
        let (_loopback, mut client, mut server, now) = establish();
        assert!(
            client.retains_secret(),
            "an established session holds a key"
        );
        assert!(server.retains_secret());

        client.close(now);
        assert!(!client.retains_secret(), "close must wipe the session key");

        server.tick(now + config().timeout + 1.0);
        assert!(server.is_closed());
        assert!(
            !server.retains_secret(),
            "timeout must wipe the session key"
        );
    }

    #[test]
    fn retains_secret_is_false_after_a_failed_handshake() {
        let mut server = server_session(2);
        let outputs = server.receive(&hello_message(&[0; HANDSHAKE_NONCE_LEN], &[0x11; 32]), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!server.retains_secret());
    }

    #[test]
    fn variable_length_peer_keys_are_rejected_before_the_transcript() {
        for len in [1usize, 31, 33, 64] {
            let mut server =
                Session::server_with_identity(config(), TestAead, VariableKeyExchange, identity(2));
            // `public_key_len() == None` used to admit any length; the
            // fixed-width transcript must reject it rather than hash an
            // ambiguous concatenation.
            let public = [0x11u8; 64];
            let outputs = server.receive(
                &hello_message(&[7; HANDSHAKE_NONCE_LEN], &public[..len]),
                0.0,
            );
            assert!(
                outputs.contains(&SessionOutput::Failed(HandshakeError::InvalidPeerPublicKey)),
                "{len}-byte peer key: {outputs:?}"
            );
            assert!(!outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))));
            assert_eq!(server.state, State::Idle);
            assert_eq!(server.session_id(), None);
        }
    }

    #[test]
    fn failed_handshake_forgets_the_ephemeral_secret() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};

        let mut server = Session::server_with_identity(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            identity(2),
        )
        // Handshake-mechanics test: drive the pre-cookie mode.
        .without_hello_cookie();
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(&[7; HANDSHAKE_NONCE_LEN]);
        w.write_varint(LOW_ORDER_POINT.len() as u32);
        w.write_raw(&LOW_ORDER_POINT);
        let outputs = server.receive(&w.into_inner(), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::InvalidPeerPublicKey)));
        assert!(
            !server.key_exchange.retains_secret(),
            "the ephemeral secret must not outlive the failed handshake"
        );
        assert!(server.key.is_empty());
    }

    #[test]
    fn dropping_a_session_forgets_its_secrets() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let forgotten = Arc::new(AtomicUsize::new(0));
        let exchange = TrackingKeyExchange {
            forgotten: forgotten.clone(),
        };
        let mut session = Session::client_with_trust(
            config(),
            TestAead,
            exchange,
            TrustPolicy::Ephemeral,
            identity(1),
        );
        session.key = vec![7; 16];
        drop(session);
        assert_eq!(forgotten.load(Ordering::Relaxed), 1);
    }

    // -- v2 authentication tests -------------------------------------------

    /// Identity that claims one public key but signs with another: the
    /// WELCOME looks well-formed yet the signature cannot verify.
    struct WrongSigner {
        claimed: TestIdentity,
        signer: TestIdentity,
    }

    impl Identity for WrongSigner {
        fn public_key(&self) -> [u8; 32] {
            self.claimed.public_key()
        }

        fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
            self.signer.sign(message)
        }

        fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
            self.claimed.verify(public_key, message, signature)
        }
    }

    fn sent(outputs: Vec<SessionOutput>) -> Option<Vec<u8>> {
        outputs.into_iter().find_map(|output| match output {
            SessionOutput::Send(message) => Some(message),
            _ => None,
        })
    }

    fn identity_pk(seed: u8) -> [u8; 32] {
        TestIdentity::new(seed).public_key_bytes()
    }

    fn hello_message(nonce: &[u8; HANDSHAKE_NONCE_LEN], public: &[u8]) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(nonce);
        w.write_varint(public.len() as u32);
        w.write_raw(public);
        w.into_inner()
    }

    fn welcome_for(
        client: &mut Session<TestAead, TestKeyExchange>,
        server: &mut Session<TestAead, TestKeyExchange>,
        now: f64,
    ) -> Vec<u8> {
        let hello = client.start(now).pop().expect("hello");
        sent(server.receive(&hello, now)).expect("welcome")
    }

    fn pinned_client(server_seed: u8) -> Session<TestAead, TestKeyExchange> {
        Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Pinned(identity_pk(server_seed)),
            identity(100),
        )
    }

    #[test]
    fn pinned_identity_handshake_establishes_and_roundtrips() {
        let mut client = pinned_client(2);
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).expect("welcome");
        let confirm = sent(client.receive(&welcome, 0.1)).expect("confirm");
        let outputs = server.receive(&confirm, 0.2);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = sent(outputs).expect("ack");
        assert!(client
            .receive(&ack, 0.3)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());

        let sealed = client.seal(b"pinned data", 0.4).unwrap();
        assert!(server
            .receive(&sealed, 0.5)
            .contains(&SessionOutput::Payload(b"pinned data".to_vec())));
    }

    #[test]
    fn welcome_signed_by_the_wrong_key_is_rejected() {
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::default(),
            identity(100),
        );
        let mut server = Session::server_with_identity(
            config(),
            TestAead,
            TestKeyExchange::new(2),
            Arc::new(WrongSigner {
                claimed: TestIdentity::new(2),
                signer: TestIdentity::new(99),
            }),
        )
        // Handshake-mechanics test: drive the pre-cookie mode.
        .without_hello_cookie();
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).expect("welcome");
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::BadServerSignature)));
        assert!(
            !outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))),
            "no CONFIRM after a bad signature"
        );
        assert!(!client.is_established());
        // TOFU must not remember a key whose signature did not verify.
        match client.trust.as_ref().unwrap() {
            TrustPolicy::Tofu(store) => assert_eq!(store.trusted(), None),
            other => panic!("unexpected trust: {other:?}"),
        }

        // The real server never receives a CONFIRM and times out unestablished.
        assert!(!server.is_established());
        assert!(server
            .tick(config().handshake_timeout + 1.0)
            .contains(&SessionOutput::TimedOut));
    }

    /// WELCOME layout with a 32-byte ephemeral key:
    /// kind(1) version(2) auth(1) cipher(1) session_id(4) nonce(32) len(1)
    /// e_server(32) identity(32) signature(64).
    #[test]
    fn every_welcome_field_is_authenticated() {
        let cases: [(usize, HandshakeError); 8] = [
            (1, HandshakeError::UnsupportedVersion),   // version
            (3, HandshakeError::SuiteMismatch),        // auth suite
            (4, HandshakeError::SuiteMismatch),        // cipher suite
            (5, HandshakeError::TranscriptMismatch),   // session id
            (9, HandshakeError::TranscriptMismatch),   // n_server
            (42, HandshakeError::TranscriptMismatch),  // e_server
            (74, HandshakeError::TranscriptMismatch),  // server identity
            (106, HandshakeError::BadServerSignature), // signature
        ];
        for (offset, expected) in cases {
            let mut client = Session::client_with_trust(
                config(),
                TestAead,
                TestKeyExchange::new(1),
                TrustPolicy::Ephemeral,
                identity(100),
            );
            let mut server = server_session(2);
            let mut welcome = welcome_for(&mut client, &mut server, 0.0);
            welcome[offset] ^= 0x01;
            let outputs = client.receive(&welcome, 0.1);
            assert!(
                !outputs
                    .iter()
                    .any(|output| matches!(output, SessionOutput::Send(_))),
                "tampering at byte {offset} still produced a CONFIRM"
            );
            assert!(!client.is_established());
            assert!(
                outputs.contains(&SessionOutput::Failed(expected)),
                "byte {offset}: expected {expected:?}, got {outputs:?}"
            );
        }
    }

    #[test]
    fn hello_tampering_makes_the_client_reject_the_welcome() {
        // HELLO: kind(1) version(2) auth(1) cipher(1) nonce(32) len(1) key(32).
        for offset in [5usize, 38] {
            let mut client = client_session(1);
            let mut server = server_session(2);
            let mut hello = client.start(0.0).pop().unwrap();
            hello[offset] ^= 0x01;
            let welcome = sent(server.receive(&hello, 0.0))
                .expect("a structurally valid HELLO still gets a WELCOME");
            let outputs = client.receive(&welcome, 0.1);
            assert!(
                outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)),
                "HELLO byte {offset}: {outputs:?}"
            );
            assert!(!outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))));
        }
    }

    #[test]
    fn cross_session_and_relayed_welcomes_are_rejected() {
        // A genuine WELCOME is bound to the client ephemeral/nonce it answered.
        let mut client_a = client_session(1);
        let mut server_a = server_session(2);
        let welcome = welcome_for(&mut client_a, &mut server_a, 0.0);
        let mut client_b = client_session(3);
        let _hello_b = client_b.start(0.0);
        let outputs = client_b.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // A HELLO relayed to a different, pinned server is rejected by the pin.
        let mut client = pinned_client(2);
        let hello = client.start(0.0).pop().unwrap();
        let mut other_server = server_session(3);
        let welcome = sent(other_server.receive(&hello, 0.0)).expect("welcome");
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn confirm_bodies_cannot_be_reflected_between_roles() {
        // A client CONFIRM body resealed as a server ACK must be rejected by
        // the role label even though the AEAD opens.
        let (mut client, mut server, _confirm) = partial_handshake();
        let client_body = confirm_body(&client.transcript, client.session_id, ConfirmRole::Client);
        let reflected = server.seal_frame(TAG_CONFIRM_ACK, &client_body).unwrap();
        let outputs = client.receive(&reflected, 1.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs.contains(&SessionOutput::Established));

        // A client cannot ACK itself: an ACK-shaped frame from the client is
        // not meaningful on the server.
        let (mut client, mut server, _confirm) = partial_handshake();
        let server_body = confirm_body(&server.transcript, server.session_id, ConfirmRole::Server);
        let ack_shaped = client.seal_frame(TAG_CONFIRM_ACK, &server_body).unwrap();
        let outputs = server.receive(&ack_shaped, 1.0);
        assert!(!outputs.contains(&SessionOutput::Established));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn a_forged_session_id_is_rejected_even_with_a_valid_signature() {
        let mut client = pinned_client(2);
        let mut server = server_session(2);
        let mut welcome = welcome_for(&mut client, &mut server, 0.0);
        // The signature covers T2, not the transmitted id: only the
        // client-side re-derivation catches this.
        welcome[5] ^= 0xFF;
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn test_nonce_is_not_derived_from_the_public_key() {
        let mut exchange = TestKeyExchange::new(1);
        let public = exchange.generate();
        let nonce = exchange.handshake_nonce();
        // The removed v1 derivation was FNV-1a over the public key.
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in &public {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        let mut fnv_nonce = [0u8; 16];
        fnv_nonce[..8].copy_from_slice(&hash.to_le_bytes());
        fnv_nonce[8..].copy_from_slice(&hash.rotate_left(32).to_le_bytes());
        assert_ne!(nonce[..16], fnv_nonce[..]);
    }

    #[test]
    fn zero_or_reflected_nonces_are_rejected() {
        // Zero client nonce.
        let mut server = server_session(2);
        let outputs = server.receive(&hello_message(&[0; HANDSHAKE_NONCE_LEN], &[0x11; 32]), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // Client nonce equal to the server's (predictable in the test double).
        let server_nonce = TestKeyExchange::new(2).handshake_nonce();
        let mut server = server_session(2);
        let outputs = server.receive(&hello_message(&server_nonce, &[0x11; 32]), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // Zero and reflected server nonces.
        for zero in [true, false] {
            let mut client = pinned_client(2);
            let mut server = server_session(2);
            let hello = client.start(0.0).pop().unwrap();
            let mut welcome = sent(server.receive(&hello, 0.0)).expect("welcome");
            let bad = if zero {
                [0u8; HANDSHAKE_NONCE_LEN]
            } else {
                client.local_nonce
            };
            welcome[9..41].copy_from_slice(&bad);
            let outputs = client.receive(&welcome, 0.1);
            assert!(
                outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)),
                "nonce {bad:?} was not rejected: {outputs:?}"
            );
            assert!(!outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))));
        }
    }

    #[test]
    fn confirm_and_ack_body_mismatches_abort() {
        // Valid AEAD, wrong CONFIRM body.
        let (mut client, mut server, _confirm) = partial_handshake();
        let mut bad_body = confirm_body(&client.transcript, client.session_id, ConfirmRole::Client);
        bad_body[0] ^= 1;
        let bad_confirm = client.seal_frame(TAG_CONFIRM, &bad_body).unwrap();
        let outputs = server.receive(&bad_confirm, 1.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs.contains(&SessionOutput::Established));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // Symmetric: wrong ACK body on the client.
        let (mut client, mut server, confirm) = partial_handshake();
        let outputs = server.receive(&confirm, 1.0);
        assert!(outputs.contains(&SessionOutput::Established));
        let mut bad_body = confirm_body(&server.transcript, server.session_id, ConfirmRole::Server);
        bad_body[0] ^= 1;
        let bad_ack = server.seal_frame(TAG_CONFIRM_ACK, &bad_body).unwrap();
        let outputs = client.receive(&bad_ack, 1.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
        assert!(!outputs.contains(&SessionOutput::Established));
    }

    #[test]
    fn version_one_and_suite_downgrades_are_rejected() {
        // v1 HELLO: the v2 server sends nothing.
        let mut server = server_session(2);
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(1);
        w.write_raw(&[0x11; 16]);
        w.write_varint(32);
        w.write_raw(&[0x22; 32]);
        let outputs = server.receive(&w.into_inner(), 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::UnsupportedVersion)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert_eq!(server.session_id(), None);

        // v1-shaped WELCOME: the v2 client aborts without a CONFIRM.
        let mut client = client_session(1);
        assert_eq!(client.start(0.0).len(), 1);
        let mut w = Writer::new();
        w.write_u8(KIND_WELCOME);
        w.write_u32(7); // read back as version 7
        w.write_raw(&[0x22; 16]);
        w.write_varint(32);
        w.write_raw(&[0x33; 32]);
        let outputs = client.receive(&w.into_inner(), 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::UnsupportedVersion)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // A suite flip in HELLO is rejected, never negotiated down.
        let mut client = client_session(1);
        let mut server = server_session(2);
        let mut hello = client.start(0.0).pop().unwrap();
        hello[3] = 0xFF;
        let outputs = server.receive(&hello, 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::SuiteMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn truncated_welcome_fields_are_rejected() {
        // One byte short: the signature no longer fits.
        let mut client = client_session(1);
        let mut server = server_session(2);
        let welcome = welcome_for(&mut client, &mut server, 0.0);
        let outputs = client.receive(&welcome[..welcome.len() - 1], 0.1);
        assert!(
            outputs.is_empty(),
            "malformed WELCOME must be dropped: {outputs:?}"
        );
        assert!(!client.is_established());
        assert!(client.key.is_empty());

        // A one-byte-short identity key shifts the signature and is rejected.
        let mut client = client_session(1);
        let mut server = server_session(2);
        let welcome = welcome_for(&mut client, &mut server, 0.0);
        let mut shortened = welcome[..74].to_vec();
        shortened.extend_from_slice(&welcome[75..]);
        let outputs = client.receive(&shortened, 0.1);
        assert!(
            outputs.is_empty(),
            "short identity key must be dropped: {outputs:?}"
        );
        assert!(!client.is_established());
    }

    #[test]
    fn tofu_pins_first_use_and_never_overwrites() {
        // First connect stores the key.
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::default(),
            identity(100),
        );
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let confirm = sent(client.receive(&welcome, 0.1)).unwrap();
        let outputs = server.receive(&confirm, 0.2);
        let ack = sent(outputs).unwrap();
        assert!(client
            .receive(&ack, 0.3)
            .contains(&SessionOutput::Established));
        let store = match client.trust.take().unwrap() {
            TrustPolicy::Tofu(store) => store,
            other => panic!("unexpected trust: {other:?}"),
        };
        assert_eq!(store.trusted(), Some(identity_pk(2)));

        // Second connect with the same key succeeds.
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Tofu(store.clone()),
            identity(100),
        );
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        assert!(client
            .receive(&welcome, 0.1)
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // A changed key hard-fails and does not overwrite the store.
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Tofu(store.clone()),
            identity(100),
        );
        let mut server = server_session(3);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        match client.trust.as_ref().unwrap() {
            TrustPolicy::Tofu(store) => assert_eq!(store.trusted(), Some(identity_pk(2))),
            other => panic!("unexpected trust: {other:?}"),
        }

        // An explicit pin accepts only its own key.
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Pinned(identity_pk(3)),
            identity(100),
        );
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)));
    }

    #[test]
    fn sessions_without_identity_or_trust_fail_closed() {
        // Server without an identity never welcomes.
        let mut server = Session::server(config(), TestAead, TestKeyExchange::new(2));
        let mut client = client_session(1);
        let hello = client.start(0.0).pop().unwrap();
        let outputs = server.receive(&hello, 0.0);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::IdentityRequired)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert!(!server.is_established());

        // Client without a trust policy or verifier never confirms.
        let mut client = Session::client(config(), TestAead, TestKeyExchange::new(1));
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::IdentityRequired)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert!(!client.is_established());
        assert!(client.seal(b"never", 0.2).is_none());
    }

    #[test]
    fn a_pinned_identity_rejects_a_rotated_server_key() {
        let mut client = pinned_client(2);
        let mut server = server_session(3);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn tofu_pin_is_readable_from_the_session_and_reloads_as_a_rejection() {
        use crate::auth::TofuStore;

        let caller_store = TofuStore::new();
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Tofu(caller_store.clone()),
            identity(100),
        );
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        assert!(
            sent(client.receive(&welcome, 0.1)).is_some(),
            "a first-use key must continue the handshake"
        );
        // The pin is observable from the session...
        assert_eq!(client.trusted_server_key(), Some(identity_pk(2)));
        // ...and from the caller's clone, which is the whole point: no split
        // brain between the store handed in and the store the session used.
        assert_eq!(caller_store.trusted(), Some(identity_pk(2)));

        let persisted = match client.trust_policy().unwrap() {
            TrustPolicy::Tofu(store) => store.to_persisted(),
            other => panic!("unexpected trust: {other:?}"),
        };
        let loaded = TofuStore::from_persisted(&persisted).unwrap();
        assert_eq!(loaded.check(&identity_pk(2)), Ok(false));
        assert_eq!(
            loaded.check(&identity_pk(3)),
            Err(HandshakeError::PinnedKeyMismatch)
        );

        // A reloaded pin rejects a different server before any CONFIRM.
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Tofu(loaded),
            identity(100),
        );
        let mut server = server_session(3);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();
        let outputs = client.receive(&welcome, 0.1);
        assert!(outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)));
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    /// Key exchange with a zero handshake nonce, counting secret releases.
    struct ZeroNonceExchange {
        forgotten: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl KeyExchange for ZeroNonceExchange {
        fn generate(&mut self) -> Vec<u8> {
            vec![9; 32]
        }

        fn shared_secret(&self, _peer_public: &[u8]) -> Option<Vec<u8>> {
            Some(vec![1; 32])
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }

        fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
            [0; HANDSHAKE_NONCE_LEN]
        }

        fn forget_secret(&mut self) {
            self.forgotten
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn zero_nonce_start_releases_the_generated_secret() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let forgotten = Arc::new(AtomicUsize::new(0));
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            ZeroNonceExchange {
                forgotten: forgotten.clone(),
            },
            TrustPolicy::Ephemeral,
            identity(1),
        );
        assert!(client.start(0.0).is_empty());
        assert_eq!(client.failure(), Some(HandshakeError::TranscriptMismatch));
        assert_eq!(
            forgotten.load(Ordering::Relaxed),
            1,
            "the generated ephemeral must be released on the zero-nonce path"
        );
        assert!(client.local_public.is_empty());
    }

    #[test]
    fn session_table_can_report_rejected_hello_failures() {
        // A version-1 HELLO is rejected before any crypto is touched.
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(1);
        w.write_raw(&[0x11; 16]);
        w.write_varint(32);
        w.write_raw(&[0x22; 32]);
        let hello = w.into_inner();
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();

        // The default stays response-free (the forged-flood contract).
        assert!(table.handle(&hello, 0.0).is_empty());

        // The opt-in API surfaces the local failure, tagged 0 (no session).
        let reported = table.handle_with_failures(&hello, 0.0);
        assert!(
            reported.contains(&(0, SessionOutput::Failed(HandshakeError::UnsupportedVersion))),
            "{reported:?}"
        );
        assert!(
            !reported
                .iter()
                .any(|(_, output)| matches!(output, SessionOutput::Send(_))),
            "diagnostics must never be sent on the wire"
        );
        assert!(table.is_empty(), "a rejected HELLO must not reserve a slot");
    }

    /// Verifier that lets a rival first-use session pin a different key during
    /// the signature check: exactly the window between the early TOFU check and
    /// the atomic compare-and-set.
    struct RacingVerifier {
        signer: TestIdentity,
        rival: crate::auth::TofuStore,
        rival_pin: [u8; 32],
    }

    impl Identity for RacingVerifier {
        fn public_key(&self) -> [u8; 32] {
            self.signer.public_key()
        }

        fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
            self.signer.sign(message)
        }

        fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
            let valid = self.signer.verify(public_key, message, signature);
            // The rival wins the first-use race right after our early check.
            let _ = self.rival.check_and_store(self.rival_pin);
            valid
        }
    }

    #[test]
    fn tofu_losing_a_first_use_race_fails_the_handshake() {
        let store = crate::auth::TofuStore::new();
        let rival_pin = identity_pk(9);
        let mut client = Session::client_with_trust(
            config(),
            TestAead,
            TestKeyExchange::new(1),
            TrustPolicy::Tofu(store.clone()),
            Arc::new(RacingVerifier {
                signer: TestIdentity::new(100),
                rival: store.clone(),
                rival_pin,
            }),
        );
        let mut server = server_session(2);
        let hello = client.start(0.0).pop().unwrap();
        let welcome = sent(server.receive(&hello, 0.0)).unwrap();

        let outputs = client.receive(&welcome, 0.1);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)),
            "{outputs:?}"
        );
        assert!(
            !outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))),
            "a session that lost the pin race must not send a CONFIRM"
        );
        assert!(!client.is_established());
        assert_eq!(
            store.trusted(),
            Some(rival_pin),
            "the winner's pin must survive the loser"
        );
    }

    #[test]
    fn session_table_reports_a_colliding_hello() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let now = 0.0;
        let mut first = client_session(10);
        let hello = first.start(now).pop().unwrap();
        let (id, _welcome) = first_send(table.handle(&hello, now)).expect("welcome");

        // Same key material and nonce derive the same session id.
        let mut second = client_session(10);
        let hello = second.start(now).pop().unwrap();
        assert!(
            table.handle(&hello, now).is_empty(),
            "the default path stays response-free"
        );
        let reported = table.handle_with_failures(&hello, now);
        assert_eq!(
            reported,
            vec![(0, SessionOutput::Failed(HandshakeError::TranscriptMismatch))],
            "a colliding HELLO must be reported in report mode"
        );
        assert_eq!(table.len(), 1, "the colliding HELLO must not occupy a slot");
        assert_eq!(table.session_ids(), vec![id]);
    }

    #[test]
    fn session_table_reports_hellos_dropped_at_capacity() {
        let max = 2;
        let mut table = SessionTable::with_capacity_and_identity(
            config(),
            TestAead,
            TestKeyExchange::new(7),
            max,
            identity(2),
        )
        // Handshake-mechanics test: drive the pre-cookie mode.
        .without_hello_cookie();
        let now = 0.0;
        let mut ids = Vec::new();
        for seed in 0..max as u8 {
            let mut client = client_session(seed);
            let hello = client.start(now).pop().unwrap();
            let (id, _welcome) = first_send(table.handle(&hello, now)).expect("welcome");
            ids.push(id);
        }
        assert_eq!(table.len(), max);

        // Every further well-formed HELLO reaches `WelcomeSent` but has no
        // slot: the flood is dropped, and report mode must say so.
        for seed in 10..18u8 {
            let mut client = client_session(seed);
            let hello = client.start(now).pop().unwrap();
            assert!(
                table.handle(&hello, now).is_empty(),
                "no response may be produced at the cap"
            );
            let reported = table.handle_with_failures(&hello, now);
            assert_eq!(
                reported,
                vec![(0, SessionOutput::Failed(HandshakeError::CryptoFailure))],
                "seed {seed}"
            );
            assert_eq!(table.len(), max, "a dropped HELLO must not occupy a slot");
        }
        ids.sort_unstable();
        assert_eq!(table.session_ids(), ids);
    }

    #[test]
    fn session_table_reports_a_welcomed_hello_with_an_unusable_session_id() {
        // The derived id is a hash of the transcript, so an id-0 preimage is
        // not constructible in a test; force the reserved value on an
        // otherwise complete `WelcomeSent` session instead.
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();

        let mut silent = server_session(2);
        silent.state = State::WelcomeSent;
        silent.session_id = 0;
        assert!(
            table
                .admit_hello(
                    silent,
                    vec![SessionOutput::Send(b"welcome".to_vec())],
                    false
                )
                .is_empty(),
            "the default path stays response-free"
        );

        let mut forced = server_session(2);
        forced.state = State::WelcomeSent;
        forced.session_id = 0;
        let reported =
            table.admit_hello(forced, vec![SessionOutput::Send(b"welcome".to_vec())], true);
        assert_eq!(
            reported,
            vec![(0, SessionOutput::Failed(HandshakeError::TranscriptMismatch))]
        );
        assert!(table.is_empty(), "an unusable id must not occupy a slot");
    }

    // -- Stateless HELLO cookie --------------------------------------------

    /// A HELLO carrying `cookie` as its optional trailing field.
    fn hello_with_cookie(
        nonce: &[u8; HANDSHAKE_NONCE_LEN],
        public: &[u8],
        cookie: &[u8],
    ) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_u8(AUTH_SUITE_ED25519_PINNED);
        w.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
        w.write_raw(nonce);
        w.write_varint(public.len() as u32);
        w.write_raw(public);
        w.write_varint(cookie.len() as u32);
        w.write_raw(cookie);
        w.into_inner()
    }

    /// The cookie bytes of a HELLO_CHALLENGE: kind(1) version(2) cookie(16).
    fn challenge_cookie(challenge: &[u8]) -> Vec<u8> {
        assert_eq!(challenge[0], KIND_HELLO_CHALLENGE);
        assert_eq!(challenge.len(), 3 + HELLO_COOKIE_LEN);
        challenge[3..].to_vec()
    }

    #[test]
    fn hello_cookie_round_trip_reuses_the_nonce_and_key() {
        let now = 10.0;
        let mut client = client_session(1);
        let mut server = server_session(2).with_hello_cookie();

        let hello = client.start(now).pop().unwrap();
        let challenge = sent(server.receive(&hello, now)).expect("challenge");
        assert_eq!(challenge[0], KIND_HELLO_CHALLENGE);
        // The challenge is stateless: no key pair, id or state was created.
        assert_eq!(server.state, State::Idle);
        assert_eq!(server.session_id(), None);
        assert!(server.local_public.is_empty());
        assert!(server.key.is_empty());

        let nonce = client.local_nonce;
        let public = client.local_public.clone();
        let retry = sent(client.receive(&challenge, now)).expect("retried HELLO");
        assert_eq!(client.state, State::HelloSent);
        assert_eq!(client.local_nonce, nonce, "the nonce must be reused");
        assert_eq!(client.local_public, public, "the key must be reused");
        assert_ne!(retry, hello, "the retry must carry the cookie");

        let welcome = sent(server.receive(&retry, now)).expect("welcome");
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = server.receive(&confirm, now);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = sent(outputs).expect("ack");
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());
    }

    #[test]
    fn forged_hello_cookie_is_rejected_before_key_generation() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let generated = Arc::new(AtomicUsize::new(0));
        let mut server = Session::server_with_identity(
            config(),
            TestAead,
            CountingKeyExchange {
                generated: generated.clone(),
            },
            identity(2),
        )
        .with_hello_cookie();
        let mut client = client_session(1);

        let hello = client.start(0.0).pop().unwrap();
        let challenge = sent(server.receive(&hello, 0.0)).expect("challenge");
        assert_eq!(generated.load(Ordering::Relaxed), 0);

        let mut retry = sent(client.receive(&challenge, 0.0)).expect("retry");
        let last = retry.len() - 1;
        retry[last] ^= 0x01;
        let outputs = server.receive(&retry, 0.0);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "{outputs:?}"
        );
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert_eq!(
            generated.load(Ordering::Relaxed),
            0,
            "a forged cookie must not reach key generation"
        );
        assert_eq!(server.state, State::Idle);
        assert_eq!(server.session_id(), None);
    }

    #[test]
    fn hello_cookie_is_bound_to_the_nonce_and_ephemeral_key() {
        let now = 0.0;
        let mut client = client_session(1);
        let mut server = server_session(2).with_hello_cookie();
        let hello = client.start(now).pop().unwrap();
        let challenge = sent(server.receive(&hello, now)).expect("challenge");
        let cookie = challenge_cookie(&challenge);
        let nonce = client.local_nonce;
        let public = client.local_public.clone();

        let mut other_nonce = nonce;
        other_nonce[0] ^= 0xFF;
        let outputs = server.receive(&hello_with_cookie(&other_nonce, &public, &cookie), now);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "a cookie must not transfer to another nonce: {outputs:?}"
        );
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        let mut other_public = public.clone();
        other_public[0] ^= 0xFF;
        let outputs = server.receive(&hello_with_cookie(&nonce, &other_public, &cookie), now);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "a cookie must not transfer to another key: {outputs:?}"
        );
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));

        // Neither rejection invalidated the genuine pair.
        assert!(sent(server.receive(&hello_with_cookie(&nonce, &public, &cookie), now)).is_some());
    }

    #[test]
    fn expired_hello_cookie_bucket_is_rejected_and_rotates() {
        let secret = [0x42; 32];
        let nonce = [0x11; HANDSHAKE_NONCE_LEN];
        let public = [0x22; 32];

        let mut issuer = server_session(2).with_hello_cookie();
        issuer.cookie_secret = secret;
        let challenge =
            sent(issuer.receive(&hello_message(&nonce, &public), 0.0)).expect("challenge");
        let cookie = challenge_cookie(&challenge);
        let retry = hello_with_cookie(&nonce, &public, &cookie);

        // One bucket later the previous-bucket secret still verifies.
        let mut next = server_session(2).with_hello_cookie();
        next.cookie_secret = secret;
        assert!(
            sent(next.receive(&retry, HELLO_COOKIE_PERIOD * 1.5)).is_some(),
            "a cookie must survive one rotation boundary"
        );

        // Two buckets later it is expired.
        let mut stale = server_session(2).with_hello_cookie();
        stale.cookie_secret = secret;
        let outputs = stale.receive(&retry, HELLO_COOKIE_PERIOD * 2.5);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "{outputs:?}"
        );
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
    }

    #[test]
    fn no_server_key_generation_happens_before_the_cookie_verifies() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let generated = Arc::new(AtomicUsize::new(0));
        let mut server = Session::server_with_identity(
            config(),
            TestAead,
            CountingKeyExchange {
                generated: generated.clone(),
            },
            identity(2),
        )
        .with_hello_cookie();
        let mut client = client_session(1);

        let hello = client.start(0.0).pop().unwrap();
        let challenge = sent(server.receive(&hello, 0.0)).expect("challenge");
        assert_eq!(
            generated.load(Ordering::Relaxed),
            0,
            "a challenge must not generate a key pair"
        );

        let retry = sent(client.receive(&challenge, 0.0)).expect("retry");
        let mut forged = retry.clone();
        let last = forged.len() - 1;
        forged[last] ^= 0x01;
        assert!(server
            .receive(&forged, 0.0)
            .iter()
            .any(|output| matches!(output, SessionOutput::Failed(_))));
        assert_eq!(
            generated.load(Ordering::Relaxed),
            0,
            "a rejected cookie must not generate a key pair"
        );

        assert!(sent(server.receive(&retry, 0.0)).is_some(), "welcome");
        assert_eq!(
            generated.load(Ordering::Relaxed),
            1,
            "a verified cookie generates exactly one key pair"
        );
    }

    #[test]
    fn session_table_can_require_a_hello_cookie() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_cookie();
        let mut client = client_session(10);
        let hello = client.start(0.0).pop().unwrap();

        let challenge = first_send(table.handle(&hello, 0.0)).expect("challenge").1;
        assert_eq!(challenge[0], KIND_HELLO_CHALLENGE);
        assert!(table.is_empty(), "a challenge must not occupy a slot");

        let mut forged = sent(client.receive(&challenge, 0.0)).expect("retry");
        let last = forged.len() - 1;
        forged[last] ^= 0x01;
        assert!(
            table.handle(&forged, 0.0).is_empty(),
            "a forged cookie must be dropped"
        );
        assert!(
            table
                .handle_with_failures(&forged, 0.0)
                .contains(&(0, SessionOutput::Failed(HandshakeError::CookieInvalid))),
            "report mode must surface the typed cookie failure"
        );
        assert!(table.is_empty());

        // The table still holds the secret: a fresh attempt completes.
        let mut client = client_session(10);
        let hello = client.start(0.0).pop().unwrap();
        let challenge = first_send(table.handle(&hello, 0.0)).expect("challenge").1;
        let retry = sent(client.receive(&challenge, 0.0)).expect("retry");
        let (id, welcome) = first_send(table.handle(&retry, 0.0)).expect("welcome");
        let confirm = sent(client.receive(&welcome, 0.0)).expect("confirm");
        let outputs = table.handle(&confirm, 0.0);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::Established));
        let ack = outputs
            .iter()
            .find_map(|(_, output)| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("ack");
        client.receive(&ack, 0.0);
        assert!(client.is_established());
        assert!(table.is_established(id));
    }

    #[test]
    fn malformed_hello_cookie_fields_are_dropped() {
        let mut server = server_session(2).with_hello_cookie();
        // A zero-length cookie field is not "no cookie": it is malformed.
        assert!(server
            .receive(
                &hello_with_cookie(&[7; HANDSHAKE_NONCE_LEN], &[9; 32], &[]),
                0.0
            )
            .is_empty());
        // A short cookie.
        assert!(server
            .receive(
                &hello_with_cookie(
                    &[7; HANDSHAKE_NONCE_LEN],
                    &[9; 32],
                    &[1; HELLO_COOKIE_LEN - 1]
                ),
                0.0
            )
            .is_empty());
        // Trailing bytes after a full-length cookie.
        let mut trailing =
            hello_with_cookie(&[7; HANDSHAKE_NONCE_LEN], &[9; 32], &[1; HELLO_COOKIE_LEN]);
        trailing.push(0);
        assert!(server.receive(&trailing, 0.0).is_empty());
        assert_eq!(server.state, State::Idle);
    }

    #[test]
    fn a_hello_cookie_is_ignored_when_the_challenge_is_off() {
        let mut server = server_session(2);
        let hello = hello_with_cookie(
            &[7; HANDSHAKE_NONCE_LEN],
            &[9; 32],
            &[0xAA; HELLO_COOKIE_LEN],
        );
        assert!(
            sent(server.receive(&hello, 0.0)).is_some(),
            "the original path still welcomes"
        );
        assert_eq!(server.state, State::WelcomeSent);
    }

    #[test]
    fn constant_time_cookie_comparison_rejects_any_difference() {
        assert!(constant_time_eq(b"ferge-cookie-123", b"ferge-cookie-123"));
        assert!(!constant_time_eq(b"ferge-cookie-123", b"ferge-cookie-124"));
        assert!(!constant_time_eq(b"ferge-cookie-123", b"ferge-cookie-12"));
        assert!(constant_time_eq(&[], &[]));
    }

    /// Regression: a version-3 HELLO without a cookie only ever gets a
    /// challenge - no key pair, no session id, no state - and the challenge
    /// names the version the peer must keep speaking.
    #[test]
    fn v3_hello_without_a_cookie_is_challenged_and_generates_no_key() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let generated = Arc::new(AtomicUsize::new(0));
        let mut server = Session::server_with_identity(
            config(),
            TestAead,
            CountingKeyExchange {
                generated: generated.clone(),
            },
            identity(2),
        )
        .with_hello_cookie();
        let mut client = client_session(1);

        let hello = client.start(0.0).pop().unwrap();
        let outputs = server.receive(&hello, 0.0);
        let challenge = sent(outputs).expect("challenge");
        assert_eq!(challenge[0], KIND_HELLO_CHALLENGE);
        assert_eq!(
            u16::from_le_bytes([challenge[1], challenge[2]]),
            PROTOCOL_VERSION,
            "the challenge must name the current version"
        );
        assert_eq!(
            generated.load(Ordering::Relaxed),
            0,
            "a cookie-less v3 HELLO must not reach key generation"
        );
        assert_eq!(server.state, State::Idle);
        assert_eq!(server.session_id(), None);
    }

    /// Regression: when the challenge itself cannot be issued, a cookie-less
    /// version-3 HELLO is the typed [`HandshakeError::CookieInvalid`] failure,
    /// not a generic crypto error.
    #[test]
    fn v3_hello_without_a_cookie_fails_typed_when_no_challenge_can_be_issued() {
        use std::sync::atomic::AtomicUsize;

        let forgotten = Arc::new(AtomicUsize::new(0));
        let mut server = Session::server_with_identity(
            config(),
            TestAead,
            ZeroNonceExchange {
                forgotten: forgotten.clone(),
            },
            identity(2),
        )
        .with_hello_cookie();

        let outputs = server.receive(&hello_message(&[7; HANDSHAKE_NONCE_LEN], &[0x11; 32]), 0.0);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "{outputs:?}"
        );
        assert!(
            !outputs
                .iter()
                .any(|output| matches!(output, SessionOutput::Send(_))),
            "no challenge can be built, so nothing may be sent"
        );
        assert_eq!(server.state, State::Idle);
        assert_eq!(server.session_id(), None);
    }

    /// Regression: a version-3 HELLO carrying a cookie that no challenge of
    /// this server ever issued is rejected as typed CookieInvalid before any
    /// key generation.
    #[test]
    fn v3_cookie_without_a_prior_challenge_fails_typed() {
        let mut server = server_session(2).with_hello_cookie();
        let outputs = server.receive(
            &hello_with_cookie(
                &[7; HANDSHAKE_NONCE_LEN],
                &[9; 32],
                &[0xAA; HELLO_COOKIE_LEN],
            ),
            0.0,
        );
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::CookieInvalid)),
            "{outputs:?}"
        );
        assert!(!outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert_eq!(server.state, State::Idle);
        assert!(server.local_public.is_empty(), "nothing was generated");
    }

    /// Regression: a complete version-3 challenge/retry handshake establishes
    /// and the retried HELLO really carries the cookie.
    #[test]
    fn v3_hello_with_a_valid_cookie_establishes() {
        let now = 0.0;
        let mut client = client_session(1);
        let mut server = server_session(2).with_hello_cookie();

        let hello = client.start(now).pop().unwrap();
        let challenge = sent(server.receive(&hello, now)).expect("challenge");
        let retry = sent(client.receive(&challenge, now)).expect("retried HELLO");
        assert!(
            parse_hello(&retry).expect("retry parses").cookie.is_some(),
            "the retry must carry the cookie"
        );
        let welcome = sent(server.receive(&retry, now)).expect("welcome");
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = server.receive(&confirm, now);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = sent(outputs).expect("ack");
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());
    }

    /// Regression: version 2 is the documented legacy path. It never needs a
    /// cookie, even on a cookie-enforcing server, and the whole handshake
    /// still establishes with the v2 transcript and a v2 WELCOME.
    #[test]
    fn v2_legacy_hello_establishes_without_a_cookie() {
        let now = 0.0;
        let mut client = client_session(1);
        client.version = LEGACY_PROTOCOL_VERSION;
        let mut server = server_session(2).with_hello_cookie();

        let hello = client.start(now).pop().unwrap();
        let welcome = sent(server.receive(&hello, now)).expect("legacy welcome");
        assert_eq!(
            u16::from_le_bytes([welcome[1], welcome[2]]),
            LEGACY_PROTOCOL_VERSION,
            "the WELCOME must answer in the peer's version"
        );
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = server.receive(&confirm, now);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = sent(outputs).expect("ack");
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());
    }

    /// The shipped default: a version-3 HELLO through a table that was never
    /// configured completes the stateless cookie challenge before any key
    /// exchange work, and the challenge itself holds no table slot.
    #[test]
    fn hello_cookie_challenge_is_the_shipped_default() {
        let now = 0.0;
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2));
        let mut client = client_session(10);
        let hello = client.start(now).pop().unwrap();

        let (tag, challenge) = first_send(table.handle(&hello, now)).expect("challenge");
        assert_eq!(tag, 0, "a challenge is tagged with session id 0");
        assert_eq!(
            challenge[0], KIND_HELLO_CHALLENGE,
            "an unconfigured table must challenge a v3 HELLO"
        );
        assert_eq!(challenge.len(), 3 + HELLO_COOKIE_LEN);
        assert!(table.is_empty(), "a challenge must not occupy a slot");

        let retry = sent(client.receive(&challenge, now)).expect("retried HELLO");
        assert_ne!(retry, hello, "the retry must carry the cookie");
        let (id, welcome) = first_send(table.handle(&retry, now)).expect("welcome");
        assert_ne!(id, 0);
        assert_eq!(welcome[0], KIND_WELCOME);
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = table.handle(&confirm, now);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::Established));
        let ack = first_send(outputs).expect("ack").1;
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert!(table.is_established(id));
    }

    /// Legacy version-2 peers predate the cookie: the enforced default never
    /// challenges them, so they keep working end to end.
    #[test]
    fn legacy_v2_peers_keep_working_under_the_cookie_default() {
        let now = 0.0;
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2));
        let mut client = client_session(1);
        client.version = LEGACY_PROTOCOL_VERSION;

        let hello = client.start(now).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, now)).expect("legacy welcome");
        assert_eq!(
            welcome[0], KIND_WELCOME,
            "a v2 HELLO must never be challenged"
        );
        assert_eq!(
            u16::from_le_bytes([welcome[1], welcome[2]]),
            LEGACY_PROTOCOL_VERSION,
            "the WELCOME must answer in the peer's version"
        );
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = table.handle(&confirm, now);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::Established));
        let ack = first_send(outputs).expect("ack").1;
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert!(table.is_established(id));
    }

    /// [`SessionTable::without_hello_cookie`] restores the pre-cookie default:
    /// the same version-3 HELLO is answered with a WELCOME immediately.
    #[test]
    fn without_hello_cookie_answers_v3_directly() {
        let now = 0.0;
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie();
        let mut client = client_session(10);
        let hello = client.start(now).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
        assert_eq!(
            welcome[0], KIND_WELCOME,
            "the opt-out must answer without a challenge"
        );
        assert_ne!(id, 0);
    }

    // -- Per-source HELLO budget -------------------------------------------

    #[test]
    fn a_hello_flood_from_one_source_does_not_starve_another_source() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_rate_limit(2, 0.001);
        let mut attacker = client_session(1);
        let hello = attacker.start(0.0).pop().unwrap();
        for _ in 0..16 {
            let _ = table.handle_from(0xBAD, &hello, 0.0);
        }
        assert!(
            !table.allow_hello_from(0xBAD, 0.0),
            "the flooding source's bucket is drained"
        );

        let mut legit = client_session(2);
        let hello = legit.start(0.0).pop().unwrap();
        assert!(
            first_send(table.handle_from(0x600D, &hello, 0.0)).is_some(),
            "another source keeps its own budget"
        );
    }

    /// [`SessionTable::handle`] has no peer identity to key on, so every peer
    /// spends [`DEFAULT_HELLO_SOURCE`]'s bucket: a peer that floods delays the
    /// rest of that table's handshakes until a refill. This pins the documented
    /// contract (a per-source key needs [`SessionTable::handle_from`]) so the
    /// source-less entry point cannot silently change meaning.
    #[test]
    fn the_source_less_handle_shares_one_hello_bucket() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .without_hello_cookie()
                .with_hello_rate_limit(1, 1.0);

        let mut first = client_session(1);
        let hello = first.start(0.0).pop().unwrap();
        assert!(first_send(table.handle(&hello, 0.0)).is_some());

        // A different peer, same instant: the one shared token is gone.
        let mut second = client_session(2);
        let hello = second.start(0.0).pop().unwrap();
        assert!(
            table.handle(&hello, 0.0).is_empty(),
            "the source-less path must share one bucket across peers"
        );
        // The same shared bucket, after one refill period.
        assert!(
            first_send(table.handle(&hello, 1.0)).is_some(),
            "the shared bucket refills like any other source"
        );
    }

    #[test]
    fn non_finite_time_neither_grants_a_burst_nor_freezes_refill() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_rate_limit(1, 1.0);
        assert!(table.allow_hello_from(7, 0.0));
        assert!(!table.allow_hello_from(7, 0.0));
        for poisoned in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            assert!(
                !table.allow_hello_from(7, poisoned),
                "{poisoned} must not grant a token"
            );
        }
        let bucket = table.hello_buckets.get(&7).unwrap();
        assert_eq!(bucket.tokens, 0.0, "no burst was manufactured");
        assert!(
            bucket.refilled_at.is_finite(),
            "the refill clock must stay finite"
        );
        // Refill still works after the poisoned timestamps.
        assert!(table.allow_hello_from(7, 1.0));
    }

    #[test]
    fn hello_source_map_is_bounded_and_evicts_the_oldest() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_sources(2);
        assert!(table.allow_hello_from(1, 0.0));
        assert!(table.allow_hello_from(2, 1.0));
        assert!(table.allow_hello_from(3, 2.0));
        assert_eq!(table.hello_buckets.len(), 2, "the source map stays bounded");
        assert!(
            !table.hello_buckets.contains_key(&1),
            "the least recently refilled bucket is evicted"
        );
        assert!(table.hello_buckets.contains_key(&2));
        assert!(table.hello_buckets.contains_key(&3));
    }

    #[test]
    fn malformed_hellos_do_not_spend_the_hello_budget() {
        let mut table =
            SessionTable::with_identity(config(), TestAead, TestKeyExchange::new(7), identity(2))
                .with_hello_rate_limit(1, 0.001);

        // A bare kind byte and a truncated HELLO are not admissible.
        assert!(table.handle(&[KIND_HELLO], 0.0).is_empty());
        assert!(table.handle(&[KIND_HELLO, 0x02, 0x00], 0.0).is_empty());
        assert_eq!(
            table.hello_buckets.len(),
            0,
            "inadmissible messages must not create a bucket"
        );

        // The single token is still available for a real HELLO.
        let mut client = client_session(1);
        let hello = client.start(0.0).pop().unwrap();
        assert!(first_send(table.handle(&hello, 0.0)).is_some());
    }
}
