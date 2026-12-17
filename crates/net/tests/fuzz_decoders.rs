//! Deterministic in-tree fuzz runner for the `ow-net` decoders.
//!
//! `security-net` finding 15 and conditional note B asked for fuzz coverage of
//! the binary parsers. This is a normal `#[test]`, not a `cargo-fuzz` target:
//! the corpus is generated from a fixed xorshift seed plus mutations of valid
//! frames, so a failure is reproducible byte for byte, it needs no new
//! dependency, and it stays fast in the default suite.
//!
//! Every case drives the three decoders that face untrusted bytes:
//!
//! - the transport datagram parser, through [`ReliableChannel::receive`], on an
//!   untagged channel and on a header-authenticated one (`security-net` #4),
//! - [`NetMessage::decode`],
//! - [`Delta::from_bytes`].
//!
//! Two properties are asserted per case: the call does not panic (a panic is
//! caught and reported with the input that caused it) and its peak allocation
//! stays linear in the input length. A value the decoder accepted must also
//! re-encode and decode again, so encoder and decoder cannot disagree
//! silently.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use ow_net::transport::{
    derive_header_key, HeaderDirection, ReliableChannel, ReliableChannelConfig,
};
use ow_net::{
    Delta, EntityDelta, EntityState, NetMessage, Snapshot, Writer, FIELD_ALL, MAX_DELTA_ENTRIES,
};

// ---------------------------------------------------------------------------
// Peak-allocation meter
// ---------------------------------------------------------------------------

/// Allocator that tracks the bytes currently live and their peak, so a
/// decoder's allocation can be measured without a dependency.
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
/// Generous against the real decoders (which allocate at most a few dozen
/// bytes per input byte), but far below what an unchecked count-based
/// preallocation would need: the old `Delta::from_bytes` reserved 65 536
/// entries from a 6-byte count, which this budget rejects for any small input.
fn allocation_budget(len: usize) -> usize {
    2048 + 64 * len
}

// ---------------------------------------------------------------------------
// Deterministic pseudo-randomness
// ---------------------------------------------------------------------------

/// xorshift32: the same generator shape the crate's own simulator uses, with a
/// fixed seed so every run of the suite sees the same corpus.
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
// Corpus: valid frames
// ---------------------------------------------------------------------------

fn entity(health: u16) -> EntityState {
    EntityState {
        health,
        position: ow_net::state::dequantize_position([1, -2, 3]),
        ..EntityState::default()
    }
}

/// Datagrams a plain channel actually emits: payload frames and a pure ACK.
fn transport_seeds() -> Vec<Vec<u8>> {
    let config = ReliableChannelConfig::default();
    let mut sender = ReliableChannel::new(config.clone());
    for index in 0..3u8 {
        sender.queue(vec![index; 4]).unwrap();
    }
    let mut datagrams = Vec::new();
    let mut now = 0.0;
    while datagrams.len() < 3 {
        now += 0.05;
        datagrams.extend(sender.poll_outgoing(now));
    }

    // The ACK the receiver emits for those frames.
    let mut receiver = ReliableChannel::new(config);
    for datagram in &datagrams {
        receiver.receive(datagram, now).unwrap();
    }
    datagrams.extend(receiver.poll_outgoing(now + 0.01));
    datagrams
}

/// One datagram of a header-authenticated channel (tagged framing).
fn tagged_seed() -> Vec<u8> {
    let c2s = derive_header_key(&[0x5A; 32], HeaderDirection::ClientToServer).unwrap();
    let s2c = derive_header_key(&[0x5A; 32], HeaderDirection::ServerToClient).unwrap();
    let mut channel = ReliableChannel::new(ReliableChannelConfig::default());
    assert!(channel.set_header_auth(&c2s, &s2c));
    channel.queue(b"tagged payload".to_vec()).unwrap();
    let mut out = channel.poll_outgoing(0.0);
    assert_eq!(out.len(), 1);
    out.remove(0)
}

/// A delta that exercises all three sections, from a real snapshot pair.
fn populated_delta() -> Delta {
    let baseline = Snapshot::from_entities(10, [(1, entity(100)), (2, entity(90))]);
    let mut current = baseline.clone();
    current.tick = 11;
    current.insert(
        1,
        EntityState {
            health: 7,
            position: ow_net::state::dequantize_position([-9, 8, -7]),
            ..entity(100)
        },
    );
    current.remove(2);
    current.insert(9, entity(55));
    current.delta_from(&baseline)
}

/// A delta whose added entry uses every field at extreme values.
fn full_field_delta() -> Delta {
    Delta {
        tick: u32::MAX,
        baseline_tick: 0,
        added: vec![(
            7,
            EntityState {
                kind: ow_net::EntityKind::Vehicle,
                model: u32::MAX,
                position: ow_net::state::dequantize_position([i32::MAX, i32::MIN, 1]),
                velocity: ow_net::state::dequantize_velocity([i16::MAX, i16::MIN, 2]),
                heading: 1.25,
                health: u16::MAX,
                flags: ow_net::EntityFlags(u16::MAX),
            },
        )],
        updated: vec![EntityDelta {
            id: 7,
            mask: FIELD_ALL,
            state: entity(3),
        }],
        removed: vec![7, 9],
    }
}

/// Inputs that are structurally plausible but hostile: a delta header that
/// claims a whole section of entries while carrying none. They must be
/// rejected cheaply, never by allocating what they claim - this is the shape
/// of the old unbounded preallocation, kept in the corpus so the allocation
/// bound is exercised deterministically and not only by a lucky mutation.
fn hostile_seeds() -> Vec<Vec<u8>> {
    let mut seeds = Vec::new();
    for section in 0..3usize {
        let mut w = Writer::new();
        w.write_raw(b"FGD1");
        w.write_u8(1);
        w.write_varint(1);
        w.write_varint(0);
        for index in 0..3 {
            w.write_varint(if index == section {
                MAX_DELTA_ENTRIES as u32
            } else {
                0
            });
        }
        seeds.push(w.into_inner());
    }
    seeds
}

/// Every valid frame the mutations start from. Each one is also checked as a
/// control: the matching decoder must accept it, or the fuzz would be fuzzing
/// something that never parses.
fn corpus() -> Vec<Vec<u8>> {
    let mut seeds = transport_seeds();
    // Control: a plain channel delivers the first payload.
    {
        let mut channel = ReliableChannel::new(ReliableChannelConfig::default());
        channel.receive(&seeds[0], 0.0).unwrap();
        assert_eq!(channel.take_delivered(), vec![vec![0u8; 4]]);
    }

    let tagged = tagged_seed();
    // Control: the tagged datagram verifies on a keyed peer.
    {
        let c2s = derive_header_key(&[0x5A; 32], HeaderDirection::ClientToServer).unwrap();
        let s2c = derive_header_key(&[0x5A; 32], HeaderDirection::ServerToClient).unwrap();
        let mut peer = ReliableChannel::new(ReliableChannelConfig::default());
        assert!(peer.set_header_auth(&s2c, &c2s));
        peer.receive(&tagged, 0.0).unwrap();
    }
    seeds.push(tagged);

    let ping = NetMessage::Ping { id: 1234 }.encode().unwrap();
    assert_eq!(NetMessage::decode(&ping).unwrap(), NetMessage::Ping { id: 1234 });
    seeds.push(ping);

    for delta in [populated_delta(), full_field_delta()] {
        let bytes = delta.to_bytes().unwrap();
        // Quantized fields are lossy once, but the wire form must be stable:
        // decoding and re-encoding has to reproduce the same bytes.
        assert_eq!(Delta::from_bytes(&bytes).unwrap().to_bytes().unwrap(), bytes);
        seeds.push(bytes);
        let message = NetMessage::Delta(delta).encode().unwrap();
        assert!(matches!(
            NetMessage::decode(&message).unwrap(),
            NetMessage::Delta(_)
        ));
        seeds.push(message);
    }
    seeds.extend(hostile_seeds());
    seeds
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

/// One mutation of `seed`, biased towards the shapes that break decoders:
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

/// Runs `work`, turning a panic into a failure that names the decoder and the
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

/// Highest peak seen per decoder, reported at the end so the budget can be
/// reviewed against reality (visible with `--nocapture`), plus how many inputs
/// each decoder accepted, so the run cannot pass by rejecting everything.
#[derive(Default)]
struct Observed {
    transport_plain: usize,
    transport_keyed: usize,
    message: usize,
    delta: usize,
    transport_plain_accepted: usize,
    transport_keyed_accepted: usize,
    message_accepted: usize,
    delta_accepted: usize,
}

fn check_peak(
    label: &str,
    input: &[u8],
    peak: usize,
    observed: &mut usize,
    budget: usize,
) {
    *observed = (*observed).max(peak);
    assert!(
        peak <= budget,
        "{label} allocated {peak} bytes for a {}-byte input (budget {budget}): {}",
        input.len(),
        hex(input)
    );
}

/// Drives every decoder over one input.
fn drive(input: &[u8], observed: &mut Observed) {
    let budget = allocation_budget(input.len());

    // Transport, untagged framing.
    {
        let mut channel = ReliableChannel::new(ReliableChannelConfig::default());
        let (result, peak) = no_panic("transport receive (plain)", input, || {
            measure(|| channel.receive(input, 0.0))
        });
        if result.is_ok() {
            observed.transport_plain_accepted += 1;
        }
        check_peak(
            "transport receive (plain)",
            input,
            peak,
            &mut observed.transport_plain,
            budget,
        );
    }

    // Transport, authenticated framing: the same bytes must also survive the
    // HMAC check path instead of being rejected by the magic alone. The
    // receiver holds the key of the direction it accepts (client-to-server),
    // so the tagged corpus seed is one that actually verifies.
    {
        let c2s = derive_header_key(&[0x5A; 32], HeaderDirection::ClientToServer).unwrap();
        let s2c = derive_header_key(&[0x5A; 32], HeaderDirection::ServerToClient).unwrap();
        let mut channel = ReliableChannel::new(ReliableChannelConfig::default());
        assert!(channel.set_header_auth(&s2c, &c2s));
        let (result, peak) = no_panic("transport receive (keyed)", input, || {
            measure(|| channel.receive(input, 0.0))
        });
        if result.is_ok() {
            observed.transport_keyed_accepted += 1;
        }
        check_peak(
            "transport receive (keyed)",
            input,
            peak,
            &mut observed.transport_keyed,
            budget,
        );
    }

    // Typed message.
    let (message, peak) = no_panic("NetMessage::decode", input, || {
        measure(|| NetMessage::decode(input))
    });
    check_peak("NetMessage::decode", input, peak, &mut observed.message, budget);
    if let Ok(message) = message {
        observed.message_accepted += 1;
        let encoded = no_panic("NetMessage::encode", input, || message.encode());
        if let Ok(encoded) = encoded {
            assert!(
                NetMessage::decode(&encoded).is_ok(),
                "an accepted message must re-decode: {}",
                hex(input)
            );
        }
    }

    // Delta.
    let (delta, peak) = no_panic("Delta::from_bytes", input, || {
        measure(|| Delta::from_bytes(input))
    });
    check_peak("Delta::from_bytes", input, peak, &mut observed.delta, budget);
    if let Ok(delta) = delta {
        observed.delta_accepted += 1;
        let encoded = no_panic("Delta::to_bytes", input, || delta.to_bytes());
        if let Ok(encoded) = encoded {
            assert!(
                Delta::from_bytes(&encoded).is_ok(),
                "an accepted delta must re-decode: {}",
                hex(input)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

const MUTATIONS_PER_SEED: usize = 120;
const RANDOM_CASES: usize = 400;

#[test]
fn decoders_survive_random_bytes_and_mutated_frames_with_bounded_allocation() {
    let seeds = corpus();
    let mut rng = Rng::new(0xF0_0D_BA_11);
    let mut observed = Observed::default();
    let mut cases = 0usize;

    // Every prefix of every valid frame: truncation is the classic decoder bug.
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

    // Pure pseudo-random bytes, including empty and long inputs.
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
        "fuzz: {cases} inputs; peak allocation transport(plain) {} B, transport(keyed) {} B, \
         message {} B, delta {} B; accepted transport(plain) {}, transport(keyed) {}, \
         message {}, delta {}",
        observed.transport_plain,
        observed.transport_keyed,
        observed.message,
        observed.delta,
        observed.transport_plain_accepted,
        observed.transport_keyed_accepted,
        observed.message_accepted,
        observed.delta_accepted,
    );
    assert!(cases > 1000, "the corpus must stay substantial: {cases}");
    // Every decoder must have actually accepted something: a run that only
    // rejects cannot say anything about the accepted path.
    assert!(observed.transport_plain_accepted > 0, "plain transport never accepted");
    assert!(observed.transport_keyed_accepted > 0, "keyed transport never accepted");
    assert!(observed.message_accepted > 0, "NetMessage never accepted");
    assert!(observed.delta_accepted > 0, "Delta never accepted");
}
