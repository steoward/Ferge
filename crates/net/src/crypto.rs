//! Pluggable authenticated encryption and key exchange.
//!
//! These traits are the seam where a vetted library plugs in. The production
//! implementations live in [`crate::rustcrypto`] (X25519 key exchange,
//! ChaCha20-Poly1305 with HKDF-SHA256), and [`crate::secure`] wires them into
//! [`crate::session`] constructors that production callers should use. Tests in
//! [`crate::session`] provide an intentionally insecure implementation so the
//! session state machine can be exercised without pretending it is secure;
//! that implementation is test-only and never compiled into the library.
//!
//!```text
//! KeyExchange::generate     -> local public key
//! KeyExchange::shared_secret-> shared secret, or None for an invalid peer key
//! KeyExchange::handshake_nonce -> this side's 32-byte nonce (all zeros = failure)
//! Aead::derive_key          -> session key, or None for an unusable secret
//! Aead::seal / Aead::open   -> authenticated ciphertext for each packet
//!```

/// Nonce length passed to [`Aead::seal`] and [`Aead::open`].
pub const NONCE_LEN: usize = 12;

/// Length of each side's independent handshake nonce.
///
/// These are real random nonces carried in HELLO/WELCOME and bound into the
/// staged transcript; they are not derived from public keys.
pub const HANDSHAKE_NONCE_LEN: usize = 32;

/// A long-term signing identity.
///
/// The production implementation is
/// [`Ed25519Identity`](crate::rustcrypto::Ed25519Identity) (Ed25519, RFC 8032).
/// The trait is deliberately fallible on signing so an identity that only
/// holds a public key (a verifier) cannot pretend to sign, and construction
/// can fail closed.
pub trait Identity: Send + Sync {
    /// The public half, 32 bytes.
    fn public_key(&self) -> [u8; 32];

    /// Signs `message`, or `None` when this identity holds no secret key.
    fn sign(&self, message: &[u8]) -> Option<[u8; 64]>;

    /// Verifies `signature` over `message` under `public_key`.
    fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool;
}

/// Authenticated encryption with associated data.
///
/// Implementations must be deterministic for the same inputs, must
/// authenticate `aad`, and `open` must return `None` for any tampered input.
pub trait Aead {
    /// Derives a session key from the shared secret, the handshake nonces and
    /// a protocol label.
    ///
    /// Returns `None` when no key can be derived, in particular for an empty
    /// shared secret. Callers must abort the handshake instead of installing a
    /// predictable key. A returned key must be non-empty and accepted by this
    /// implementation's own [`Self::seal`] and [`Self::open`]: the session
    /// treats an empty key as a failure, and a key its own AEAD cannot use
    /// would wedge the handshake instead of establishing it.
    fn derive_key(&self, shared_secret: &[u8], salt: &[u8], info: &[u8]) -> Option<Vec<u8>>;

    /// Encrypts and authenticates `plaintext`, binding `aad`.
    ///
    /// Returns an empty `Vec` when the operation cannot be performed (for
    /// example a wrong key length or an oversized input): callers treat an
    /// empty ciphertext as failure. A successful seal is never empty - even an
    /// empty plaintext carries the authentication tag - so the sentinel is
    /// unambiguous. Implementations must not panic on such inputs.
    fn seal(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Vec<u8>;

    /// Verifies and decrypts a sealed message.
    ///
    /// Returns `None` for any unauthenticated input - a wrong key length, a
    /// tampered ciphertext or a truncated tag - and never a plaintext it did
    /// not authenticate.
    fn open(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Option<Vec<u8>>;
}

/// Diffie-Hellman-style key agreement.
pub trait KeyExchange {
    /// Generates a fresh key pair and returns the public half.
    ///
    /// Returns an empty `Vec` when generation fails (for example OS randomness
    /// unavailable); callers must abort the handshake instead of proceeding.
    fn generate(&mut self) -> Vec<u8>;

    /// Computes the shared secret with the peer's public key.
    ///
    /// Returns `None` if the peer key is missing, malformed or a low-order
    /// point: the handshake must abort rather than derive a key from an
    /// attacker-chosen secret. A successful secret is never empty - an empty
    /// `Vec` would let HKDF expand a predictable key - so implementations
    /// return `None` instead.
    fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>>;

    /// Expected length of a peer public key, when the scheme declares one.
    ///
    /// This is a transcript-safety requirement, not a hint. The staged
    /// handshake transcript concatenates each ephemeral public key with
    /// fixed-width handshake nonces (and, for T2, a fixed-width identity key)
    /// without length prefixes, so a scheme that leaves the peer key length
    /// open can make distinct field splits hash identically. Production
    /// schemes should return `Some(exact_len)`; the handshake then rejects a
    /// peer key of any other length before it is hashed into the transcript.
    ///
    /// There is deliberately no default implementation: an implementor must
    /// state its length policy instead of silently inheriting "any length".
    /// `None` declares a genuinely variable-length scheme: the handshake still
    /// binds only a key of exactly 32 bytes (the fixed width of every
    /// transcript field) and rejects every other length before hashing, so a
    /// variable-width scheme cannot negotiate its width over this protocol.
    fn public_key_len(&self) -> Option<usize>;

    /// Draws this side's independent handshake nonce.
    ///
    /// The default uses OS randomness and returns the all-zero sentinel when
    /// randomness is unavailable; both handshake sides reject a zero nonce, so
    /// that fails closed instead of panicking. Test doubles must return
    /// distinct, deterministic values per endpoint so handshakes stay
    /// reproducible; what must not exist is a production nonce derived from
    /// the public key.
    fn handshake_nonce(&mut self) -> [u8; HANDSHAKE_NONCE_LEN] {
        let mut nonce = [0u8; HANDSHAKE_NONCE_LEN];
        // Fallible: on OS randomness failure return the all-zero nonce, which
        // both handshake sides already reject, instead of panicking.
        if getrandom::getrandom(&mut nonce).is_err() {
            return [0; HANDSHAKE_NONCE_LEN];
        }
        nonce
    }

    /// Drops the local private material once the session key is derived.
    ///
    /// Forward secrecy is only real if the ephemeral secret does not outlive
    /// the derivation. A `KeyExchange` that holds private material must
    /// implement this; the no-op default exists only in this crate's own test
    /// builds for stateless test doubles (a normal build requires the method):
    ///
    /// ```compile_fail
    /// use ow_net::crypto::KeyExchange;
    ///
    /// struct Stateful;
    ///
    /// impl KeyExchange for Stateful {
    ///     fn generate(&mut self) -> Vec<u8> { vec![1; 32] }
    ///     fn shared_secret(&self, _peer: &[u8]) -> Option<Vec<u8>> { Some(vec![2; 32]) }
    ///     fn public_key_len(&self) -> Option<usize> { Some(32) }
    ///     // Missing `forget_secret`: a stateful exchange must release its
    ///     // secret explicitly, so this does not compile outside tests.
    /// }
    /// ```
    #[cfg(not(test))]
    fn forget_secret(&mut self);

    /// Test-build no-op for stateless doubles; production implementors must
    /// provide their own `forget_secret`.
    #[cfg(test)]
    fn forget_secret(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stateless exchange: it keeps no private material between calls, so
    /// the test-build no-op `forget_secret` default is exactly right for it.
    struct StatelessExchange;

    impl KeyExchange for StatelessExchange {
        fn generate(&mut self) -> Vec<u8> {
            vec![0x11; 32]
        }

        fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>> {
            (!peer_public.is_empty()).then(|| vec![0x22; 32])
        }

        fn public_key_len(&self) -> Option<usize> {
            Some(32)
        }
    }

    /// The default nonce is fresh OS randomness, never the zero failure
    /// sentinel, and each handshake draws again.
    #[test]
    fn default_handshake_nonce_is_nonzero_fresh_randomness() {
        let mut exchange = StatelessExchange;
        let first = exchange.handshake_nonce();
        let second = exchange.handshake_nonce();
        assert_eq!(first.len(), HANDSHAKE_NONCE_LEN);
        assert_ne!(
            first, [0u8; HANDSHAKE_NONCE_LEN],
            "zero is the randomness-failure sentinel and is rejected by the handshake"
        );
        assert_ne!(second, [0u8; HANDSHAKE_NONCE_LEN]);
        assert_ne!(first, second, "each handshake must draw a fresh nonce");
    }

    /// In this crate's test builds only, a stateless double may rely on the
    /// no-op default; a stateful production exchange cannot (the
    /// `forget_secret` documentation carries a compile_fail proof).
    #[test]
    fn stateless_test_double_may_use_the_test_only_no_op_default() {
        let mut exchange = StatelessExchange;
        exchange.forget_secret();
        assert_eq!(exchange.shared_secret(&[0x33; 32]), Some(vec![0x22; 32]));
    }
}
