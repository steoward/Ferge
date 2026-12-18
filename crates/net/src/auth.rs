//! Versioned handshake authentication (v3 current, v2 legacy): staged
//! transcript, trust policy and typed handshake errors.
//!
//! Everything hashed in this module is public. Neither side trusts a
//! transmitted session id: both derive it from the transcript and the receiver
//! re-verifies it. The wire never carries an error reason, so failures cannot
//! be used as an oracle.
//!
//! The staged transcript binds the protocol version, both suite ids, both
//! roles, both ephemeral public keys, both independent nonces and the server
//! identity key:
//!
//! ```text
//! T0 = SHA256(domain ‖ u16le version ‖ auth ‖ cipher ‖ initiator ‖ responder)
//! T1 = SHA256(T0 ‖ e_client[32] ‖ n_client[32])
//! T2 = SHA256(T1 ‖ e_server[32] ‖ n_server[32] ‖ server_identity_pk[32])
//! ```
//!
//! Every transcript field is fixed-width (32 bytes). Concatenating fixed-width
//! fields is injective: the input is split at multiples of 32, so distinct field
//! tuples can never produce the same preimage. Variable-length keys are rejected
//! at the session boundary instead of being hashed ambiguously.
//!
//! # Production identity
//!
//! [`crate::rustcrypto::Ed25519Identity`] is the production Ed25519
//! implementation of the [`crate::crypto::Identity`] seam: a server signs the
//! WELCOME transcript message with it, and a client verifies the signature
//! against the presented key only after a [`TrustPolicy`] accepted that key.
//! The `#[cfg(test)]` doubles in this module remain for state-machine tests and
//! are never reachable from production code; do not hand-roll signature math.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use sha2::{Digest, Sha256};

/// Handshake protocol version: the current wire protocol.
///
/// Version 4 keeps the version-3 cookie-mandatory handshake unchanged and adds
/// one wire requirement: a datagram inside an established session carries an
/// HMAC tag over its transport header (`security-net` #4, see
/// `docs/design/net-transport-auth.md`). A version-3 peer is refused with
/// [`HandshakeError::UnsupportedVersion`] rather than being served with an
/// unauthenticated-header transport, because accepting it would keep exactly
/// the hole item #4 closes. [`LEGACY_PROTOCOL_VERSION`] stays accepted as
/// documented legacy; its peers are never sent tagged datagrams (their session
/// exposes no header key), and version 1 is unauthenticated and rejected.
pub const PROTOCOL_VERSION: u16 = 4;

/// Previous handshake protocol version, accepted as documented legacy.
///
/// A version-2 HELLO predates the cookie exchange and is never required to
/// carry one. Its transcript binds this version (see [`transcript_t0`]), so a
/// pre-cookie v2 peer interoperates unchanged with the legacy path. A v2
/// session has no transport header key (see `Session::local_header_key`), so a
/// channel composed with one stays on the untagged framing.
pub const LEGACY_PROTOCOL_VERSION: u16 = 2;

/// Authentication suite: Ed25519 server identity, pinned or TOFU.
pub const AUTH_SUITE_ED25519_PINNED: u8 = 1;

/// Cipher suite: ChaCha20-Poly1305 with HKDF-SHA256, as in v1.
pub const CIPHER_SUITE_CHACHA20POLY1305: u8 = 1;

/// Role id of the handshake initiator (client).
pub const ROLE_INITIATOR: u8 = 1;

/// Role id of the handshake responder (server).
pub const ROLE_RESPONDER: u8 = 2;

/// HKDF info prefix for the v2 session key.
pub const SESSION_KEY_LABEL: &[u8] = b"ferge-net-session-v2";

const AUTH_DOMAIN: &[u8] = b"ferge-net-auth-v2";
const SESSION_ID_DOMAIN: &[u8] = b"ferge-net-session-id-v2";
const WELCOME_SIGNATURE_DOMAIN: &[u8] = b"ferge-net-welcome-sig-v2";
const CONFIRM_CLIENT_DOMAIN: &[u8] = b"ferge-net-confirm-client-v2";
const CONFIRM_SERVER_DOMAIN: &[u8] = b"ferge-net-confirm-server-v2";

/// Why a handshake was rejected.
///
/// These are surfaced locally only; the wire stays silent so a peer cannot use
/// the reason as an oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeError {
    /// The peer announced a protocol version other than the supported ones
    /// (3 current, 2 legacy).
    UnsupportedVersion,
    /// The peer's auth or cipher suite is missing or different.
    SuiteMismatch,
    /// The WELCOME signature did not verify under the presented identity key.
    BadServerSignature,
    /// The presented identity key differs from the pinned or stored key.
    PinnedKeyMismatch,
    /// No trust policy, verifier or server identity was configured.
    IdentityRequired,
    /// The session id, a nonce, or a CONFIRM body did not match the transcript.
    TranscriptMismatch,
    /// The HELLO cookie was required but could not be issued, or the echoed
    /// cookie was forged or expired. Nothing was generated for this HELLO.
    CookieInvalid,
    /// The peer ephemeral key was malformed or non-contributory.
    InvalidPeerPublicKey,
    /// A local cryptographic operation (key generation or sealing) failed.
    CryptoFailure,
    /// The table's bounded HELLO budget was exhausted; the HELLO was dropped
    /// before any key exchange work was done.
    RateLimited,
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::UnsupportedVersion => "unsupported protocol version",
            Self::SuiteMismatch => "auth or cipher suite mismatch",
            Self::BadServerSignature => "bad server identity signature",
            Self::PinnedKeyMismatch => "server identity key does not match the pin",
            Self::IdentityRequired => "an identity or trust policy is required",
            Self::TranscriptMismatch => "handshake transcript mismatch",
            Self::CookieInvalid => "invalid or expired HELLO cookie",
            Self::InvalidPeerPublicKey => "invalid peer public key",
            Self::CryptoFailure => "local cryptographic operation failed",
            Self::RateLimited => "too many handshake attempts",
        };
        f.write_str(text)
    }
}

impl std::error::Error for HandshakeError {}

/// Which side a CONFIRM body is for. The label is part of the digest, so a
/// client CONFIRM can never be reflected back as a server CONFIRM_ACK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmRole {
    /// The initiating client's CONFIRM.
    Client,
    /// The responding server's CONFIRM_ACK.
    Server,
}

impl ConfirmRole {
    fn domain(self) -> &'static [u8] {
        match self {
            Self::Client => CONFIRM_CLIENT_DOMAIN,
            Self::Server => CONFIRM_SERVER_DOMAIN,
        }
    }
}

/// How a client decides whether the server identity key is acceptable.
///
/// There is deliberately no implicit path from [`TrustPolicy::Pinned`] to
/// [`TrustPolicy::Tofu`] or [`TrustPolicy::Ephemeral`]: a mismatch always
/// fails.
///
/// [`TrustPolicy::Ephemeral`] is the only policy that provides **no server
/// authentication**: it accepts any correctly signed identity, so an on-path
/// attacker that completes its own self-consistent handshake is
/// indistinguishable from the real server. It is meant to be reached only
/// through an explicitly named opt-in (for example
/// `SecureSession::client_unauthenticated`); the secure client constructor
/// takes `AuthenticatedTrust`, which cannot represent it. Never make it a
/// default or a fallback.
///
/// [`Default`] is implemented **only for tests** (`#[cfg(test)]`): production
/// callers must choose a policy explicitly. In tests it is first-use trust
/// ([`TrustPolicy::Tofu`]) with an empty store, never
/// [`TrustPolicy::Ephemeral`]. A caller that persists its store gets continuity
/// across reconnects instead of a fresh first-use window per session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustPolicy {
    /// Only this exact server identity key is accepted.
    Pinned([u8; 32]),
    /// Trust on first use: the first key is stored, later ones must match.
    Tofu(TofuStore),
    /// Accept any correctly-signed identity. Explicitly unauthenticated: this
    /// disables server authentication and must be an explicit opt-in, never a
    /// default or a fallback. See the type-level docs.
    Ephemeral,
}

impl TrustPolicy {
    /// Whether this policy provides no server authentication.
    ///
    /// True only for [`TrustPolicy::Ephemeral`]. Callers can use it to refuse
    /// or loudly label an unauthenticated configuration instead of silently
    /// treating it like a pinned or TOFU policy.
    pub fn is_unauthenticated(&self) -> bool {
        matches!(self, Self::Ephemeral)
    }

    /// Pins the public key of a production
    /// [`Ed25519Identity`](crate::rustcrypto::Ed25519Identity).
    ///
    /// This is exactly [`TrustPolicy::Pinned`] with the identity's public key,
    /// so a caller cannot pin a key that differs from the signer it configured.
    /// A client verifies WELCOME signatures with a verifier-only identity
    /// ([`Ed25519Identity::from_public_key`](crate::rustcrypto::Ed25519Identity::from_public_key))
    /// while the server signs with the matching secret half.
    pub fn pinned_to(identity: &crate::rustcrypto::Ed25519Identity) -> Self {
        Self::Pinned(identity.verifying_key())
    }
}

/// First-use trust, for tests only.
///
/// Production code must not get a trust policy implicitly: it has to name
/// [`TrustPolicy::Pinned`], [`TrustPolicy::Tofu`] or (deliberately)
/// [`TrustPolicy::Ephemeral`]. The test default stays TOFU so the existing
/// state-machine tests keep exercising the authenticated path.
#[cfg(test)]
impl Default for TrustPolicy {
    fn default() -> Self {
        Self::Tofu(TofuStore::new())
    }
}

/// A TOFU pin store that is shared by clones and can be persisted as text.
///
/// Cloning a store shares one underlying pin instead of copying it, so the
/// caller that handed a store to a [`crate::session::Session`] still observes
/// the pin the session accepted (no split-brain). Persistence is deliberately
/// dependency-free text: [`Self::to_persisted`] emits 64 lowercase hex digits,
/// and the platform settings layer stores that text under
/// `[net] known_host.<server>`. [`Self::from_persisted`] is strict: a corrupt
/// pin is an error, never a silent fall back to first-use trust.
///
/// A mismatch is always an error and never overwrites the stored key. First
/// use is decided atomically ([`Self::check_and_store`]), so concurrent
/// sessions cannot both pin different keys.
#[derive(Clone, Default)]
pub struct TofuStore {
    trusted: Arc<Mutex<Option<[u8; 32]>>>,
}

impl fmt::Debug for TofuStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The identity key is public handshake material, so showing it is safe.
        f.debug_struct("TofuStore")
            .field("trusted", &self.trusted())
            .finish()
    }
}

impl PartialEq for TofuStore {
    fn eq(&self, other: &Self) -> bool {
        self.trusted() == other.trusted()
    }
}

impl Eq for TofuStore {}

impl TofuStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that already trusts `key` (for loading a persisted pin).
    pub fn with_pin(key: [u8; 32]) -> Self {
        let store = Self::new();
        *store.pin() = Some(key);
        store
    }

    fn pin(&self) -> MutexGuard<'_, Option<[u8; 32]>> {
        // A panic while holding the lock cannot leave a half-written pin
        // (only one assignment happens under it), so recover the value.
        self.trusted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The stored identity key, if any.
    pub fn trusted(&self) -> Option<[u8; 32]> {
        *self.pin()
    }

    /// Checks `key` against the store.
    ///
    /// Returns `Ok(true)` when the caller must store `key` after the signature
    /// verified, `Ok(false)` when it already matches, and an error on mismatch.
    pub fn check(&self, key: &[u8; 32]) -> Result<bool, HandshakeError> {
        match *self.pin() {
            Some(existing) if existing != *key => Err(HandshakeError::PinnedKeyMismatch),
            Some(_) => Ok(false),
            None => Ok(true),
        }
    }

    /// Stores `key` if the store is empty. Never overwrites.
    ///
    /// This is not an atomic first-use decision: two concurrent sessions can
    /// both observe an empty store and only one of them stores. Prefer
    /// [`Self::check_and_store`], which reports the loser instead of silently
    /// no-op'ing.
    pub fn store(&mut self, key: [u8; 32]) {
        let mut pin = self.pin();
        if pin.is_none() {
            *pin = Some(key);
        }
    }

    /// Atomically checks `key` and pins it on first use.
    ///
    /// The check and the store happen under one lock, so at most one key can
    /// ever be pinned:
    ///
    /// - `Ok(true)`: the store was empty and this call pinned `key`.
    /// - `Ok(false)`: `key` is already the pinned key.
    /// - `Err(HandshakeError::PinnedKeyMismatch)`: another key is pinned, or a
    ///   concurrent first-use session pinned one first. The caller must abort
    ///   the handshake instead of continuing with its own key.
    pub fn check_and_store(&self, key: [u8; 32]) -> Result<bool, HandshakeError> {
        let mut pin = self.pin();
        match *pin {
            Some(existing) if existing != key => Err(HandshakeError::PinnedKeyMismatch),
            Some(_) => Ok(false),
            None => {
                *pin = Some(key);
                Ok(true)
            }
        }
    }

    /// Persisted form: the pin as 64 lowercase hex digits, or an empty string
    /// when nothing is pinned yet.
    pub fn to_persisted(&self) -> String {
        match self.trusted() {
            Some(key) => key.iter().map(|byte| format!("{byte:02x}")).collect(),
            None => String::new(),
        }
    }

    /// Parses the form produced by [`Self::to_persisted`].
    ///
    /// Empty/whitespace-only text is an unpinned store (first use). Exactly 64
    /// hex digits are trusted. Anything else is [`TofuStoreError::InvalidPin`]:
    /// a truncated or corrupt pin must fail closed, not downgrade to TOFU.
    pub fn from_persisted(text: &str) -> Result<Self, TofuStoreError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::new());
        }
        parse_pin_hex(text)
            .map(Self::with_pin)
            .ok_or(TofuStoreError::InvalidPin)
    }
}

/// Why persisted pin text was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TofuStoreError {
    /// The stored pin was not 64 hex digits (or was otherwise malformed).
    InvalidPin,
}

impl fmt::Display for TofuStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPin => f.write_str("invalid stored server pin"),
        }
    }
}

impl std::error::Error for TofuStoreError {}

/// Strictly decodes exactly 64 hex digits into a 32-byte pin.
fn parse_pin_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut pin = [0u8; 32];
    for (slot, pair) in pin.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        *slot = (high * 16 + low) as u8;
    }
    Some(pin)
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// First transcript stage: protocol version, suites and roles.
///
/// `version` is the wire version the handshake actually speaks, not always
/// [`PROTOCOL_VERSION`]: the legacy path binds
/// [`LEGACY_PROTOCOL_VERSION`] so a pre-cookie peer derives the same
/// transcript it always did.
pub fn transcript_t0(version: u16, auth_suite: u8, cipher_suite: u8) -> [u8; 32] {
    digest(&[
        AUTH_DOMAIN,
        &version.to_le_bytes(),
        &[auth_suite, cipher_suite, ROLE_INITIATOR, ROLE_RESPONDER],
    ])
}

/// Narrows a public key to the fixed-width transcript field.
///
/// The transcript functions only accept 32-byte arrays, so a key exchange that
/// produces or admits a key of any other width is rejected here instead of
/// being hashed into an ambiguous concatenation.
pub(crate) fn transcript_key(public: &[u8]) -> Option<&[u8; 32]> {
    public.try_into().ok()
}

/// Second transcript stage, after HELLO: binds the client ephemeral key and
/// its independent nonce.
///
/// All three fields are fixed-width 32-byte arrays. Concatenating fixed-width
/// fields is injective: the preimage parses as 32-byte `t0`, then 32-byte
/// `e_client`, then 32-byte `n_client`, so distinct field tuples can never
/// produce the same input. A variable-length key would let a different
/// `(key, nonce)` split hash identically, which is why the session rejects keys
/// that are not exactly 32 bytes before calling this.
pub fn transcript_t1(t0: &[u8; 32], e_client: &[u8; 32], n_client: &[u8; 32]) -> [u8; 32] {
    digest(&[t0, e_client, n_client])
}

/// Third transcript stage, after WELCOME: binds the server ephemeral key, its
/// independent nonce and the server identity key.
///
/// Like [`transcript_t1`], every field is fixed-width (32 bytes), so the
/// concatenation is unambiguous by construction.
pub fn transcript_t2(
    t1: &[u8; 32],
    e_server: &[u8; 32],
    n_server: &[u8; 32],
    server_identity_pk: &[u8; 32],
) -> [u8; 32] {
    digest(&[t1, e_server, n_server, server_identity_pk])
}

/// Session id derived from the final transcript: a 32-bit routing label.
///
/// The id is **not a credential** and proves nothing by itself. It is public
/// (clear in WELCOME and in every sealed frame header), and what authenticates
/// a peer is the AEAD key bound to `T2` plus the client's [`TrustPolicy`]
/// decision on the server identity. The id only tells the receiver which
/// session a message belongs to; the frame is accepted only if it also opens
/// under that session's key, and the id is part of the AEAD associated data,
/// so a frame cannot be moved to a session with a different id.
///
/// The map is `0 -> 1` because 0 is the "no session" sentinel
/// ([`crate::session::Session::session_id`]), so the derivation never yields
/// 0; every other value is reachable. Two handshakes can still derive the
/// same id; [`crate::session::SessionTable`] admission refuses the collision
/// and never replaces the incumbent.
pub fn derive_session_id(t2: &[u8; 32]) -> u32 {
    let bytes = digest(&[SESSION_ID_DOMAIN, t2]);
    map_session_id(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Reserves 0 as the "no session" sentinel: the only remapped value.
fn map_session_id(id: u32) -> u32 {
    if id == 0 {
        1
    } else {
        id
    }
}

/// HKDF info for the v2 session key: label plus both suite ids.
pub fn session_key_info(auth_suite: u8, cipher_suite: u8) -> Vec<u8> {
    let mut info = Vec::with_capacity(SESSION_KEY_LABEL.len() + 2);
    info.extend_from_slice(SESSION_KEY_LABEL);
    info.push(auth_suite);
    info.push(cipher_suite);
    info
}

/// Message the server identity signs to authenticate a WELCOME.
pub fn welcome_signature_message(t2: &[u8; 32]) -> [u8; 32] {
    digest(&[WELCOME_SIGNATURE_DOMAIN, t2])
}

/// Role-labelled CONFIRM / CONFIRM_ACK body.
///
/// The body proves agreement on the whole transcript, not merely possession of
/// the derived key, and the distinct labels stop reflection between roles.
pub fn confirm_body(t2: &[u8; 32], session_id: u32, role: ConfirmRole) -> [u8; 32] {
    digest(&[role.domain(), t2, &session_id.to_le_bytes()])
}

#[cfg(test)]
pub(crate) mod test_identity {
    use super::*;
    use crate::crypto::Identity;

    /// Deterministic, INSECURE test signer.
    ///
    /// It is `#[cfg(test)]`-only, so no non-test build can construct it. The
    /// stand-in signature is a public-key-labelled hash: anyone who knows the
    /// public key can produce it. It still distinguishes signers, which is what
    /// the rejection tests need.
    #[derive(Debug, Clone)]
    pub(crate) struct TestIdentity {
        seed: u8,
    }

    impl TestIdentity {
        pub(crate) fn new(seed: u8) -> Self {
            Self { seed }
        }

        pub(crate) fn public_key_bytes(&self) -> [u8; 32] {
            test_public_key(self.seed)
        }
    }

    pub(crate) fn test_public_key(seed: u8) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"ferge-test-identity-v1");
        hasher.update([seed]);
        hasher.finalize().into()
    }

    pub(crate) fn test_signature(public_key: &[u8; 32], message: &[u8]) -> [u8; 64] {
        let mut signature = [0u8; 64];
        let mut first = Sha256::new();
        first.update(b"ferge-test-signature-v1");
        first.update(public_key);
        first.update(message);
        let first = first.finalize();
        signature[..32].copy_from_slice(&first);
        let mut second = Sha256::new();
        second.update(b"ferge-test-signature-v1-second");
        second.update(public_key);
        second.update(message);
        second.update(first);
        signature[32..].copy_from_slice(&second.finalize());
        signature
    }

    impl Identity for TestIdentity {
        fn public_key(&self) -> [u8; 32] {
            self.public_key_bytes()
        }

        fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
            Some(test_signature(&self.public_key_bytes(), message))
        }

        fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
            test_signature(public_key, message) == *signature
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    const E_CLIENT: [u8; 32] = [0x11; 32];
    const N_CLIENT: [u8; 32] = [0x22; 32];
    const E_SERVER: [u8; 32] = [0x33; 32];
    const N_SERVER: [u8; 32] = [0x44; 32];
    const IDENTITY: [u8; 32] = [0x55; 32];

    fn staged() -> ([u8; 32], [u8; 32], [u8; 32]) {
        let t0 = transcript_t0(
            PROTOCOL_VERSION,
            AUTH_SUITE_ED25519_PINNED,
            CIPHER_SUITE_CHACHA20POLY1305,
        );
        let t1 = transcript_t1(&t0, &E_CLIENT, &N_CLIENT);
        let t2 = transcript_t2(&t1, &E_SERVER, &N_SERVER, &IDENTITY);
        (t0, t1, t2)
    }

    /// Golden vectors: fixed inputs pin the exact field order and domain
    /// labels. Any reordering or relabelling breaks this loudly.
    #[test]
    fn golden_transcript_vectors() {
        // Re-generated when `PROTOCOL_VERSION` moved 3 -> 4 (#4, transport
        // header authentication): the version is a T0 field, so every later
        // digest moves with it. The legacy v2 vector below is unchanged, which
        // is the check that only the current-version branch moved.
        let (t0, t1, t2) = staged();
        assert_eq!(
            hex(&t0),
            "ce8ddf1528321d52aa88464b265808144e089832682a7afc509ee74df71d41f9"
        );
        // The legacy wire version keeps the pre-cookie v2 transcript exactly.
        assert_eq!(
            hex(&transcript_t0(
                LEGACY_PROTOCOL_VERSION,
                AUTH_SUITE_ED25519_PINNED,
                CIPHER_SUITE_CHACHA20POLY1305
            )),
            "c26dffcda277f634b1a779fff22585e2d7b777d0068ee4f7ff63b774a8357016"
        );
        assert_eq!(
            hex(&t1),
            "81657dc250ad316074c67d25cd8e5b9a560dc613dda00842f8f15850257f35d7"
        );
        assert_eq!(
            hex(&t2),
            "a286fa606ae2483bb6dd803f922bf34df582edbdab914eb97176e4a17e1af601"
        );
        assert_eq!(derive_session_id(&t2), 921_647_855);
        assert_eq!(
            hex(&welcome_signature_message(&t2)),
            "540ca00010ea7fb8f6a2623a579cffd68cd793b8d7bcf30c4ea21177bcdd5525"
        );
        assert_eq!(
            hex(&confirm_body(&t2, 0x0102_0304, ConfirmRole::Client)),
            "daeafab6d55368c6253039bd2c6d1b322a5c4694f75057cc09c2b1d01a3a0536"
        );
        assert_eq!(
            hex(&confirm_body(&t2, 0x0102_0304, ConfirmRole::Server)),
            "ec2cbca602c828570360f7d397d4cee8507afce0d6c7b5af532b71bafa47a3f6"
        );
    }

    #[test]
    fn every_transcript_field_changes_the_digest() {
        let (t0, t1, t2) = staged();

        assert_ne!(
            t0,
            transcript_t0(
                PROTOCOL_VERSION,
                AUTH_SUITE_ED25519_PINNED,
                CIPHER_SUITE_CHACHA20POLY1305 + 1
            )
        );
        assert_ne!(
            t0,
            transcript_t0(
                PROTOCOL_VERSION,
                AUTH_SUITE_ED25519_PINNED + 1,
                CIPHER_SUITE_CHACHA20POLY1305
            )
        );
        // The wire version is bound too, so the legacy transcript is distinct.
        assert_ne!(
            t0,
            transcript_t0(
                LEGACY_PROTOCOL_VERSION,
                AUTH_SUITE_ED25519_PINNED,
                CIPHER_SUITE_CHACHA20POLY1305
            )
        );

        let mut other = E_CLIENT;
        other[0] ^= 1;
        assert_ne!(t1, transcript_t1(&t0, &other, &N_CLIENT));
        let mut other = N_CLIENT;
        other[0] ^= 1;
        assert_ne!(t1, transcript_t1(&t0, &E_CLIENT, &other));

        let mut other = E_SERVER;
        other[0] ^= 1;
        assert_ne!(t2, transcript_t2(&t1, &other, &N_SERVER, &IDENTITY));
        let mut other = N_SERVER;
        other[0] ^= 1;
        assert_ne!(t2, transcript_t2(&t1, &E_SERVER, &other, &IDENTITY));
        let mut other = IDENTITY;
        other[0] ^= 1;
        assert_ne!(t2, transcript_t2(&t1, &E_SERVER, &N_SERVER, &other));
    }

    #[test]
    fn confirm_bodies_are_role_labelled() {
        let (_, _, t2) = staged();
        let id = derive_session_id(&t2);
        assert_ne!(
            confirm_body(&t2, id, ConfirmRole::Client),
            confirm_body(&t2, id, ConfirmRole::Server)
        );
        assert_ne!(
            confirm_body(&t2, id, ConfirmRole::Client),
            confirm_body(&t2, id.wrapping_add(1), ConfirmRole::Client)
        );
    }

    /// The session id is a routing label with a reserved zero, so the `0 -> 1`
    /// map is pinned on its own (grinding a SHA-256 prefix that extracts to 0
    /// is not practical) and the derivation is pinned never to yield the
    /// "no session" sentinel over a table of transcripts, including all-zero
    /// T2.
    #[test]
    fn session_id_derivation_never_yields_zero() {
        // The map step: only 0 is remapped, to 1.
        assert_eq!(map_session_id(0), 1);
        assert_eq!(map_session_id(1), 1);
        for id in [2u32, 0x0102_0304, u32::MAX] {
            assert_eq!(map_session_id(id), id, "only 0 may be remapped");
        }

        let (_, _, golden) = staged();
        let inputs = [
            [0u8; 32],
            [0xFF; 32],
            golden,
            std::array::from_fn(|i| i as u8),
            std::array::from_fn(|i| (255 - i) as u8),
        ];
        for t2 in inputs {
            let id = derive_session_id(&t2);
            assert_ne!(id, 0, "T2 {t2:02x?} derived the reserved no-session id");
            // The id is exactly the mapped 4-byte extraction, nothing else.
            let bytes = digest(&[SESSION_ID_DOMAIN, &t2]);
            let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            assert_eq!(id, map_session_id(raw));
        }
    }

    #[test]
    fn tofu_store_never_overwrites_a_mismatch() {
        let mut store = TofuStore::new();
        assert_eq!(store.trusted(), None);
        assert_eq!(store.check(&IDENTITY), Ok(true));
        store.store(IDENTITY);
        assert_eq!(store.trusted(), Some(IDENTITY));

        assert_eq!(store.check(&IDENTITY), Ok(false));
        let mut other = IDENTITY;
        other[0] ^= 1;
        assert_eq!(store.check(&other), Err(HandshakeError::PinnedKeyMismatch));
        // A rejected key must not replace the stored one.
        store.store(other);
        assert_eq!(store.trusted(), Some(IDENTITY));
    }

    #[test]
    fn trust_policy_defaults_to_tofu() {
        assert!(matches!(TrustPolicy::default(), TrustPolicy::Tofu(_)));
    }

    #[test]
    fn ephemeral_is_the_only_unauthenticated_policy() {
        assert!(TrustPolicy::Ephemeral.is_unauthenticated());
        assert!(!TrustPolicy::Pinned(IDENTITY).is_unauthenticated());
        assert!(!TrustPolicy::Tofu(TofuStore::new()).is_unauthenticated());
        // The test-only default is first-use trust, never the unauthenticated
        // policy: no production path can silently downgrade by defaulting.
        let default = TrustPolicy::default();
        assert!(!default.is_unauthenticated());
        assert!(matches!(default, TrustPolicy::Tofu(_)));
    }

    #[test]
    fn variable_length_keys_are_rejected_by_the_transcript_boundary() {
        assert!(transcript_key(&E_CLIENT).is_some());
        for len in [0usize, 1, 31, 33, 64] {
            assert!(
                transcript_key(&vec![0xAA; len]).is_none(),
                "a {len}-byte key must not be bound into the fixed-width transcript"
            );
        }
    }

    #[test]
    fn tofu_pin_round_trips_through_its_persisted_form() {
        let mut store = TofuStore::new();
        assert_eq!(store.to_persisted(), "");
        assert_eq!(store.check(&IDENTITY), Ok(true));
        store.store(IDENTITY);

        let text = store.to_persisted();
        assert_eq!(text.len(), 64);
        assert!(text.chars().all(|c| c.is_ascii_hexdigit()));

        let loaded = TofuStore::from_persisted(&text).unwrap();
        assert_eq!(loaded.trusted(), Some(IDENTITY));
        // The loaded pin is enforced, not merely displayed.
        assert_eq!(loaded.check(&IDENTITY), Ok(false));
        let mut other = IDENTITY;
        other[0] ^= 1;
        assert_eq!(loaded.check(&other), Err(HandshakeError::PinnedKeyMismatch));

        // Empty text is first use, never a pin.
        assert_eq!(TofuStore::from_persisted("  \n").unwrap().trusted(), None);
    }

    #[test]
    fn corrupt_persisted_pins_fail_closed_instead_of_downgrading_to_tofu() {
        let short = "0".repeat(63);
        let long = "0".repeat(65);
        // A valid prefix followed by junk must not be truncated into a pin.
        let junk = format!("{}junk", "11".repeat(31));
        for text in [
            "zz",
            "not-a-pin",
            // Right alphabet, wrong length.
            "ab",
            short.as_str(),
            long.as_str(),
            junk.as_str(),
        ] {
            assert_eq!(
                TofuStore::from_persisted(text),
                Err(TofuStoreError::InvalidPin),
                "{text:?} must be rejected, not treated as first use"
            );
        }
    }

    #[test]
    fn cloned_tofu_stores_share_one_pin() {
        let caller = TofuStore::new();
        let mut in_session = caller.clone();
        in_session.store(IDENTITY);
        assert_eq!(
            caller.trusted(),
            Some(IDENTITY),
            "a clone must not diverge from the caller's store"
        );
        assert_eq!(caller, in_session);
    }

    #[test]
    fn losing_a_first_use_race_is_an_error_not_a_silent_no_op() {
        let store = TofuStore::new();
        let mut first = IDENTITY;
        first[0] = 1;
        let mut second = IDENTITY;
        second[0] = 2;

        // Both sessions observe the empty store before either stores: the
        // exact interleaving that made the old check()+store() pair unsafe.
        assert_eq!(store.check(&first), Ok(true));
        assert_eq!(store.check(&second), Ok(true));

        // The second wins...
        assert_eq!(store.check_and_store(second), Ok(true));
        // ...and the first is told it lost instead of silently no-op'ing.
        assert_eq!(
            store.check_and_store(first),
            Err(HandshakeError::PinnedKeyMismatch)
        );
        assert_eq!(store.trusted(), Some(second));

        // The winner keeps working; nothing was overwritten.
        assert_eq!(store.check_and_store(second), Ok(false));
        assert_eq!(store.trusted(), Some(second));
    }

    #[test]
    fn concurrent_first_use_pins_exactly_one_key() {
        use std::sync::Barrier;

        for round in 0..64 {
            let store = TofuStore::new();
            let barrier = Arc::new(Barrier::new(2));
            let handles: Vec<_> = (0..2u8)
                .map(|i| {
                    let store = store.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        let mut key = [0u8; 32];
                        key[0] = i + 1;
                        barrier.wait();
                        (key, store.check_and_store(key))
                    })
                })
                .collect();
            let results: Vec<_> = handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect();

            let mut winners = 0;
            let mut losers = 0;
            for (_, result) in &results {
                match result {
                    Ok(true) => winners += 1,
                    Ok(false) => panic!("round {round}: a first-use race reported an existing pin"),
                    Err(HandshakeError::PinnedKeyMismatch) => losers += 1,
                    Err(other) => panic!("round {round}: unexpected {other:?}"),
                }
            }
            assert_eq!((winners, losers), (1, 1), "round {round}: {results:?}");
            let winner = results
                .iter()
                .find_map(|(key, result)| matches!(result, Ok(true)).then_some(*key))
                .unwrap();
            assert_eq!(store.trusted(), Some(winner));
        }
    }

    /// First `Send` output, i.e. the message that goes on the wire.
    fn sent(outputs: Vec<crate::session::SessionOutput>) -> Option<Vec<u8>> {
        use crate::session::SessionOutput;
        outputs.into_iter().find_map(|output| match output {
            SessionOutput::Send(message) => Some(message),
            _ => None,
        })
    }

    #[test]
    fn pinned_policy_matches_the_production_identity_key() {
        use crate::rustcrypto::Ed25519Identity;

        let identity = Ed25519Identity::from_seed([3; 32]);
        assert_eq!(
            TrustPolicy::pinned_to(&identity),
            TrustPolicy::Pinned(identity.verifying_key())
        );
        assert!(!TrustPolicy::pinned_to(&identity).is_unauthenticated());
    }

    /// NET-AUTH-F1: the production Ed25519 identity drives a real authenticated
    /// handshake under a pinned policy, and the established session carries
    /// data.
    #[test]
    fn production_ed25519_identity_completes_a_pinned_handshake() {
        use std::sync::Arc;

        use crate::rustcrypto::Ed25519Identity;
        use crate::secure::{AuthenticatedTrust, SecureSession};
        use crate::session::{SessionConfig, SessionOutput};

        let now = 0.0;
        let config = SessionConfig::default();
        let server_identity = Ed25519Identity::from_seed([0x42; 32]);
        let server_public = server_identity.verifying_key();
        let verifier = Ed25519Identity::from_public_key(server_public).expect("valid key");

        let mut client = SecureSession::client_secure(
            config,
            AuthenticatedTrust::Pinned(server_public),
            Arc::new(verifier),
        );
        // Single HELLO/WELCOME round trip: drive the pre-cookie mode (the
        // enforced HELLO cookie challenge has its own tests in `session`).
        let mut server =
            SecureSession::server_secure(config, Arc::new(server_identity)).without_hello_cookie();

        let hello = client.start(now).pop().expect("hello");
        let welcome = sent(server.receive(&hello, now)).expect("welcome");
        let confirm = sent(client.receive(&welcome, now)).expect("confirm");
        let outputs = server.receive(&confirm, now);
        assert!(outputs.contains(&SessionOutput::Established));
        let ack = sent(outputs).expect("confirm ack");
        assert!(client
            .receive(&ack, now)
            .contains(&SessionOutput::Established));
        assert_eq!(client.session_id(), server.session_id());

        let sealed = client.seal(b"ed25519 pinned", now).expect("sealed");
        assert!(server
            .receive(&sealed, now)
            .contains(&SessionOutput::Payload(b"ed25519 pinned".to_vec())));
    }

    /// The production identity is subject to the same pin semantics as the
    /// test double: a different pinned key fails closed before any key use.
    #[test]
    fn production_ed25519_identity_is_rejected_under_a_wrong_pin() {
        use std::sync::Arc;

        use crate::rustcrypto::Ed25519Identity;
        use crate::secure::{AuthenticatedTrust, SecureSession};
        use crate::session::{SessionConfig, SessionOutput};

        let now = 0.0;
        let config = SessionConfig::default();
        let wrong_pin = Ed25519Identity::from_seed([0x99; 32]).verifying_key();
        let verifier = Ed25519Identity::from_public_key(wrong_pin).expect("valid key");
        let mut client = SecureSession::client_secure(
            config,
            AuthenticatedTrust::Pinned(wrong_pin),
            Arc::new(verifier),
        );
        // Single HELLO/WELCOME round trip: drive the pre-cookie mode (the
        // enforced HELLO cookie challenge has its own tests in `session`).
        let mut server =
            SecureSession::server_secure(config, Arc::new(Ed25519Identity::from_seed([0x42; 32])))
                .without_hello_cookie();

        let hello = client.start(now).pop().expect("hello");
        let welcome = sent(server.receive(&hello, now)).expect("welcome");
        let outputs = client.receive(&welcome, now);
        assert!(
            outputs.contains(&SessionOutput::Failed(HandshakeError::PinnedKeyMismatch)),
            "a wrong pin must fail closed: {outputs:?}"
        );
        assert!(!client.is_established());
    }
}
