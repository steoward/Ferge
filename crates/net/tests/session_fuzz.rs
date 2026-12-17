//! Deterministic in-tree fuzz runner for the `ow-net` session parser.
//!
//! `security-net` conditional note B named the binary parsers, and the roadmap
//! kept session-parser fuzzing as the optional follow-up of the decoder runner
//! (`crates/net/tests/fuzz_decoders.rs`). This is the same shape of runner: a
//! normal `#[test]`, not a `cargo-fuzz` target; the corpus is generated from a
//! fixed xorshift seed plus mutations of frames the crate's own builders
//! produced, so a failure is reproducible byte for byte, it needs no new
//! dependency, and it stays fast in the default suite.
//!
//! [`Session::receive`] is the untrusted-bytes entry point: it parses HELLO,
//! HELLO_CHALLENGE, WELCOME and sealed frames, and it carries state. Every input
//! is therefore driven through fresh sessions in each documented state:
//!
//! - a fresh cookie-challenging server (the shipped HELLO admission default),
//! - a fresh client after `start` (`HelloSent`: WELCOME / HELLO_CHALLENGE),
//! - a half-open pair (`WelcomeSent` / `Handshaking`: CONFIRM and CONFIRM_ACK),
//! - an established pair (sealed DATA / PING / PONG / CLOSE),
//! - a fresh [`SessionTable`], the other untrusted-bytes dispatcher in
//!   `session.rs`.
//!
//! Three properties are asserted per case: the call does not panic (caught and
//! reported with the exact input), its peak allocation stays linear in the
//! input length, and anything the parser accepts is meaningful. An accepted
//! WELCOME's CONFIRM must establish the matching server and its ACK must
//! establish the client; an accepted CONFIRM's ACK must establish the client; an
//! accepted DATA payload must be sealed again by its receiver and delivered
//! back. Typed rejections ([`SessionOutput::Failed`]) are counted, and the
//! retired-REKEY fault is checked whenever one appears.
//!
//! The AEAD, key exchange and identity below are deliberately insecure test
//! doubles (the same FNV-shaped construction the session unit tests use): this
//! runner measures parser behaviour, not cryptography.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ow_net::auth::{
    AUTH_SUITE_ED25519_PINNED, CIPHER_SUITE_CHACHA20POLY1305, LEGACY_PROTOCOL_VERSION,
};
use ow_net::session::HELLO_COOKIE_LEN;
use ow_net::{
    Aead, HandshakeError, Identity, KeyExchange, Session, SessionConfig, SessionFault,
    SessionOutput, SessionTable, TrustPolicy, Writer, HANDSHAKE_NONCE_LEN, NONCE_LEN,
    PROTOCOL_VERSION,
};

// The handshake frame kinds are the wire format; the library keeps them
// private, so the runner names them the way a peer's parser sees them.
const KIND_HELLO: u8 = 1;
const KIND_WELCOME: u8 = 2;
const KIND_SEALED: u8 = 3;
const KIND_HELLO_CHALLENGE: u8 = 4;

// ---------------------------------------------------------------------------
// Peak-allocation meter
// ---------------------------------------------------------------------------

/// Allocator that tracks the bytes currently live and their peak, so a
/// parser's allocation can be measured without a dependency.
struct PeakAllocator;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: PeakAllocator = PeakAllocator;

/// Runs `work` and returns its value with the peak bytes it allocated above
/// what was already live.
fn measure<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.store(baseline, Ordering::Relaxed);
    let value = work();
    let peak = PEAK.load(Ordering::Relaxed);
    (value, peak.saturating_sub(baseline))
}

/// Peak allocation allowed for an input of `len` bytes.
///
/// Generous against the real parser (which allocates at most a few dozen bytes
/// per input byte: the decrypted plaintext, one echoed payload, a WELCOME), but
/// far below what an unchecked count-based preallocation would need: a length
/// field trusted from the wire and turned into `Vec::with_capacity` would blow
/// this budget on a tiny input.
fn allocation_budget(len: usize) -> usize {
    2048 + 64 * len
}

// ---------------------------------------------------------------------------
// Deterministic pseudo-randomness
// ---------------------------------------------------------------------------

/// xorshift32 with a fixed seed so every run of the suite sees the same
/// corpus.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u32() as usize) % bound.max(1)
    }

    fn byte(&mut self) -> u8 {
        (self.next_u32() >> 24) as u8
    }
}

// ---------------------------------------------------------------------------
// Test-only crypto doubles
// ---------------------------------------------------------------------------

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

/// Deterministic 64-byte MAC used as the test identity's signature.
fn mac(key: &[u8], message: &[u8]) -> [u8; 64] {
    let mut out = [0u8; 64];
    for (index, slot) in out.chunks_mut(8).enumerate() {
        let mut hash = FNV_OFFSET ^ index as u64;
        for byte in key.iter().chain(message) {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        slot.copy_from_slice(&hash.to_le_bytes());
    }
    out
}

/// Intentionally insecure AEAD: a keystream plus an 8-byte tag, enough to make
/// tampering observable without pulling real crypto into the fuzz.
#[derive(Clone, Copy)]
struct FuzzAead;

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

impl Aead for FuzzAead {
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

    fn seal(&self, key: &[u8], nonce: &[u8; NONCE_LEN], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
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

/// Deterministic key exchange: public == private, deliberately not real.
#[derive(Clone)]
struct FuzzKeyExchange {
    seed: u8,
    private: Vec<u8>,
}

impl FuzzKeyExchange {
    fn with_seed(seed: u8) -> Self {
        Self {
            seed,
            private: vec![seed; 32],
        }
    }
}

impl KeyExchange for FuzzKeyExchange {
    fn generate(&mut self) -> Vec<u8> {
        self.private = vec![self.seed; 32];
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
        let mut nonce = [0u8; HANDSHAKE_NONCE_LEN];
        nonce[0] = self.seed;
        nonce[HANDSHAKE_NONCE_LEN - 1] = self.seed.wrapping_mul(31).wrapping_add(7);
        nonce
    }

    fn forget_secret(&mut self) {
        self.private.fill(0);
    }
}

/// Deterministic signing identity for the server and a matching verifier for
/// the client. The signature is a keyed FNV MAC, not a real signature.
#[derive(Clone, Copy)]
struct FuzzIdentity {
    seed: u8,
}

impl FuzzIdentity {
    fn with_seed(seed: u8) -> Self {
        Self { seed }
    }
}

impl Identity for FuzzIdentity {
    fn public_key(&self) -> [u8; 32] {
        [self.seed; 32]
    }

    fn sign(&self, message: &[u8]) -> Option<[u8; 64]> {
        Some(mac(&self.public_key(), message))
    }

    fn verify(&self, public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
        mac(public_key, message) == *signature
    }
}

// ---------------------------------------------------------------------------
// Session builders
// ---------------------------------------------------------------------------

type FuzzSession = Session<FuzzAead, FuzzKeyExchange>;

fn config() -> SessionConfig {
    SessionConfig {
        ping_interval: 0.5,
        timeout: 5.0,
        handshake_timeout: 5.0,
    }
}

fn make_client(seed: u8) -> FuzzSession {
    Session::client_with_trust(
        config(),
        FuzzAead,
        FuzzKeyExchange::with_seed(seed),
        TrustPolicy::Ephemeral,
        Arc::new(FuzzIdentity::with_seed(seed.wrapping_add(100))),
    )
}

/// Server with the shipped default: the HELLO cookie challenge is enforced.
fn make_server(seed: u8) -> FuzzSession {
    Session::server_with_identity(
        config(),
        FuzzAead,
        FuzzKeyExchange::with_seed(seed),
        Arc::new(FuzzIdentity::with_seed(seed)),
    )
}

/// Server in the pre-cookie mode, for a direct HELLO -> WELCOME handshake.
fn make_plain_server(seed: u8) -> FuzzSession {
    make_server(seed).without_hello_cookie()
}

fn sent_messages(outputs: &[SessionOutput]) -> Vec<Vec<u8>> {
    outputs
        .iter()
        .filter_map(|output| match output {
            SessionOutput::Send(message) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn one_send(outputs: Vec<SessionOutput>) -> Vec<u8> {
    let mut messages = sent_messages(&outputs);
    assert_eq!(
        messages.len(),
        1,
        "expected exactly one Send in {outputs:?}"
    );
    messages.remove(0)
}

/// The single raw frame of a builder that returns frames directly
/// (`Session::start`).
fn one_frame(mut frames: Vec<Vec<u8>>) -> Vec<u8> {
    assert_eq!(frames.len(), 1, "expected exactly one frame");
    frames.remove(0)
}

/// A fully established pair, deterministic for seeds 1 (client) and 2
/// (server).
fn establish() -> (FuzzSession, FuzzSession) {
    let mut client = make_client(1);
    let mut server = make_plain_server(2);
    let hello = one_frame(client.start(0.0));
    let welcome = one_send(server.receive(&hello, 0.0));
    let confirm = one_send(client.receive(&welcome, 0.0));
    let ack = one_send(server.receive(&confirm, 0.0));
    assert!(client
        .receive(&ack, 0.0)
        .contains(&SessionOutput::Established));
    assert!(client.is_established() && server.is_established());
    (client, server)
}

/// A pair that holds the session keys but has not confirmed yet: the client is
/// `Handshaking`, the server `WelcomeSent`, and the client's CONFIRM is
/// returned so a caller can finish or fuzz it.
fn partial() -> (FuzzSession, FuzzSession, Vec<u8>) {
    let mut client = make_client(1);
    let mut server = make_plain_server(2);
    let hello = one_frame(client.start(0.0));
    let welcome = one_send(server.receive(&hello, 0.0));
    let confirm = one_send(client.receive(&welcome, 0.0));
    (client, server, confirm)
}

// ---------------------------------------------------------------------------
// Corpus: valid frames from the crate's builders, plus hostile frames
// ---------------------------------------------------------------------------

fn hello_frame(
    version: u16,
    auth: u8,
    cipher: u8,
    nonce: &[u8],
    public: &[u8],
    cookie: Option<&[u8]>,
) -> Vec<u8> {
    let mut w = Writer::new();
    w.write_u8(KIND_HELLO);
    w.write_u16(version);
    w.write_u8(auth);
    w.write_u8(cipher);
    w.write_raw(nonce);
    w.write_varint(public.len() as u32);
    w.write_raw(public);
    if let Some(cookie) = cookie {
        w.write_varint(cookie.len() as u32);
        w.write_raw(cookie);
    }
    w.into_inner()
}

/// Every valid frame the mutations start from. Each one is also checked as a
/// control: the matching parser must accept it, or the fuzz would be fuzzing
/// something that never parses.
fn corpus() -> Vec<Vec<u8>> {
    let mut seeds = Vec::new();

    // The cookie round trip, in wire order, with the shipped default server.
    let mut client = make_client(1);
    let mut server = make_server(2);

    let hello = one_frame(client.start(0.0));
    assert_eq!(hello[0], KIND_HELLO);
    seeds.push(hello.clone());

    let challenge = one_send(server.receive(&hello, 0.0));
    assert_eq!(challenge[0], KIND_HELLO_CHALLENGE);
    assert_eq!(challenge.len(), 3 + HELLO_COOKIE_LEN);
    seeds.push(challenge.clone());

    let hello_cookie = one_send(client.receive(&challenge, 0.0));
    assert_eq!(hello_cookie[0], KIND_HELLO);
    seeds.push(hello_cookie.clone());

    let welcome = one_send(server.receive(&hello_cookie, 0.0));
    assert_eq!(welcome[0], KIND_WELCOME);
    seeds.push(welcome.clone());

    let confirm = one_send(client.receive(&welcome, 0.0));
    assert_eq!(confirm[0], KIND_SEALED);
    seeds.push(confirm.clone());

    let ack = one_send(server.receive(&confirm, 0.0));
    assert_eq!(ack[0], KIND_SEALED);
    seeds.push(ack.clone());
    assert!(client
        .receive(&ack, 0.0)
        .contains(&SessionOutput::Established));

    // Every sealed message an established pair emits, each from the same
    // deterministic pair the runner rebuilds.
    let (mut client, mut server) = establish();
    let data = client.seal(b"fuzz payload", 0.0).expect("data");
    assert_eq!(data[0], KIND_SEALED);
    seeds.push(data);
    let reply = server.seal(b"fuzz reply", 0.0).expect("reply");
    seeds.push(reply);
    let ping = one_send(client.tick(0.6));
    seeds.push(ping);
    let close = client.close(0.7).expect("close");
    seeds.push(close);

    // Hostile handshake frames: wrong versions, suites, nonce and key widths,
    // and length claims that would be a large allocation if the parser
    // trusted them.
    let unsupported = hello_frame(
        1,
        AUTH_SUITE_ED25519_PINNED,
        CIPHER_SUITE_CHACHA20POLY1305,
        &[0x11; HANDSHAKE_NONCE_LEN],
        &[0x22; 32],
        None,
    );
    {
        let mut server = make_server(2);
        assert!(server
            .receive(&unsupported, 0.0)
            .contains(&SessionOutput::Failed(HandshakeError::UnsupportedVersion)));
    }
    seeds.push(unsupported);

    let suite_mismatch = hello_frame(
        PROTOCOL_VERSION,
        0x7F,
        CIPHER_SUITE_CHACHA20POLY1305,
        &[0x11; HANDSHAKE_NONCE_LEN],
        &[0x22; 32],
        None,
    );
    {
        let mut server = make_server(2);
        assert!(server
            .receive(&suite_mismatch, 0.0)
            .contains(&SessionOutput::Failed(HandshakeError::SuiteMismatch)));
    }
    seeds.push(suite_mismatch);

    let zero_nonce = hello_frame(
        PROTOCOL_VERSION,
        AUTH_SUITE_ED25519_PINNED,
        CIPHER_SUITE_CHACHA20POLY1305,
        &[0; HANDSHAKE_NONCE_LEN],
        &[0x22; 32],
        None,
    );
    {
        let mut server = make_server(2);
        assert!(server
            .receive(&zero_nonce, 0.0)
            .contains(&SessionOutput::Failed(HandshakeError::TranscriptMismatch)));
    }
    seeds.push(zero_nonce);

    for public in [&[][..], &[0x22; 33][..]] {
        let bad_key = hello_frame(
            PROTOCOL_VERSION,
            AUTH_SUITE_ED25519_PINNED,
            CIPHER_SUITE_CHACHA20POLY1305,
            &[0x11; HANDSHAKE_NONCE_LEN],
            public,
            None,
        );
        let mut server = make_server(2);
        assert!(server
            .receive(&bad_key, 0.0)
            .contains(&SessionOutput::Failed(HandshakeError::InvalidPeerPublicKey)));
        seeds.push(bad_key);
    }

    // The documented legacy version is never challenged: it reaches WELCOME.
    let legacy = hello_frame(
        LEGACY_PROTOCOL_VERSION,
        AUTH_SUITE_ED25519_PINNED,
        CIPHER_SUITE_CHACHA20POLY1305,
        &[0x33; HANDSHAKE_NONCE_LEN],
        &[0x44; 32],
        None,
    );
    {
        let mut server = make_server(2);
        let outputs = server.receive(&legacy, 0.0);
        assert!(outputs.iter().any(
            |output| matches!(output, SessionOutput::Send(frame) if frame[0] == KIND_WELCOME)
        ));
    }
    seeds.push(legacy);

    // A public-key length claim far beyond the message: the reader must reject
    // it by bounds, never by allocating what it claims.
    let mut huge_hello = Writer::new();
    huge_hello.write_u8(KIND_HELLO);
    huge_hello.write_u16(PROTOCOL_VERSION);
    huge_hello.write_u8(AUTH_SUITE_ED25519_PINNED);
    huge_hello.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
    huge_hello.write_raw(&[0x11; HANDSHAKE_NONCE_LEN]);
    huge_hello.write_varint(u32::MAX);
    let huge_hello = huge_hello.into_inner();
    {
        let mut server = make_server(2);
        assert!(server.receive(&huge_hello, 0.0).is_empty());
    }
    seeds.push(huge_hello);

    // A non-minimal varint: the canonical reader rejects it outright.
    let mut overlong_hello = Writer::new();
    overlong_hello.write_u8(KIND_HELLO);
    overlong_hello.write_u16(PROTOCOL_VERSION);
    overlong_hello.write_u8(AUTH_SUITE_ED25519_PINNED);
    overlong_hello.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
    overlong_hello.write_raw(&[0x11; HANDSHAKE_NONCE_LEN]);
    overlong_hello.write_raw(&[0x80, 0x00]);
    seeds.push(overlong_hello.into_inner());

    // A cookie whose declared length is not HELLO_COOKIE_LEN: non-canonical.
    seeds.push(hello_frame(
        PROTOCOL_VERSION,
        AUTH_SUITE_ED25519_PINNED,
        CIPHER_SUITE_CHACHA20POLY1305,
        &[0x11; HANDSHAKE_NONCE_LEN],
        &[0x22; 32],
        Some(&[0; HELLO_COOKIE_LEN - 1]),
    ));

    // A WELCOME whose key-length claim exceeds the message.
    let mut huge_welcome = Writer::new();
    huge_welcome.write_u8(KIND_WELCOME);
    huge_welcome.write_u16(PROTOCOL_VERSION);
    huge_welcome.write_u8(AUTH_SUITE_ED25519_PINNED);
    huge_welcome.write_u8(CIPHER_SUITE_CHACHA20POLY1305);
    huge_welcome.write_u32(7);
    huge_welcome.write_raw(&[0x22; HANDSHAKE_NONCE_LEN]);
    huge_welcome.write_varint(u32::MAX);
    let huge_welcome = huge_welcome.into_inner();
    {
        let mut client = make_client(1);
        assert_eq!(client.start(0.0).len(), 1);
        assert!(client.receive(&huge_welcome, 0.0).is_empty());
    }
    seeds.push(huge_welcome);

    seeds
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// One mutation of `seed`, biased towards the shapes that break parsers:
/// bit flips, truncation, extension, deletion, splicing and span overwrites.
fn mutate(rng: &mut Rng, seed: &[u8], corpus: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = seed.to_vec();
    match rng.below(8) {
        0 if !bytes.is_empty() => {
            let at = rng.below(bytes.len());
            bytes[at] ^= 1 << rng.below(8);
        }
        1 if !bytes.is_empty() => {
            let at = rng.below(bytes.len());
            bytes[at] = rng.byte();
        }
        2 => {
            let len = rng.below(bytes.len() + 1);
            bytes.truncate(len);
        }
        3 => {
            for _ in 0..1 + rng.below(8) {
                bytes.push(rng.byte());
            }
        }
        4 if !bytes.is_empty() => {
            let at = rng.below(bytes.len());
            bytes.remove(at);
        }
        5 => {
            let at = rng.below(bytes.len() + 1);
            for _ in 0..rng.below(5) {
                bytes.insert(at, rng.byte());
            }
        }
        6 => {
            let other = &corpus[rng.below(corpus.len())];
            if !other.is_empty() && !bytes.is_empty() {
                let from = rng.below(other.len());
                let to = from + rng.below(other.len() - from + 1);
                let at = rng.below(bytes.len());
                bytes.splice(at..at, other[from..to].iter().copied());
            }
        }
        _ if !bytes.is_empty() => {
            let at = rng.below(bytes.len());
            let count = 1 + rng.below(bytes.len() - at);
            for byte in &mut bytes[at..at + count] {
                *byte = rng.byte();
            }
        }
        _ => {}
    }
    bytes
}

// ---------------------------------------------------------------------------
// Probes
// ---------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    let shown = &bytes[..bytes.len().min(64)];
    let mut text = String::with_capacity(shown.len() * 2 + 8);
    for byte in shown {
        text.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > shown.len() {
        text.push_str("..");
    }
    text
}

/// Runs `work`, turning a panic into a failure that names the scenario and the
/// exact input instead of an anonymous unwind.
fn no_panic<T>(label: &str, input: &[u8], work: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(value) => value,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_string());
            panic!(
                "{label} panicked on a {}-byte input ({}): {message}",
                input.len(),
                hex(input)
            );
        }
    }
}

/// Highest peak seen per scenario, reported at the end so the budget can be
/// reviewed against reality (visible with `--nocapture`), plus how many inputs
/// each scenario accepted, so the run cannot pass by rejecting everything.
#[derive(Default)]
struct Observed {
    hello_peak: usize,
    client_peak: usize,
    confirm_peak: usize,
    ack_peak: usize,
    established_peak: usize,
    table_peak: usize,
    hello_sends: usize,
    hello_failures: usize,
    client_sends: usize,
    client_failures: usize,
    confirm_accepted: usize,
    ack_accepted: usize,
    payloads: usize,
    faults: usize,
    table_sends: usize,
    table_failures: usize,
}

fn check_peak(label: &str, input: &[u8], peak: usize, observed: &mut usize, budget: usize) {
    *observed = (*observed).max(peak);
    assert!(
        peak <= budget,
        "{label} allocated {peak} bytes for a {}-byte input (budget {budget}): {}",
        input.len(),
        hex(input)
    );
}

/// Fresh cookie-challenging server: HELLO admission, challenge and WELCOME.
fn drive_hello_server(input: &[u8], budget: usize, observed: &mut Observed) {
    let mut server = make_server(2);
    let (outputs, peak) = no_panic("fresh server (HELLO)", input, || {
        measure(|| server.receive(input, 0.0))
    });
    check_peak(
        "fresh server (HELLO)",
        input,
        peak,
        &mut observed.hello_peak,
        budget,
    );
    for output in outputs {
        match output {
            SessionOutput::Send(frame) => {
                observed.hello_sends += 1;
                assert!(
                    matches!(
                        frame.first(),
                        Some(&KIND_HELLO_CHALLENGE) | Some(&KIND_WELCOME)
                    ),
                    "a HELLO admission answered with {:?}: {}",
                    hex(&frame),
                    hex(input)
                );
                if frame[0] == KIND_HELLO_CHALLENGE {
                    assert_eq!(
                        frame.len(),
                        3 + HELLO_COOKIE_LEN,
                        "a challenge is kind, version and cookie: {}",
                        hex(input)
                    );
                }
            }
            SessionOutput::Failed(_) => observed.hello_failures += 1,
            other => panic!("a fresh server produced {other:?} for {}", hex(input)),
        }
    }
}

/// Fresh client in `HelloSent`: HELLO_CHALLENGE and WELCOME parsing. A retried
/// HELLO is replayed against the server that issued the challenge, and an
/// accepted WELCOME's CONFIRM completes on the matching server.
fn drive_client_handshake(input: &[u8], budget: usize, observed: &mut Observed) {
    let mut client = make_client(1);
    let hello = one_frame(client.start(0.0));
    let (outputs, peak) = no_panic("client (HelloSent)", input, || {
        measure(|| client.receive(input, 0.0))
    });
    check_peak(
        "client (HelloSent)",
        input,
        peak,
        &mut observed.client_peak,
        budget,
    );

    let mut retried = None;
    let mut confirm = None;
    for output in outputs {
        match output {
            SessionOutput::Send(frame) => {
                observed.client_sends += 1;
                match frame.first() {
                    Some(&KIND_HELLO) => retried = Some(frame),
                    Some(&KIND_SEALED) => confirm = Some(frame),
                    _ => panic!(
                        "a HelloSent client sent a non-handshake frame {}: {}",
                        hex(&frame),
                        hex(input)
                    ),
                }
            }
            SessionOutput::Failed(_) => observed.client_failures += 1,
            other => panic!("a HelloSent client produced {other:?} for {}", hex(input)),
        }
    }

    if let Some(retried) = retried {
        // The retry carries a cookie (possibly a mutated one): the server must
        // either welcome it or refuse the cookie by name, never stay silent.
        let mut server = make_server(2);
        let replies = no_panic("challenge retry", input, || server.receive(&retried, 0.0));
        let welcomed = replies
            .iter()
            .any(|reply| matches!(reply, SessionOutput::Send(frame) if frame[0] == KIND_WELCOME));
        let refused = replies
            .iter()
            .any(|reply| matches!(reply, SessionOutput::Failed(HandshakeError::CookieInvalid)));
        assert!(
            welcomed || refused,
            "a retried HELLO was neither welcomed nor refused ({}): {replies:?}",
            hex(input)
        );
    }

    if let Some(confirm) = confirm {
        // The WELCOME round trip: the server that would have sent this
        // WELCOME must accept the CONFIRM, and its ACK must establish the
        // client that just parsed it.
        let mut server = make_plain_server(2);
        assert_eq!(one_send(server.receive(&hello, 0.0))[0], KIND_WELCOME);
        let replies = no_panic("confirm roundtrip", input, || server.receive(&confirm, 0.0));
        assert!(
            replies.contains(&SessionOutput::Established),
            "an accepted WELCOME's CONFIRM must establish the server: {}",
            hex(input)
        );
        let ack = replies
            .into_iter()
            .find_map(|reply| match reply {
                SessionOutput::Send(frame) => Some(frame),
                _ => None,
            })
            .expect("an established server sends an ACK");
        assert!(
            client
                .receive(&ack, 0.0)
                .contains(&SessionOutput::Established),
            "the CONFIRM ACK must establish the client: {}",
            hex(input)
        );
    }
}

/// Server in `WelcomeSent`: CONFIRM parsing. An accepted CONFIRM must be
/// followed by an ACK that establishes the matching client.
fn drive_confirm_server(input: &[u8], budget: usize, observed: &mut Observed) {
    let (mut client, mut server, _confirm) = partial();
    let (outputs, peak) = no_panic("server (WelcomeSent)", input, || {
        measure(|| server.receive(input, 0.0))
    });
    check_peak(
        "server (WelcomeSent)",
        input,
        peak,
        &mut observed.confirm_peak,
        budget,
    );

    let mut established = false;
    let mut ack = None;
    for output in outputs {
        match output {
            SessionOutput::Established => established = true,
            SessionOutput::Send(frame) => {
                assert_eq!(
                    frame.first(),
                    Some(&KIND_SEALED),
                    "a WelcomeSent server sent {}: {}",
                    hex(&frame),
                    hex(input)
                );
                ack = Some(frame);
            }
            SessionOutput::Failed(_) => {}
            other => panic!("a WelcomeSent server produced {other:?} for {}", hex(input)),
        }
    }
    if established {
        observed.confirm_accepted += 1;
        let ack = ack.expect("an established server sends an ACK");
        assert!(
            client
                .receive(&ack, 0.0)
                .contains(&SessionOutput::Established),
            "the CONFIRM ACK must establish the client: {}",
            hex(input)
        );
    }
}

/// Client in `Handshaking`: CONFIRM_ACK parsing.
fn drive_ack_client(input: &[u8], budget: usize, observed: &mut Observed) {
    let (mut client, _server, _confirm) = partial();
    let (outputs, peak) = no_panic("client (Handshaking)", input, || {
        measure(|| client.receive(input, 0.0))
    });
    check_peak(
        "client (Handshaking)",
        input,
        peak,
        &mut observed.ack_peak,
        budget,
    );
    if outputs.contains(&SessionOutput::Established) {
        observed.ack_accepted += 1;
    }
    for output in outputs {
        assert!(
            matches!(
                output,
                SessionOutput::Established | SessionOutput::Failed(_)
            ),
            "a Handshaking client produced {output:?} for {}",
            hex(input)
        );
    }
}

/// One endpoint of an established pair receiving an input. An accepted
/// payload is echoed by the receiver and must be delivered back; a PONG is
/// delivered to the sender; a retired-REKEY fault must name tag 7.
fn drive_endpoint(
    input: &[u8],
    receiver: &mut FuzzSession,
    sender: &mut FuzzSession,
    label: &str,
    budget: usize,
    observed: &mut Observed,
) {
    let (outputs, peak) = no_panic(label, input, || measure(|| receiver.receive(input, 0.0)));
    check_peak(label, input, peak, &mut observed.established_peak, budget);
    for output in outputs {
        match output {
            SessionOutput::Payload(body) => {
                observed.payloads += 1;
                let echo = receiver
                    .seal(&body, 0.0)
                    .expect("an established receiver seals");
                assert!(
                    sender
                        .receive(&echo, 0.0)
                        .contains(&SessionOutput::Payload(body)),
                    "{label}: an accepted payload must round-trip: {}",
                    hex(input)
                );
            }
            SessionOutput::Send(frame) => {
                assert_eq!(
                    frame.first(),
                    Some(&KIND_SEALED),
                    "{label}: a sealed reply expected: {}",
                    hex(input)
                );
                sender.receive(&frame, 0.0);
            }
            SessionOutput::Fault(fault) => {
                observed.faults += 1;
                assert_eq!(fault, SessionFault::RemovedMessage { tag: 7 });
                assert!(receiver.is_closed(), "{label}: a fault is terminal");
            }
            SessionOutput::Closed => assert!(receiver.is_closed(), "{label}: CLOSE is terminal"),
            SessionOutput::Failed(_) => {}
            other => panic!("{label} produced {other:?} for {}", hex(input)),
        }
    }
}

/// Established pair, both directions.
fn drive_established(input: &[u8], budget: usize, observed: &mut Observed) {
    let (mut client, mut server) = establish();
    drive_endpoint(
        input,
        &mut server,
        &mut client,
        "established server",
        budget,
        observed,
    );
    drive_endpoint(
        input,
        &mut client,
        &mut server,
        "established client",
        budget,
        observed,
    );
}

/// A fresh SessionTable: the other dispatcher that parses untrusted bytes.
fn drive_table(input: &[u8], budget: usize, observed: &mut Observed) {
    let mut table = SessionTable::with_identity(
        config(),
        FuzzAead,
        FuzzKeyExchange::with_seed(2),
        Arc::new(FuzzIdentity::with_seed(2)),
    );
    let (outputs, peak) = no_panic("session table", input, || {
        measure(|| table.handle_with_failures(input, 0.0))
    });
    check_peak(
        "session table",
        input,
        peak,
        &mut observed.table_peak,
        budget,
    );
    for (_id, output) in outputs {
        match output {
            SessionOutput::Send(frame) => {
                observed.table_sends += 1;
                assert!(
                    matches!(
                        frame.first(),
                        Some(&KIND_HELLO_CHALLENGE) | Some(&KIND_WELCOME)
                    ),
                    "a table answered with {:?}: {}",
                    hex(&frame),
                    hex(input)
                );
            }
            SessionOutput::Failed(_) => observed.table_failures += 1,
            other => panic!("a fresh table produced {other:?} for {}", hex(input)),
        }
    }
}

/// Drives every session scenario over one input.
fn drive(input: &[u8], observed: &mut Observed) {
    let budget = allocation_budget(input.len());
    drive_hello_server(input, budget, observed);
    drive_client_handshake(input, budget, observed);
    drive_confirm_server(input, budget, observed);
    drive_ack_client(input, budget, observed);
    drive_established(input, budget, observed);
    drive_table(input, budget, observed);
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

const MUTATIONS_PER_SEED: usize = 60;
const RANDOM_CASES: usize = 250;

#[test]
fn session_parser_survives_random_bytes_and_mutated_frames_with_bounded_allocation() {
    let seeds = corpus();
    let mut rng = Rng::new(0x5E_55_10_4F);
    let mut observed = Observed::default();
    let mut cases = 0usize;

    // Every prefix of every valid frame: truncation is the classic parser bug.
    for seed in &seeds {
        for len in 0..=seed.len() {
            drive(&seed[..len], &mut observed);
            cases += 1;
        }
    }

    // Mutations of valid frames.
    for _ in 0..seeds.len() * MUTATIONS_PER_SEED {
        let seed = &seeds[rng.below(seeds.len())];
        let mutated = mutate(&mut rng, seed, &seeds);
        drive(&mutated, &mut observed);
        cases += 1;
    }

    // Pure pseudo-random bytes, including empty and longer inputs.
    for _ in 0..RANDOM_CASES {
        let len = rng.below(257);
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            bytes.push(rng.byte());
        }
        drive(&bytes, &mut observed);
        cases += 1;
    }

    println!(
        "session fuzz: {cases} inputs; peak allocation hello {} B, client {} B, confirm {} B, \
         ack {} B, established {} B, table {} B; sends hello {}, client {}, table {}; typed \
         failures hello {}, client {}, table {}; established accepted confirm {}, ack {}, \
         payload {}, faults {}",
        observed.hello_peak,
        observed.client_peak,
        observed.confirm_peak,
        observed.ack_peak,
        observed.established_peak,
        observed.table_peak,
        observed.hello_sends,
        observed.client_sends,
        observed.table_sends,
        observed.hello_failures,
        observed.client_failures,
        observed.table_failures,
        observed.confirm_accepted,
        observed.ack_accepted,
        observed.payloads,
        observed.faults,
    );
    assert!(cases > 1000, "the corpus must stay substantial: {cases}");
    // Every scenario must have actually accepted something: a run that only
    // rejects cannot say anything about the accepted path.
    assert!(observed.hello_sends > 0, "no HELLO was accepted");
    assert!(
        observed.hello_failures > 0,
        "no HELLO reached a typed failure"
    );
    assert!(observed.client_sends > 0, "the client accepted nothing");
    assert!(observed.confirm_accepted > 0, "no CONFIRM was accepted");
    assert!(observed.ack_accepted > 0, "no CONFIRM_ACK was accepted");
    assert!(observed.payloads > 0, "no sealed payload was accepted");
    assert!(observed.table_sends > 0, "the table accepted no HELLO");
}
