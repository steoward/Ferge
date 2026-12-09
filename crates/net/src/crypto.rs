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
//! Aead::derive_key          -> session key, or None for an unusable secret
//! Aead::seal / Aead::open   -> authenticated ciphertext for each packet
//!```

/// Nonce length passed to [`Aead::seal`] and [`Aead::open`].
pub const NONCE_LEN: usize = 12;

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
    /// predictable key.
    fn derive_key(&self, shared_secret: &[u8], salt: &[u8], info: &[u8]) -> Option<Vec<u8>>;

    /// Encrypts and authenticates `plaintext`, binding `aad`.
    fn seal(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Vec<u8>;

    /// Verifies and decrypts a sealed message.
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
    fn generate(&mut self) -> Vec<u8>;

    /// Computes the shared secret with the peer's public key.
    ///
    /// Returns `None` if the peer key is missing, malformed or a low-order
    /// point: the handshake must abort rather than derive a key from an
    /// attacker-chosen secret.
    fn shared_secret(&self, peer_public: &[u8]) -> Option<Vec<u8>>;

    /// Expected length of a peer public key, when the scheme has a fixed one.
    fn public_key_len(&self) -> Option<usize> {
        None
    }
}
