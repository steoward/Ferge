//! Production [`Aead`], [`KeyExchange`] and [`Identity`] backed by vetted
//! RustCrypto crates.
//!
//! - AEAD: ChaCha20-Poly1305 ([`chacha20poly1305`])
//! - Key derivation: HKDF-SHA256 ([`hkdf`] + [`sha2`])
//! - Key exchange: X25519 ([`x25519_dalek`])
//! - Identity: Ed25519 ([`ed25519_dalek`])
//!
//! Nothing here is hand-rolled: the primitives come from the RustCrypto
//! ecosystem and this module only wires them into the engine traits.

use std::fmt;

use chacha20poly1305::aead::{Aead as RustCryptoAead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto::{Aead, Identity, KeyExchange, NONCE_LEN};

/// Length of an AEAD key produced by HKDF-SHA256.
pub const KEY_LEN: usize = 32;

/// Length of an X25519 public key (and shared secret).
pub const PUBLIC_KEY_LEN: usize = 32;

/// ChaCha20-Poly1305 with HKDF-SHA256 key derivation.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChaCha20Poly1305Aead;

impl ChaCha20Poly1305Aead {
    pub fn new() -> Self {
        Self
    }
}

impl Aead for ChaCha20Poly1305Aead {
    fn derive_key(&self, shared_secret: &[u8], salt: &[u8], info: &[u8]) -> Option<Vec<u8>> {
        // An empty IKM (failed or low-order key exchange) must never yield a
        // key: HKDF would happily expand it into a predictable one.
        if shared_secret.is_empty() {
            return None;
        }
        let hkdf = Hkdf::<Sha256>::new(Some(salt), shared_secret);
        let mut key = vec![0u8; KEY_LEN];
        // 32 bytes is always a valid HKDF-SHA256 output length.
        hkdf.expand(info, &mut key).ok()?;
        Some(key)
    }

    fn seal(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Vec<u8> {
        // Fallible wrapper: a wrong key length or an oversized input must fail
        // the frame, not panic the process. An empty ciphertext is the failure
        // sentinel (a successful seal always carries a 16-byte tag).
        let Ok(cipher) = ChaCha20Poly1305::new_from_slice(key) else {
            return Vec::new();
        };
        cipher
            .encrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .unwrap_or_default()
    }

    fn open(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Option<Vec<u8>> {
        let cipher = ChaCha20Poly1305::new_from_slice(key).ok()?;
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .ok()
    }
}

/// X25519 Diffie-Hellman key exchange.
///
/// [`KeyExchange::generate`] must be called before
/// [`KeyExchange::shared_secret`]. Invalid peer keys (wrong length or
/// low-order points yielding an all-zero secret) return `None`, which callers
/// must treat as a failed handshake.
///
/// X25519 keys are always exactly [`PUBLIC_KEY_LEN`] bytes, which
/// [`KeyExchange::public_key_len`] declares. The handshake transcript
/// concatenates keys with fixed-width nonces and identity keys without length
/// prefixes, so this fixed declaration is what keeps the concatenation
/// unambiguous; a peer key of any other length is rejected before hashing.
#[derive(Default)]
pub struct X25519KeyExchange {
    secret: Option<StaticSecret>,
    public: Option<PublicKey>,
}

impl Clone for X25519KeyExchange {
    fn clone(&self) -> Self {
        // A clone is a fresh template for a new session: never duplicate live
        // private material. `SessionTable` only ever clones a template that
        // holds no secret; a generated exchange must not be copied.
        Self {
            secret: None,
            public: self.public,
        }
    }
}

impl Drop for X25519KeyExchange {
    fn drop(&mut self) {
        // `StaticSecret` zeroizes on drop (x25519-dalek's zeroize feature is
        // enabled by default); releasing it here makes that happen promptly.
        self.secret = None;
    }
}

impl X25519KeyExchange {
    pub fn new() -> Self {
        Self::default()
    }

    /// Public key of the most recent [`KeyExchange::generate`] call.
    pub fn public_key(&self) -> Option<[u8; PUBLIC_KEY_LEN]> {
        self.public.map(|key| *key.as_bytes())
    }

    /// Whether the ephemeral private key is still held. Forward secrecy
    /// requires this to be `false` after the session key was derived.
    pub fn retains_secret(&self) -> bool {
        self.secret.is_some()
    }
}

impl fmt::Debug for X25519KeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print secret key material.
        f.debug_struct("X25519KeyExchange")
            .field("generated", &self.secret.is_some())
            .finish()
    }
}

impl KeyExchange for X25519KeyExchange {
    fn generate(&mut self) -> Vec<u8> {
        let mut bytes = [0u8; PUBLIC_KEY_LEN];
        // Fallible wrapper: OS randomness failure must fail the handshake, not
        // panic. An empty public key is the failure sentinel (a real X25519
        // public key is always 32 bytes); callers check for it.
        if getrandom::getrandom(&mut bytes).is_err() {
            self.secret = None;
            self.public = None;
            return Vec::new();
        }
        // Move the raw bytes into the secret (`take` leaves the local array
        // zeroed) so no un-erased stack copy of the private key is left behind;
        // the `StaticSecret` itself zeroizes when it is dropped.
        let secret = StaticSecret::from(std::mem::take(&mut bytes));
        let public = PublicKey::from(&secret);
        self.secret = Some(secret);
        self.public = Some(public);
        public.as_bytes().to_vec()
    }

    fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>> {
        let secret = self.secret.as_ref()?;
        let peer_bytes: [u8; PUBLIC_KEY_LEN] = peer_public.try_into().ok()?;
        let shared = secret.diffie_hellman(&PublicKey::from(peer_bytes));
        if shared.was_contributory() {
            Some(shared.as_bytes().to_vec())
        } else {
            // Low-order peer point: the secret would be all zeros.
            None
        }
    }

    fn public_key_len(&self) -> Option<usize> {
        Some(PUBLIC_KEY_LEN)
    }

    fn forget_secret(&mut self) {
        // Dropping the `StaticSecret` zeroizes it (x25519-dalek's `zeroize`
        // feature is enabled by its default features); the point is that the
        // secret does not outlive derivation.
        self.secret = None;
    }
}

/// Long-term Ed25519 signing identity (RFC 8032) backed by [`ed25519_dalek`].
///
/// This is the production implementation of [`Identity`]: the server signs the
/// WELCOME transcript message with it, and a client uses a verifier-only value
/// ([`Self::from_public_key`]) to check the signature after its
/// [`crate::auth::TrustPolicy`] accepted the presented key.
///
/// Secret handling follows [`X25519KeyExchange`]:
///
/// - [`Clone`] produces a *template* that keeps the public key but never copies
///   the secret. Sharing signing capability is `Arc`'s job, not `Clone`'s.
/// - [`Identity::sign`] returns `None` once the secret is gone
///   ([`Self::forget_secret`], or `Drop`), while verification keeps working.
/// - `Drop` releases the [`SigningKey`], whose own `Drop` zeroizes the secret
///   (the crate's `zeroize` feature is enabled).
pub struct Ed25519Identity {
    /// The secret half, absent in a verifier or after [`Self::forget_secret`].
    signing: Option<SigningKey>,
    /// The public half; safe to copy.
    verifying: VerifyingKey,
}

impl Ed25519Identity {
    /// Generates a fresh identity from OS randomness.
    ///
    /// Returns `None` when the OS randomness source fails: callers must abort
    /// instead of continuing with a predictable key.
    pub fn generate() -> Option<Self> {
        let mut seed = [0u8; 32];
        if getrandom::getrandom(&mut seed).is_err() {
            return None;
        }
        Some(Self::from_seed(seed))
    }

    /// Builds a signing identity from a 32-byte secret seed.
    ///
    /// Every 32-byte string is a valid Ed25519 seed. Custody of the seed is the
    /// caller's job (key file, HSM, ...): this constructor only wipes its own
    /// local copy after the signing key has taken it.
    pub fn from_seed(mut seed: [u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(&seed);
        seed.fill(0);
        Self {
            verifying: signing.verifying_key(),
            signing: Some(signing),
        }
    }

    /// Builds a verifier-only identity for `public`.
    ///
    /// Returns `None` when the bytes are not a valid Ed25519 public key: a
    /// client must reject an invalid identity key instead of trusting it.
    pub fn from_public_key(public: [u8; 32]) -> Option<Self> {
        VerifyingKey::from_bytes(&public)
            .ok()
            .map(|verifying| Self {
                signing: None,
                verifying,
            })
    }

    /// The public half, as transmitted in WELCOME.
    pub fn verifying_key(&self) -> [u8; 32] {
        self.verifying.to_bytes()
    }

    /// Whether the secret half is still held.
    pub fn retains_secret(&self) -> bool {
        self.signing.is_some()
    }

    /// Drops the secret half, keeping the public key usable for verification.
    pub fn forget_secret(&mut self) {
        self.signing = None;
    }
}

impl Clone for Ed25519Identity {
    fn clone(&self) -> Self {
        // A clone is a verifier template, never a second copy of the long-term
        // secret: `SessionTable` shares the signing capability through `Arc`.
        Self {
            signing: None,
            verifying: self.verifying,
        }
    }
}

impl Drop for Ed25519Identity {
    fn drop(&mut self) {
        // `SigningKey` zeroizes its secret on drop (the `zeroize` feature);
        // releasing it here makes that happen promptly.
        self.signing = None;
    }
}

impl fmt::Debug for Ed25519Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print secret key material.
        f.debug_struct("Ed25519Identity")
            .field("public_key", &self.verifying)
            .field("retains_secret", &self.signing.is_some())
            .finish()
    }
}

impl Identity for Ed25519Identity {
    fn public_key(&self) -> [u8; 32] {
        self.verifying.to_bytes()
    }

    fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
        let signing = self.signing.as_ref()?;
        Some(signing.sign(message).to_bytes())
    }

    fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
        // Verify under the *presented* key, never this value's own key: the
        // trust policy decides whether the presented key is acceptable, and
        // strict verification rejects weak keys and non-canonical signatures.
        let Ok(verifying) = VerifyingKey::from_bytes(public_key) else {
            return false;
        };
        verifying
            .verify_strict(message, &Signature::from_bytes(signature))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{Aead, Identity, KeyExchange, HANDSHAKE_NONCE_LEN, NONCE_LEN};
    use ed25519_dalek::SigningKey;

    const KEY: [u8; KEY_LEN] = [0x42; KEY_LEN];
    const NONCE: [u8; NONCE_LEN] = [7; NONCE_LEN];

    #[test]
    fn seal_open_roundtrip() {
        let aead = ChaCha20Poly1305Aead::new();
        let aad = b"packet header";
        let plaintext = b"entity snapshot: position=(1.0, 2.0, 3.0)";

        let sealed = aead.seal(&KEY, &NONCE, aad, plaintext);
        assert_ne!(sealed.as_slice(), plaintext.as_slice());
        assert_eq!(
            aead.open(&KEY, &NONCE, aad, &sealed).as_deref(),
            Some(plaintext.as_slice())
        );
    }

    #[test]
    fn open_rejects_tampered_ciphertext() {
        let aead = ChaCha20Poly1305Aead::new();
        let aad = b"packet header";
        let sealed = aead.seal(&KEY, &NONCE, aad, b"secret payload");

        for index in 0..sealed.len() {
            let mut tampered = sealed.clone();
            tampered[index] ^= 0x01;
            assert!(
                aead.open(&KEY, &NONCE, aad, &tampered).is_none(),
                "tampering at byte {index} was accepted"
            );
        }

        // Wrong associated data and wrong nonce are rejected too.
        assert!(aead.open(&KEY, &NONCE, b"other header", &sealed).is_none());
        let mut wrong_nonce = NONCE;
        wrong_nonce[0] ^= 0x01;
        assert!(aead.open(&KEY, &wrong_nonce, aad, &sealed).is_none());
    }

    #[test]
    fn seal_with_an_invalid_key_fails_instead_of_panicking() {
        let aead = ChaCha20Poly1305Aead::new();
        let short = [0u8; KEY_LEN - 1];
        assert!(aead.seal(&short, &NONCE, b"aad", b"payload").is_empty());
        assert_eq!(aead.open(&short, &NONCE, b"aad", b"sealed"), None);
    }

    #[test]
    fn cloning_a_generated_exchange_never_copies_the_secret() {
        let mut exchange = X25519KeyExchange::new();
        let public = exchange.generate();
        assert!(exchange.retains_secret());
        let template = exchange.clone();
        assert!(
            !template.retains_secret(),
            "a clone must not duplicate the ephemeral secret"
        );
        assert_eq!(template.public_key().map(|key| key.to_vec()), Some(public));
        assert!(exchange.retains_secret(), "the original keeps its own secret");
    }

    #[test]
    fn derive_key_is_deterministic() {
        let aead = ChaCha20Poly1305Aead::new();
        let shared = b"shared secret";
        let salt = b"handshake nonces";
        let info = b"ferge-net-session-v1";

        let first = aead.derive_key(shared, salt, info).expect("valid IKM");
        let second = aead.derive_key(shared, salt, info).expect("valid IKM");
        assert_eq!(first, second);
        assert_eq!(first.len(), KEY_LEN);

        assert_ne!(
            Some(first),
            aead.derive_key(b"other secret", salt, info)
        );
        assert_ne!(
            Some(aead.derive_key(shared, salt, info).unwrap()),
            aead.derive_key(shared, b"other salt", info)
        );
        assert_ne!(
            Some(aead.derive_key(shared, salt, info).unwrap()),
            aead.derive_key(shared, salt, b"other info")
        );
    }

    #[test]
    fn derive_key_rejects_an_empty_shared_secret() {
        let aead = ChaCha20Poly1305Aead::new();
        // HKDF would expand the empty IKM into a predictable key; the
        // handshake must not be able to install one.
        assert_eq!(aead.derive_key(&[], b"salt", b"info"), None);
    }

    #[test]
    fn key_exchange_agrees_on_shared_secret() {
        let mut alice = X25519KeyExchange::new();
        let mut bob = X25519KeyExchange::new();

        let alice_public = alice.generate();
        let bob_public = bob.generate();
        assert_eq!(alice_public.len(), PUBLIC_KEY_LEN);
        assert_eq!(bob_public.len(), PUBLIC_KEY_LEN);
        assert_ne!(alice_public, bob_public);
        let reported = alice.public_key().expect("generated public key");
        assert_eq!(reported.as_slice(), alice_public.as_slice());

        let alice_shared = alice.shared_secret(&bob_public).expect("valid peer key");
        let bob_shared = bob.shared_secret(&alice_public).expect("valid peer key");
        assert_eq!(alice_shared, bob_shared);
        assert_eq!(alice_shared.len(), PUBLIC_KEY_LEN);
        assert_ne!(alice_shared, vec![0u8; PUBLIC_KEY_LEN]);
    }

    /// A 32-byte low-order point (order 8) that X25519 maps to the identity.
    const LOW_ORDER_POINT: [u8; PUBLIC_KEY_LEN] = [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ];

    #[test]
    fn key_exchange_rejects_invalid_peer_keys() {
        let mut exchange = X25519KeyExchange::new();
        // Without generate() there is no local secret.
        assert_eq!(exchange.shared_secret(&[7u8; PUBLIC_KEY_LEN]), None);
        exchange.generate();

        let mut one = [0u8; PUBLIC_KEY_LEN];
        one[0] = 1;
        let invalid: [&[u8]; 6] = [
            &[],
            &[0xAA; PUBLIC_KEY_LEN - 1],
            &[0xAA; PUBLIC_KEY_LEN + 1],
            &[0u8; PUBLIC_KEY_LEN],
            &LOW_ORDER_POINT,
            &one,
        ];
        for key in invalid {
            assert_eq!(
                exchange.shared_secret(key),
                None,
                "peer key of {} bytes must be rejected",
                key.len()
            );
        }
    }

    #[test]
    fn handshake_nonces_are_independent_randomness() {
        let mut exchange = X25519KeyExchange::new();
        let first = exchange.handshake_nonce();
        let second = exchange.handshake_nonce();
        assert_ne!(first, [0u8; HANDSHAKE_NONCE_LEN]);
        assert_ne!(second, [0u8; HANDSHAKE_NONCE_LEN]);
        assert_ne!(first, second);
    }

    /// F5: the transcript concatenates public keys with fixed-width fields and
    /// no length prefixes, so the production exchange must declare its exact
    /// key length instead of leaving it open.
    #[test]
    fn x25519_declares_a_fixed_public_key_length() {
        let exchange = X25519KeyExchange::new();
        assert_eq!(
            exchange.public_key_len(),
            Some(PUBLIC_KEY_LEN),
            "X25519 must declare 32 so transcript fields stay unambiguous"
        );
        // And the declared length is exactly what the exchange accepts.
        let mut exchange = exchange;
        let public = exchange.generate();
        assert_eq!(public.len(), PUBLIC_KEY_LEN);
    }

    /// Forward secrecy requires the ephemeral secret to be gone once the
    /// session key is derived.
    #[test]
    fn ephemeral_secret_is_dropped_and_cannot_be_reused() {
        let mut exchange = X25519KeyExchange::new();
        exchange.generate();
        assert!(exchange.retains_secret());
        exchange.forget_secret();
        assert!(!exchange.retains_secret());
        assert_eq!(exchange.shared_secret(&[7u8; PUBLIC_KEY_LEN]), None);
    }

    #[test]
    fn ed25519_sign_verify_roundtrip() {
        let identity = Ed25519Identity::from_seed([0x24; 32]);
        let message = b"ferge net welcome transcript";
        let signature = identity.sign(message).expect("signing identity");
        assert!(identity.verify(&identity.verifying_key(), message, &signature));
        // Real Ed25519, not a hash of the public key: another message fails.
        assert!(!identity.verify(&identity.verifying_key(), b"other message", &signature));
    }

    #[test]
    fn ed25519_rejects_a_tampered_signature() {
        let identity = Ed25519Identity::from_seed([0x11; 32]);
        let message = b"transcript";
        let signature = identity.sign(message).expect("signing identity");
        for index in [0usize, 31, 32, 63] {
            let mut tampered = signature;
            tampered[index] ^= 0x01;
            assert!(
                !identity.verify(&identity.verifying_key(), message, &tampered),
                "tampering at byte {index} was accepted"
            );
        }
    }

    #[test]
    fn ed25519_rejects_a_signature_from_the_wrong_key() {
        let signer = Ed25519Identity::from_seed([1; 32]);
        let other = Ed25519Identity::from_seed([2; 32]);
        let message = b"who signed this";
        let signature = signer.sign(message).expect("signing identity");

        assert!(signer.verify(&signer.verifying_key(), message, &signature));
        assert!(
            !other.verify(&other.verifying_key(), message, &signature),
            "another identity must not verify the signature"
        );
        // A verifier-only value accepts the signature under the *presented*
        // key: verification uses the argument, not the verifier's own key.
        let verifier = Ed25519Identity::from_public_key(signer.verifying_key())
            .expect("valid public key");
        assert!(verifier.verify(&signer.verifying_key(), message, &signature));
        assert!(!verifier.verify(&other.verifying_key(), message, &signature));
    }

    #[test]
    fn ed25519_public_key_matches_the_derived_key() {
        let seed = [0x5A; 32];
        let identity = Ed25519Identity::from_seed(seed);
        let expected = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
        assert_eq!(identity.verifying_key(), expected);
        assert_eq!(identity.public_key(), expected);
        // Deterministic: the same seed yields the same public key.
        assert_eq!(Ed25519Identity::from_seed(seed).verifying_key(), expected);
        // And the verifier-only form agrees.
        assert_eq!(
            Ed25519Identity::from_public_key(expected)
                .expect("valid public key")
                .verifying_key(),
            expected
        );
    }

    #[test]
    fn cloning_ed25519_identity_never_copies_the_secret() {
        let identity = Ed25519Identity::from_seed([9; 32]);
        assert!(identity.retains_secret());
        let template = identity.clone();
        assert!(
            !template.retains_secret(),
            "a clone must not duplicate the long-term secret"
        );
        assert_eq!(template.verifying_key(), identity.verifying_key());
        assert_eq!(template.sign(b"x"), None, "a template cannot sign");
        assert!(identity.retains_secret(), "the original keeps its own secret");
        assert!(identity.sign(b"x").is_some());
    }

    #[test]
    fn forgetting_the_ed25519_secret_keeps_only_verification() {
        let mut identity = Ed25519Identity::from_seed([4; 32]);
        let public = identity.verifying_key();
        let message = b"payload";
        let signature = identity.sign(message).expect("signing identity");

        identity.forget_secret();
        assert!(!identity.retains_secret());
        assert_eq!(identity.sign(message), None);
        assert!(identity.verify(&public, message, &signature));
    }

    #[test]
    fn generated_ed25519_identities_are_random_and_usable() {
        let first = Ed25519Identity::generate().expect("OS randomness");
        let second = Ed25519Identity::generate().expect("OS randomness");
        assert_ne!(first.verifying_key(), second.verifying_key());
        assert!(first.retains_secret());

        let message = b"generated identity";
        let signature = first.sign(message).expect("signing identity");
        assert!(second.verify(&first.verifying_key(), message, &signature));
    }

    #[test]
    fn ed25519_debug_output_never_contains_the_secret() {
        let seed = [0xAB; 32];
        let identity = Ed25519Identity::from_seed(seed);
        let debug = format!("{identity:?}");
        assert!(debug.contains("retains_secret: true"), "{debug}");
        assert!(
            !debug.contains(&format!("{seed:?}")),
            "debug must not print the secret seed: {debug}"
        );
    }
}
