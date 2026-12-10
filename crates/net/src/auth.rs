//! Version-2 handshake authentication: staged transcript, trust policy and
//! typed handshake errors.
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
//! T1 = SHA256(T0 ‖ e_client ‖ n_client)
//! T2 = SHA256(T1 ‖ e_server ‖ n_server ‖ server_identity_pk)
//! ```

use std::fmt;

use sha2::{Digest, Sha256};

/// Handshake protocol version. Version 1 is unauthenticated and is never
/// accepted by a version-2 endpoint.
pub const PROTOCOL_VERSION: u16 = 2;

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
    /// The peer announced a protocol version other than 2.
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
    /// The peer ephemeral key was malformed or non-contributory.
    InvalidPeerPublicKey,
    /// A local cryptographic operation (key generation or sealing) failed.
    CryptoFailure,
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
            Self::InvalidPeerPublicKey => "invalid peer public key",
            Self::CryptoFailure => "local cryptographic operation failed",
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
/// fails. [`TrustPolicy::Ephemeral`] is an explicit opt-in to unauthenticated
/// encryption and must be labelled as such by its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustPolicy {
    /// Only this exact server identity key is accepted.
    Pinned([u8; 32]),
    /// Trust on first use: the first key is stored, later ones must match.
    Tofu(TofuStore),
    /// Accept any correctly-signed identity. Explicitly unauthenticated.
    Ephemeral,
}

impl Default for TrustPolicy {
    fn default() -> Self {
        Self::Tofu(TofuStore::new())
    }
}

/// In-memory TOFU pin storage.
///
/// Persistent format and location are a human decision (D3). This type keeps
/// the mandatory guarantee instead: a mismatch is an error and never
/// overwrites the stored key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TofuStore {
    trusted: Option<[u8; 32]>,
}

impl TofuStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored identity key, if any.
    pub fn trusted(&self) -> Option<[u8; 32]> {
        self.trusted
    }

    /// Checks `key` against the store.
    ///
    /// Returns `Ok(true)` when the caller must store `key` after the signature
    /// verified, `Ok(false)` when it already matches, and an error on mismatch.
    pub fn check(&self, key: &[u8; 32]) -> Result<bool, HandshakeError> {
        match self.trusted {
            Some(existing) if existing != *key => Err(HandshakeError::PinnedKeyMismatch),
            Some(_) => Ok(false),
            None => Ok(true),
        }
    }

    /// Stores `key` if the store is empty. Never overwrites.
    pub fn store(&mut self, key: [u8; 32]) {
        if self.trusted.is_none() {
            self.trusted = Some(key);
        }
    }
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// First transcript stage: protocol version, suites and roles.
pub fn transcript_t0(auth_suite: u8, cipher_suite: u8) -> [u8; 32] {
    digest(&[
        AUTH_DOMAIN,
        &PROTOCOL_VERSION.to_le_bytes(),
        &[auth_suite, cipher_suite, ROLE_INITIATOR, ROLE_RESPONDER],
    ])
}

/// Second transcript stage, after HELLO: binds the client ephemeral key and
/// its independent nonce.
pub fn transcript_t1(t0: &[u8; 32], e_client: &[u8], n_client: &[u8; 32]) -> [u8; 32] {
    digest(&[t0, e_client, n_client])
}

/// Third transcript stage, after WELCOME: binds the server ephemeral key, its
/// independent nonce and the server identity key.
pub fn transcript_t2(
    t1: &[u8; 32],
    e_server: &[u8],
    n_server: &[u8; 32],
    server_identity_pk: &[u8; 32],
) -> [u8; 32] {
    digest(&[t1, e_server, n_server, server_identity_pk])
}

/// Session id derived from the final transcript. Never zero.
pub fn derive_session_id(t2: &[u8; 32]) -> u32 {
    let bytes = digest(&[SESSION_ID_DOMAIN, t2]);
    let id = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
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
        let t0 = transcript_t0(AUTH_SUITE_ED25519_PINNED, CIPHER_SUITE_CHACHA20POLY1305);
        let t1 = transcript_t1(&t0, &E_CLIENT, &N_CLIENT);
        let t2 = transcript_t2(&t1, &E_SERVER, &N_SERVER, &IDENTITY);
        (t0, t1, t2)
    }

    /// Golden vectors: fixed inputs pin the exact field order and domain
    /// labels. Any reordering or relabelling breaks this loudly.
    #[test]
    fn golden_transcript_vectors() {
        let (t0, t1, t2) = staged();
        assert_eq!(
            hex(&t0),
            "c26dffcda277f634b1a779fff22585e2d7b777d0068ee4f7ff63b774a8357016"
        );
        assert_eq!(
            hex(&t1),
            "d5657f3218e4a266474cb9d1f5110a911a4bf8a2e6236b566167067c5ba84447"
        );
        assert_eq!(
            hex(&t2),
            "30c47e738c3bf9ceb7ef8520062d78d9d941d3634d3b93e3dcec20338c2950cd"
        );
        assert_eq!(derive_session_id(&t2), 2_707_545_218);
        assert_eq!(
            hex(&welcome_signature_message(&t2)),
            "bad71d39fa9899e06784f99c23c201ef8824936ccb8534cd2a876c02152f02c5"
        );
        assert_eq!(
            hex(&confirm_body(&t2, 0x0102_0304, ConfirmRole::Client)),
            "ae92de19d737c043b6277f9e2a603d3c1bd53ada22b6ac072b9045ff8e3b8cea"
        );
        assert_eq!(
            hex(&confirm_body(&t2, 0x0102_0304, ConfirmRole::Server)),
            "c5388dd111b8660d7300e23229cabe9b0a1aa585595580516699f2c85376db42"
        );
    }

    #[test]
    fn every_transcript_field_changes_the_digest() {
        let (t0, t1, t2) = staged();

        assert_ne!(
            t0,
            transcript_t0(AUTH_SUITE_ED25519_PINNED, CIPHER_SUITE_CHACHA20POLY1305 + 1)
        );
        assert_ne!(
            t0,
            transcript_t0(AUTH_SUITE_ED25519_PINNED + 1, CIPHER_SUITE_CHACHA20POLY1305)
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
}
