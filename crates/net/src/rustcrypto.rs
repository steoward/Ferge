//! Production [`Aead`] and [`KeyExchange`] backed by vetted RustCrypto crates.
//!
//! - AEAD: ChaCha20-Poly1305 ([`chacha20poly1305`])
//! - Key derivation: HKDF-SHA256 ([`hkdf`] + [`sha2`])
//! - Key exchange: X25519 ([`x25519_dalek`])
//!
//! Nothing here is hand-rolled: the primitives come from the RustCrypto
//! ecosystem and this module only wires them into the engine traits.

use std::fmt;

use chacha20poly1305::aead::{Aead as RustCryptoAead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto::{Aead, KeyExchange, NONCE_LEN};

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
    fn derive_key(&self, shared_secret: &[u8], salt: &[u8], info: &[u8]) -> Vec<u8> {
        let hkdf = Hkdf::<Sha256>::new(Some(salt), shared_secret);
        let mut key = vec![0u8; KEY_LEN];
        // 32 bytes is always a valid HKDF-SHA256 output length.
        hkdf.expand(info, &mut key)
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        key
    }

    fn seal(
        &self,
        key: &[u8],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Vec<u8> {
        let cipher = ChaCha20Poly1305::new_from_slice(key)
            .expect("ChaCha20-Poly1305 keys are 32 bytes");
        cipher
            .encrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .expect("ChaCha20-Poly1305 encryption only fails on oversized input")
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
/// low-order points yielding an all-zero secret) produce an empty shared
/// secret, which callers should treat as a failed handshake.
#[derive(Default, Clone)]
pub struct X25519KeyExchange {
    secret: Option<StaticSecret>,
    public: Option<PublicKey>,
}

impl X25519KeyExchange {
    pub fn new() -> Self {
        Self::default()
    }

    /// Public key of the most recent [`KeyExchange::generate`] call.
    pub fn public_key(&self) -> Option<[u8; PUBLIC_KEY_LEN]> {
        self.public.map(|key| *key.as_bytes())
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
        getrandom::getrandom(&mut bytes).expect("operating system randomness unavailable");
        let secret = StaticSecret::from(bytes);
        let public = PublicKey::from(&secret);
        self.secret = Some(secret);
        self.public = Some(public);
        public.as_bytes().to_vec()
    }

    fn shared_secret(&self, peer_public: &[u8]) -> Vec<u8> {
        let Some(secret) = self.secret.as_ref() else {
            return Vec::new();
        };
        let Ok(peer_bytes) = <[u8; PUBLIC_KEY_LEN]>::try_from(peer_public) else {
            return Vec::new();
        };
        let shared = secret.diffie_hellman(&PublicKey::from(peer_bytes));
        if shared.was_contributory() {
            shared.as_bytes().to_vec()
        } else {
            // Low-order peer point: the secret would be all zeros.
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{Aead, KeyExchange, NONCE_LEN};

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
    fn derive_key_is_deterministic() {
        let aead = ChaCha20Poly1305Aead::new();
        let shared = b"shared secret";
        let salt = b"handshake nonces";
        let info = b"ferge-net-session-v1";

        let first = aead.derive_key(shared, salt, info);
        let second = aead.derive_key(shared, salt, info);
        assert_eq!(first, second);
        assert_eq!(first.len(), KEY_LEN);

        assert_ne!(first, aead.derive_key(b"other secret", salt, info));
        assert_ne!(first, aead.derive_key(shared, b"other salt", info));
        assert_ne!(first, aead.derive_key(shared, salt, b"other info"));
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

        let alice_shared = alice.shared_secret(&bob_public);
        let bob_shared = bob.shared_secret(&alice_public);
        assert_eq!(alice_shared, bob_shared);
        assert_eq!(alice_shared.len(), PUBLIC_KEY_LEN);
        assert_ne!(alice_shared, vec![0u8; PUBLIC_KEY_LEN]);
    }
}
