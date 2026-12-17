//! Reliable sequenced channel over an unreliable datagram link.
//!
//! The wire is UDP-style: every datagram is independent and may be lost,
//! duplicated or reordered. Each datagram carries a sequence number plus an
//! acknowledgement (latest received sequence and a 32-bit selective-ack
//! bitfield). Unacknowledged payloads are retransmitted after an adaptive RTO
//! derived from RTT samples (Jacobson/Karels, Karn's rule) or earlier when
//! selective-ack evidence shows a gap.
//!
//! Congestion is controlled with AIMD: the window grows per acknowledged
//! segment in slow start, additively once congestion avoidance is entered, and
//! is halved on loss (timeout or fast retransmit). A token bucket paced at
//! `cwnd / srtt` datagrams per second bounds how much of the window leaves per
//! poll, so a whole window is never dumped on the wire at once.
//!
//! A [`SimulatedLink`] provides deterministic loss/duplication/jitter for
//! loopback tests, and [`Loopback`] wires two channels together so the whole
//! path can be exercised without a socket.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::serialize::{NetError, Writer};

/// Magic of a datagram whose header carries an HMAC tag ("FGT2").
const PROTOCOL_MAGIC: u32 = 0x4647_5432;
/// Magic of the pre-#4 datagram, whose header carries no tag ("FGT1").
///
/// Only a channel with no header key in either direction (`HeaderAuth::Plain`,
/// see [`Self::header_auth_state`]) writes or accepts this framing. A keyed
/// channel refuses it with [`TransportError::UnsupportedVersion`] instead of
/// silently reading an unauthenticated header.
const PLAIN_PROTOCOL_MAGIC: u32 = 0x4647_5431;
const NO_ACK: u32 = u32::MAX;
const HEADER_BYTES: usize = 20;
/// Bytes of HMAC-SHA256 tag appended to the header of a keyed datagram.
pub const HEADER_TAG_BYTES: usize = 16;
/// Bytes of header-key material: one HKDF-SHA256 output block.
pub const HEADER_KEY_BYTES: usize = 32;
/// Longest datagram the link layer can carry for a configured payload.
const MAX_DATAGRAM_BYTES: usize = HEADER_BYTES + HEADER_TAG_BYTES;

/// Congestion window, in datagrams, that a channel opens with.
const INITIAL_CWND: f64 = 10.0;
/// The congestion window never closes below this many datagrams.
const MIN_CWND: f64 = 2.0;
/// Upper bound so a long lossless run cannot open the window unboundedly.
const MAX_CWND: f64 = 256.0;
/// Payload datagrams the initial pacing burst may put on the wire.
const INITIAL_PACING_TOKENS: f64 = 2.0;
/// Selective-ack reports needed before a missing datagram is fast-retransmitted.
const FAST_RETRANSMIT_THRESHOLD: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    PayloadTooLarge {
        size: usize,
        max: usize,
    },
    /// An empty payload can never be delivered as reliable data.
    EmptyPayload,
    /// The send queue is at its configured datagram or byte bound.
    QueueFull {
        queued: usize,
        max: usize,
    },
    /// Unacknowledged data outlived the configured pending lifetime.
    PeerUnresponsive,
    /// The 32-bit transport sequence space is exhausted; the channel must be
    /// discarded and recreated.
    SequenceExhausted,
    /// Delivered payloads were not drained by the application.
    DeliveredFull {
        delivered: usize,
        max: usize,
    },
    Malformed,
    ProtocolMismatch,
    /// A keyed datagram's header tag did not verify: the header was modified, or
    /// the datagram was not produced by the peer holding the session key.
    ///
    /// Nothing in the channel was touched, so in-flight data is intact.
    UnauthenticatedHeader,
    /// The datagram uses the untagged (pre-#4) framing while this channel is
    /// keyed. Refused by name: reading an unauthenticated header here would be
    /// exactly the downgrade item #4 exists to prevent, and parsing its 16 byte
    /// prefix as payload would be silent corruption.
    UnsupportedVersion {
        magic: u32,
    },
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::PayloadTooLarge { size, max } => {
                write!(
                    f,
                    "payload of {size} bytes exceeds the {max}-byte datagram budget"
                )
            }
            TransportError::EmptyPayload => {
                f.write_str("empty payloads cannot be sent as reliable data")
            }
            TransportError::QueueFull { queued, max } => {
                write!(
                    f,
                    "send queue holds {queued} (limit {max}): apply backpressure"
                )
            }
            TransportError::PeerUnresponsive => {
                f.write_str("peer did not acknowledge in-flight data before its lifetime expired")
            }
            TransportError::SequenceExhausted => {
                f.write_str("the 32-bit sequence space is exhausted; recreate the channel")
            }
            TransportError::DeliveredFull { delivered, max } => {
                write!(
                    f,
                    "{delivered} delivered payloads are waiting (limit {max})"
                )
            }
            TransportError::Malformed => f.write_str("malformed datagram"),
            TransportError::ProtocolMismatch => {
                f.write_str("datagram is not a Ferge transport packet")
            }
            TransportError::UnauthenticatedHeader => {
                f.write_str("transport header tag did not verify")
            }
            TransportError::UnsupportedVersion { magic } => write!(
                f,
                "datagram uses the untagged transport framing (magic {magic:#010x}); this channel \
                 requires the authenticated header"
            ),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<NetError> for TransportError {
    fn from(_: NetError) -> Self {
        TransportError::Malformed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub sequence: u32,
    /// Highest received sequence, with `ack_bits` describing older ones.
    pub ack: u32,
    pub ack_bits: u32,
    /// Highest contiguous received sequence, or `NO_ACK` before any is known.
    pub cumulative_ack: u32,
}

// ---------------------------------------------------------------------------
// Header authentication (`security-net` #4)
// ---------------------------------------------------------------------------
//
// The header is written before any session state exists, so it cannot be
// authenticated by the AEAD that protects the payload. It gets its own HMAC-SHA256
// tag under a key derived from the established session key. The AEAD itself can
// never be the tag: its nonce is a pure function of `(role, epoch, sequence)` and
// the transport reuses sequence numbers (retransmissions, and ACK-only datagrams
// that do not consume a sequence), so reusing it here would repeat `(key, nonce)`
// pairs with different plaintexts. See `docs/design/net-transport-auth.md` §2.

/// Which direction of travel a header key authenticates.
///
/// The two directions get separate keys. Both endpoints number their datagrams
/// from zero, so one shared key would let a datagram verify in the direction it
/// travelled back (a reflection), and the whole point of the separation is that
/// neither side can produce a tag the other's receiver would accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderDirection {
    ClientToServer,
    ServerToClient,
}

impl HeaderDirection {
    fn label(self) -> &'static str {
        match self {
            HeaderDirection::ClientToServer => "c2s",
            HeaderDirection::ServerToClient => "s2c",
        }
    }
}

/// Derives the header-MAC key for one direction from an established session key.
///
/// `HKDF-Extract` with a purpose salt and `HKDF-Expand` with a purpose, direction
/// and version label gives a key that is independent of the AEAD key it was
/// derived from, and of the other direction, without touching the AEAD's nonce
/// space. `None` for an empty session key: there is no partial or empty header
/// key state to fall through to.
pub fn derive_header_key(
    session_key: &[u8],
    direction: HeaderDirection,
) -> Option<[u8; HEADER_KEY_BYTES]> {
    if session_key.is_empty() {
        return None;
    }
    let hkdf = Hkdf::<Sha256>::new(Some(b"ferge-net-thdr-salt-v1"), session_key);
    let mut info = Vec::with_capacity(32);
    info.extend_from_slice(b"ferge-net-thdr-");
    info.extend_from_slice(direction.label().as_bytes());
    info.extend_from_slice(b"-v1");
    let mut key = [0u8; HEADER_KEY_BYTES];
    hkdf.expand(&info, &mut key).ok()?;
    Some(key)
}

/// Keyed HMAC-SHA256 state for the transport header tag.
///
/// Costs one hash per datagram and never holds a nonce, so a retransmitted
/// payload is simply re-tagged against the header it is leaving with.
#[derive(Clone)]
pub struct HeaderMac {
    inner: Hmac<Sha256>,
}

impl fmt::Debug for HeaderMac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print key material.
        f.write_str("HeaderMac")
    }
}

impl HeaderMac {
    /// Builds the MAC from exactly [`HEADER_KEY_BYTES`] of key material.
    ///
    /// Any other length is refused, so a channel can never end up "authenticating"
    /// with an empty or truncated key.
    pub fn new(key: &[u8]) -> Option<Self> {
        if key.len() != HEADER_KEY_BYTES {
            return None;
        }
        let inner = Hmac::<Sha256>::new_from_slice(key).ok()?;
        Some(Self { inner })
    }

    /// The 16-byte tag over the header and the payload length.
    ///
    /// The payload itself is deliberately not covered: it belongs to the AEAD one
    /// layer up, and its *length* is the boundary this parser trusts.
    pub fn tag(&self, header: &[u8; HEADER_BYTES], payload_len: usize) -> [u8; HEADER_TAG_BYTES] {
        let mut mac = self.inner.clone();
        mac.update(header);
        mac.update(&(payload_len as u32).to_le_bytes());
        let full = mac.finalize().into_bytes();
        let mut tag = [0u8; HEADER_TAG_BYTES];
        tag.copy_from_slice(&full[..HEADER_TAG_BYTES]);
        tag
    }

    /// Constant-time check of a received tag.
    ///
    /// The length is checked first: `verify_truncated_left` compares only as many
    /// bytes as it is given, so a short tag must not reach it.
    pub fn verify(&self, header: &[u8; HEADER_BYTES], payload_len: usize, tag: &[u8]) -> bool {
        if tag.len() != HEADER_TAG_BYTES {
            return false;
        }
        let mut mac = self.inner.clone();
        mac.update(header);
        mac.update(&(payload_len as u32).to_le_bytes());
        mac.verify_truncated_left(tag).is_ok()
    }
}

/// The two direction-separated MACs of a keyed channel.
#[derive(Debug, Clone)]
struct HeaderKeys {
    send: HeaderMac,
    recv: HeaderMac,
}

/// How a channel protects its datagram header.
#[derive(Debug, Clone)]
enum HeaderAuth {
    /// No key in either direction: the header is written and accepted untagged
    /// (`PLAIN_PROTOCOL_MAGIC`). This is a channel that is not composed under a
    /// session, which is every channel in the prologue's netplay path.
    Plain,
    /// Both directions keyed (`FGT2` framing). Installed at `Established` and
    /// replaced on every re-handshake.
    ///
    /// Boxed because the two HMAC states dwarf the `Plain` variant and a
    /// `ReliableChannel` is moved by value at construction; the per-datagram
    /// cost of the indirection is one dereference next to two SHA-256 blocks.
    Keyed(Box<HeaderKeys>),
}

/// Which framing a channel writes and accepts, as a name a caller can inspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderAuthState {
    /// Untagged header, no key installed.
    Plain,
    /// Tagged header in both directions.
    Keyed,
}

#[derive(Debug, Clone)]
pub struct ReliableChannelConfig {
    pub max_payload: usize,
    /// Initial retransmission timeout, in seconds.
    pub rto_base: f64,
    pub rto_min: f64,
    pub rto_max: f64,
    /// `0` retries forever.
    pub max_retransmits: u32,
    /// How many out-of-order packets the receiver buffers.
    pub receive_window: usize,
    /// Datagrams generated by one `poll_outgoing` call.
    pub max_outgoing_per_poll: usize,
    /// Maximum payload datagrams waiting in the send queue.
    pub max_queued_datagrams: usize,
    /// Maximum payload bytes waiting in the send queue.
    pub max_queued_bytes: usize,
    /// Maximum unacknowledged datagrams in flight.
    pub max_pending_datagrams: usize,
    /// Maximum unacknowledged bytes in flight.
    pub max_pending_bytes: usize,
    /// Seconds an unacknowledged datagram may stay in flight before the peer
    /// is declared unresponsive.
    pub max_pending_lifetime: f64,
    /// Maximum delivered payloads buffered for the application.
    pub max_delivered: usize,
    /// Maximum datagrams processed by one `UdpLink::receive` call.
    pub max_datagrams_per_receive: usize,
}

impl Default for ReliableChannelConfig {
    fn default() -> Self {
        Self {
            max_payload: 1200,
            rto_base: 0.2,
            rto_min: 0.02,
            rto_max: 2.0,
            max_retransmits: 0,
            receive_window: 256,
            max_outgoing_per_poll: 64,
            max_queued_datagrams: 4096,
            max_queued_bytes: 4 * 1024 * 1024,
            max_pending_datagrams: 1024,
            max_pending_bytes: 4 * 1024 * 1024,
            max_pending_lifetime: 30.0,
            max_delivered: 1024,
            max_datagrams_per_receive: 64,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TransportStats {
    pub sent: u64,
    pub retransmitted: u64,
    pub received: u64,
    pub acked: u64,
    pub duplicates: u64,
    pub dropped: u64,
    pub delivered: u64,
    pub rtt_ms: f32,
    pub rto_ms: f32,
}

#[derive(Debug, Clone)]
struct SentPacket {
    payload: Vec<u8>,
    /// When the packet was first put on the wire, for the pending lifetime.
    first_sent: f64,
    last_sent: f64,
    attempts: u32,
    /// Acknowledgements that reported later data while this one stayed missing.
    sack_evidence: u32,
    /// Selective-ack evidence asked for an immediate retransmission.
    fast_retransmit: bool,
}

/// One endpoint of the reliable channel.
#[derive(Debug, Clone)]
pub struct ReliableChannel {
    config: ReliableChannelConfig,
    next_sequence: u32,
    pending: BTreeMap<u32, SentPacket>,
    queued: VecDeque<Vec<u8>>,
    next_expected: u32,
    received: BTreeMap<u32, Vec<u8>>,
    delivered: VecDeque<Vec<u8>>,
    ack_latest: u32,
    ack_bits: u32,
    ack_valid: bool,
    ack_dirty: bool,
    srtt: Option<f64>,
    rttvar: f64,
    /// AIMD congestion window, in datagrams.
    cwnd: f64,
    /// Slow-start threshold: below it the window grows per ack, above it per RTT.
    ssthresh: f64,
    /// Set between a fast retransmit and the acknowledgement of its recovery point.
    in_fast_recovery: bool,
    /// Highest sequence outstanding when fast recovery started.
    recovery_point: u32,
    /// Token bucket that paces payload datagrams at `cwnd / srtt`.
    pacing_tokens: f64,
    /// Timestamp of the previous `poll_outgoing`, for the token refill.
    last_poll: f64,
    /// Running byte total of the send queue (kept in sync with `queued`).
    queued_byte_count: usize,
    /// Running byte total of in-flight packets (kept in sync with `pending`).
    pending_byte_count: usize,
    /// Latched after pending data expires: the channel is dead and must be
    /// discarded and recreated.
    failed: bool,
    /// Last pressure or disconnect condition, drained with [`Self::take_error`].
    error: Option<TransportError>,
    /// Header framing and keys (#4). `Plain` until a session installs keys.
    header_auth: HeaderAuth,
    stats: TransportStats,
}

impl ReliableChannel {
    /// Builds a channel, clamping degenerate configuration to values that can
    /// still make progress.
    pub fn new(mut config: ReliableChannelConfig) -> Self {
        let defaults = ReliableChannelConfig::default();
        config.receive_window = config.receive_window.max(1);
        config.max_outgoing_per_poll = config.max_outgoing_per_poll.max(1);
        config.max_queued_datagrams = config.max_queued_datagrams.max(1);
        config.max_pending_datagrams = config.max_pending_datagrams.max(1);
        config.max_delivered = config.max_delivered.max(1);
        config.max_datagrams_per_receive = config.max_datagrams_per_receive.max(1);
        config.max_payload = config.max_payload.max(1);
        config.max_queued_bytes = config.max_queued_bytes.max(1);
        config.max_pending_bytes = config.max_pending_bytes.max(1);
        // A NaN or non-positive lifetime would never expire or expire
        // instantly; fall back to the documented default.
        if !config.max_pending_lifetime.is_finite() || config.max_pending_lifetime <= 0.0 {
            config.max_pending_lifetime = defaults.max_pending_lifetime;
        }
        // RTO bounds must be finite, positive, and ordered: `f64::clamp`
        // panics when min > max after the first RTT sample.
        if !config.rto_base.is_finite() || config.rto_base <= 0.0 {
            config.rto_base = defaults.rto_base;
        }
        if !config.rto_min.is_finite() || config.rto_min <= 0.0 {
            config.rto_min = defaults.rto_min;
        }
        if !config.rto_max.is_finite() || config.rto_max <= 0.0 {
            config.rto_max = defaults.rto_max;
        }
        if config.rto_min > config.rto_max {
            config.rto_max = config.rto_min;
        }
        Self {
            config,
            next_sequence: 0,
            pending: BTreeMap::new(),
            queued: VecDeque::new(),
            next_expected: 0,
            received: BTreeMap::new(),
            delivered: VecDeque::new(),
            ack_latest: 0,
            ack_bits: 0,
            ack_valid: false,
            ack_dirty: false,
            srtt: None,
            rttvar: 0.0,
            cwnd: INITIAL_CWND,
            ssthresh: MAX_CWND,
            in_fast_recovery: false,
            recovery_point: 0,
            pacing_tokens: INITIAL_PACING_TOKENS,
            last_poll: 0.0,
            queued_byte_count: 0,
            pending_byte_count: 0,
            failed: false,
            error: None,
            header_auth: HeaderAuth::Plain,
            stats: TransportStats::default(),
        }
    }

    pub fn config(&self) -> &ReliableChannelConfig {
        &self.config
    }

    /// Installs the header keys of an established session (`security-net` #4).
    ///
    /// `send_key` authenticates the datagrams this endpoint writes, `recv_key`
    /// the ones it accepts; both are [`derive_header_key`] outputs for opposite
    /// directions. Returns `false` and leaves the channel untouched unless both
    /// are exactly [`HEADER_KEY_BYTES`], so a failed install can never leave the
    /// channel "MACing with an empty key" - it stays on the named
    /// [`HeaderAuthState::Plain`] framing instead.
    pub fn set_header_auth(&mut self, send_key: &[u8], recv_key: &[u8]) -> bool {
        match (HeaderMac::new(send_key), HeaderMac::new(recv_key)) {
            (Some(send), Some(recv)) => {
                self.header_auth = HeaderAuth::Keyed(Box::new(HeaderKeys { send, recv }));
                true
            }
            _ => false,
        }
    }

    /// Returns the channel to the untagged framing, dropping both keys.
    ///
    /// A caller that loses its session (closed, failed, re-handshaking) must call
    /// this: a channel left keyed would tag datagrams with a key the peer no
    /// longer holds, and the peer would reject every one of them.
    pub fn clear_header_auth(&mut self) {
        self.header_auth = HeaderAuth::Plain;
    }

    /// Which framing this channel writes and accepts.
    pub fn header_auth_state(&self) -> HeaderAuthState {
        match self.header_auth {
            HeaderAuth::Plain => HeaderAuthState::Plain,
            HeaderAuth::Keyed(_) => HeaderAuthState::Keyed,
        }
    }

    /// Queues a payload for reliable delivery.
    ///
    /// Returns [`TransportError::PayloadTooLarge`] for a payload that can
    /// never fit in flight ([`ReliableChannelConfig::max_pending_bytes`]) or
    /// exceeds the datagram budget, and [`TransportError::QueueFull`] when the
    /// configured queued datagram or byte bound is reached; the caller must
    /// drain with [`Self::poll_outgoing`] before retrying. A channel that has
    /// failed (see [`Self::take_error`]) refuses everything with
    /// [`TransportError::PeerUnresponsive`].
    pub fn queue(&mut self, payload: Vec<u8>) -> Result<(), TransportError> {
        if payload.is_empty() {
            // Empty payloads are pure-ACK datagrams on the wire; they can never
            // be delivered as data and would retransmit until the channel dies.
            return Err(TransportError::EmptyPayload);
        }
        if self.failed {
            return Err(TransportError::PeerUnresponsive);
        }
        if payload.len() > self.config.max_payload || payload.len() > self.config.max_pending_bytes
        {
            return Err(TransportError::PayloadTooLarge {
                size: payload.len(),
                max: self.config.max_payload.min(self.config.max_pending_bytes),
            });
        }
        if self.queued.len() >= self.config.max_queued_datagrams {
            return Err(TransportError::QueueFull {
                queued: self.queued.len(),
                max: self.config.max_queued_datagrams,
            });
        }
        if self.queued_byte_count + payload.len() > self.config.max_queued_bytes {
            return Err(TransportError::QueueFull {
                queued: self.queued_byte_count,
                max: self.config.max_queued_bytes,
            });
        }
        self.queued_byte_count += payload.len();
        self.queued.push_back(payload);
        Ok(())
    }

    /// Payload datagrams waiting in the send queue.
    pub fn queued_len(&self) -> usize {
        self.queued.len()
    }

    /// Payload bytes waiting in the send queue.
    pub fn queued_bytes(&self) -> usize {
        self.queued_byte_count
    }

    /// Unacknowledged payload bytes in flight.
    pub fn pending_bytes(&self) -> usize {
        self.pending_byte_count
    }

    /// Whether the channel has failed and must be discarded and recreated.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// Last pressure or disconnect condition, if any. Taking it clears it.
    pub fn take_error(&mut self) -> Option<TransportError> {
        self.error.take()
    }

    /// Current retransmission timeout in seconds.
    pub fn rto(&self) -> f64 {
        match self.srtt {
            None => self.config.rto_base,
            Some(srtt) => {
                (srtt + 4.0 * self.rttvar).clamp(self.config.rto_min, self.config.rto_max)
            }
        }
    }

    /// Current congestion window, in datagrams.
    pub fn cwnd(&self) -> f64 {
        self.cwnd
    }

    /// Slow-start threshold, in datagrams.
    pub fn ssthresh(&self) -> f64 {
        self.ssthresh
    }

    /// Current pacing rate in datagrams per second (`cwnd / srtt`).
    pub fn pacing_rate(&self) -> f64 {
        self.cwnd / self.srtt.unwrap_or_else(|| self.rto()).max(1e-6)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn next_expected(&self) -> u32 {
        self.next_expected
    }

    pub fn stats(&self) -> TransportStats {
        TransportStats {
            rtt_ms: self.srtt.map_or(0.0, |r| (r * 1000.0) as f32),
            rto_ms: (self.rto() * 1000.0) as f32,
            ..self.stats
        }
    }

    /// Datagrams to put on the wire now: new payloads, due retransmissions and
    /// at most one acknowledgement.
    ///
    /// Sending is paced: a token bucket refilled at `cwnd / srtt` datagrams per
    /// second bounds how many payload datagrams leave in one call, and new
    /// payloads additionally respect the congestion window.
    pub fn poll_outgoing(&mut self, now: f64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();

        // Drop in-flight datagrams that outlived the pending lifetime: an
        // unresponsive peer must not pin memory or wedge the channel forever.
        // Expiry latches the channel dead: the dropped sequence is a permanent
        // hole, so continuing to send would only buffer undeliverable data.
        let expired = self
            .pending
            .values()
            .any(|packet| now - packet.first_sent >= self.config.max_pending_lifetime);
        if expired {
            // The channel is dead: abandon every in-flight packet, not only
            // the aged ones, so `pending_bytes` reflects the failed state.
            let sequences: Vec<u32> = self.pending.keys().copied().collect();
            for sequence in sequences {
                if self.remove_pending(sequence).is_some() {
                    self.stats.dropped += 1;
                }
            }
            self.in_fast_recovery = false;
            self.failed = true;
            if self.error.is_none() {
                self.error = Some(TransportError::PeerUnresponsive);
            }
        }

        if self.failed {
            // A failed channel only ever emits a final acknowledgement so the
            // peer's own sends can still retire; no new payload is sent.
            if self.ack_dirty {
                self.ack_dirty = false;
                return vec![self.datagram(self.next_sequence, &[])];
            }
            return Vec::new();
        }

        let budget = self.refill_pacing(now);
        let mut sent = 0usize;

        // Fast retransmit: selective-ack evidence already marked these.
        if budget > 0 {
            let fast: Vec<u32> = self
                .pending
                .iter()
                .filter(|(_, packet)| packet.fast_retransmit)
                .map(|(&sequence, _)| sequence)
                .take(budget)
                .collect();
            for sequence in fast {
                if let Some(packet) = self.pending.get_mut(&sequence) {
                    packet.fast_retransmit = false;
                    packet.attempts += 1;
                    packet.last_sent = now;
                    let payload = packet.payload.clone();
                    out.push(self.datagram(sequence, &payload));
                    self.stats.sent += 1;
                    self.stats.retransmitted += 1;
                    sent += 1;
                }
            }
        }

        // RTO retransmissions of everything overdue.
        let rto = self.rto();
        let due: Vec<u32> = self
            .pending
            .iter()
            .filter(|(_, packet)| now - packet.last_sent >= rto)
            .map(|(&sequence, _)| sequence)
            .take(budget.saturating_sub(sent))
            .collect();
        if !due.is_empty() {
            // One timeout is one congestion event, even if several packets are due.
            self.on_loss();
        }
        for sequence in due {
            let mut give_up = false;
            let mut payload = Vec::new();
            if let Some(packet) = self.pending.get_mut(&sequence) {
                if self.config.max_retransmits > 0 && packet.attempts >= self.config.max_retransmits
                {
                    give_up = true;
                } else {
                    packet.attempts += 1;
                    packet.last_sent = now;
                    payload = packet.payload.clone();
                }
            }
            if give_up {
                // A dropped sequence is a permanent in-order hole: latch the
                // channel dead exactly like pending-lifetime expiry.
                self.remove_pending(sequence);
                self.stats.dropped += 1;
                self.failed = true;
                if self.error.is_none() {
                    self.error = Some(TransportError::PeerUnresponsive);
                }
                continue;
            }
            out.push(self.datagram(sequence, &payload));
            self.stats.sent += 1;
            self.stats.retransmitted += 1;
            sent += 1;
        }

        if self.failed {
            // A give-up in this call must not be followed by new payloads.
            return out;
        }

        // New payloads, bounded by the pacing budget, the congestion window and
        // the configured in-flight caps.
        while sent < budget {
            if self.pending.len() as f64 >= self.cwnd {
                break;
            }
            if self.pending.len() >= self.config.max_pending_datagrams
                || self.pending_byte_count >= self.config.max_pending_bytes
            {
                break;
            }
            let Some(payload) = self.queued.pop_front() else {
                break;
            };
            self.queued_byte_count -= payload.len();
            if self.pending_byte_count + payload.len() > self.config.max_pending_bytes {
                // No room in flight for this one: leave the queue intact.
                self.queued_byte_count += payload.len();
                self.queued.push_front(payload);
                break;
            }
            if self.next_sequence == u32::MAX {
                // Never wrap the sequence space: a reused sequence would
                // overwrite a still-pending entry (leaking its byte count) and
                // make the peer's window arithmetic treat new data as ancient
                // duplicates. Latch dead instead; the session above closes long
                // before this ceiling. This is checked only once a payload is
                // actually ready to consume a sequence: with nothing to send,
                // retransmissions and ACK retirement continue normally.
                self.queued_byte_count += payload.len();
                self.queued.push_front(payload);
                self.latch_sequence_exhaustion();
                break;
            }
            self.pending_byte_count += payload.len();
            let sequence = self.next_sequence;
            self.next_sequence = self.next_sequence.wrapping_add(1);
            self.pending.insert(
                sequence,
                SentPacket {
                    payload: payload.clone(),
                    first_sent: now,
                    last_sent: now,
                    attempts: 1,
                    sack_evidence: 0,
                    fast_retransmit: false,
                },
            );
            out.push(self.datagram(sequence, &payload));
            self.stats.sent += 1;
            sent += 1;
        }

        self.pacing_tokens = (self.pacing_tokens - sent as f64).max(0.0);

        if out.is_empty() && self.ack_dirty {
            out.push(self.datagram(self.next_sequence, &[]));
        }
        if !out.is_empty() {
            self.ack_dirty = false;
        }
        out
    }

    /// Refills the pacing token bucket and returns how many payload datagrams
    /// may leave in this call.
    fn refill_pacing(&mut self, now: f64) -> usize {
        let elapsed = (now - self.last_poll).max(0.0);
        self.last_poll = now;
        let rate = self.pacing_rate();
        // Never accumulate a whole window of credit: after an idle period at
        // most half the window (or the initial burst for tiny windows) leaves
        // in one poll.
        let burst = (self.cwnd * 0.5).max(INITIAL_PACING_TOKENS);
        self.pacing_tokens = (self.pacing_tokens + elapsed * rate).min(burst);
        let limit = self.config.max_outgoing_per_poll.max(1);
        (self.pacing_tokens.floor() as usize).min(limit)
    }

    /// Congestion response to a retransmission timeout: halve the window and
    /// fall back to congestion avoidance.
    fn on_loss(&mut self) {
        self.in_fast_recovery = false;
        self.ssthresh = (self.cwnd * 0.5).max(MIN_CWND);
        self.cwnd = self.ssthresh;
        self.pacing_tokens = self.pacing_tokens.min(self.cwnd);
    }

    /// Congestion response to selective-ack evidence: halve once per window
    /// and wait for the recovery point to be acknowledged.
    fn on_fast_retransmit_loss(&mut self) {
        if self.in_fast_recovery {
            return;
        }
        self.ssthresh = (self.cwnd * 0.5).max(MIN_CWND);
        self.cwnd = self.ssthresh;
        self.in_fast_recovery = true;
        self.recovery_point = self.next_sequence.wrapping_sub(1);
        self.pacing_tokens = self.pacing_tokens.min(self.cwnd);
    }

    /// AIMD growth: slow start below the threshold, additive increase above it.
    fn on_new_ack(&mut self, acked: usize, cumulative: u32) {
        if self.in_fast_recovery {
            if cumulative != NO_ACK && cumulative >= self.recovery_point {
                self.in_fast_recovery = false;
                self.cwnd = self.ssthresh.max(MIN_CWND);
            }
            return;
        }
        if self.cwnd < self.ssthresh {
            self.cwnd = (self.cwnd + acked as f64).min(MAX_CWND);
        } else {
            self.cwnd = (self.cwnd + acked as f64 / self.cwnd).min(MAX_CWND);
        }
    }

    /// Processes one received datagram.
    pub fn receive(&mut self, datagram: &[u8], now: f64) -> Result<(), TransportError> {
        let decoded = decode_datagram(datagram)?;
        // `security-net` #4: the header is authenticated before anything in it is
        // believed - in particular before an ACK retires in-flight data - and
        // before any channel state changes at all, so a rejected datagram leaves
        // the channel exactly as it was.
        self.authenticate(&decoded)?;
        self.stats.received += 1;
        let header = decoded.header;
        let payload = decoded.payload;

        // Process the ACK before validating the payload: an oversized payload
        // must not discard the delivery progress its header reports.
        if header.ack != NO_ACK {
            self.process_ack(&header, now);
        }

        if payload.len() > self.config.max_payload {
            return Err(TransportError::PayloadTooLarge {
                size: payload.len(),
                max: self.config.max_payload,
            });
        }

        if !payload.is_empty() {
            let sequence = header.sequence;
            let mut acknowledged = false;
            if sequence >= self.next_expected {
                // Saturate instead of wrapping near the sequence ceiling: a
                // wrapped window would accept ancient sequences as fresh.
                let window_end = self
                    .next_expected
                    .saturating_add(self.config.receive_window as u32);
                if sequence < window_end {
                    match self.received.entry(sequence) {
                        std::collections::btree_map::Entry::Occupied(_) => {
                            // A buffered duplicate needs no retransmission: ack
                            // it even when the delivered queue is full.
                            self.stats.duplicates += 1;
                            acknowledged = true;
                        }
                        std::collections::btree_map::Entry::Vacant(slot) => {
                            if self.delivered.len() >= self.config.max_delivered {
                                // The application is behind: refuse the datagram
                                // so the sender retransmits instead of growing
                                // the queue.
                                return Err(TransportError::DeliveredFull {
                                    delivered: self.delivered.len(),
                                    max: self.config.max_delivered,
                                });
                            }
                            slot.insert(payload.to_vec());
                            acknowledged = true;
                        }
                    }
                }
                // Outside the window: drop silently and do NOT ack, otherwise
                // the sender would retire a packet we never buffered.
            } else {
                self.stats.duplicates += 1;
                acknowledged = true;
            }
            if acknowledged {
                self.update_ack(sequence);
                self.advance_delivery();
            }
        }
        Ok(())
    }

    /// In-order payloads ready for the application.
    pub fn take_delivered(&mut self) -> Vec<Vec<u8>> {
        let drained = self.delivered.drain(..).collect();
        // Accepting the drain frees space for buffered out-of-order payloads.
        self.advance_delivery();
        drained
    }

    pub fn delivered_count(&self) -> usize {
        self.delivered.len()
    }

    fn update_ack(&mut self, sequence: u32) {
        if !self.ack_valid {
            self.ack_valid = true;
            self.ack_latest = sequence;
            self.ack_bits = 0;
        } else if sequence > self.ack_latest {
            let shift = sequence - self.ack_latest;
            self.ack_bits = if shift >= 32 {
                0
            } else {
                (self.ack_bits << shift) | (1 << (shift - 1))
            };
            self.ack_latest = sequence;
        } else if sequence < self.ack_latest {
            let diff = self.ack_latest - sequence;
            if diff <= 32 {
                self.ack_bits |= 1 << (diff - 1);
            }
        }
        self.ack_dirty = true;
    }

    fn process_ack(&mut self, header: &PacketHeader, now: f64) {
        let ack = header.ack;
        let bits = header.ack_bits;
        let cumulative = header.cumulative_ack;
        let acked: Vec<u32> = self
            .pending
            .keys()
            .copied()
            .filter(|&sequence| {
                (cumulative != NO_ACK && sequence <= cumulative)
                    || sequence == ack
                    || (sequence < ack
                        && ack - sequence <= 32
                        && (bits & (1 << (ack - sequence - 1))) != 0)
            })
            .collect();
        let acked_count = acked.len();
        let highest_acked = acked.iter().copied().max();
        for sequence in acked {
            if let Some(packet) = self.remove_pending(sequence) {
                self.stats.acked += 1;
                // Karn: never sample RTT from a retransmitted packet.
                if packet.attempts == 1 && (sequence == ack || sequence == cumulative) {
                    self.sample_rtt(now - packet.last_sent);
                }
            }
        }
        if acked_count > 0 {
            self.on_new_ack(acked_count, cumulative);
        }

        // Selective-ack evidence that the oldest outstanding datagram was
        // skipped: three reports trigger a fast retransmit.
        let Some(&hole) = self.pending.keys().next() else {
            return;
        };
        if highest_acked.is_none_or(|highest| highest <= hole) {
            return;
        }
        let trigger = match self.pending.get_mut(&hole) {
            Some(packet) => {
                packet.sack_evidence += 1;
                packet.sack_evidence >= FAST_RETRANSMIT_THRESHOLD && !packet.fast_retransmit
            }
            None => false,
        };
        if trigger {
            if let Some(packet) = self.pending.get_mut(&hole) {
                // Fresh evidence is needed before another fast retransmit.
                packet.sack_evidence = 0;
                packet.fast_retransmit = true;
            }
            self.on_fast_retransmit_loss();
        }
    }

    fn sample_rtt(&mut self, rtt: f64) {
        let rtt = rtt.max(0.0);
        match self.srtt {
            None => {
                self.srtt = Some(rtt);
                self.rttvar = rtt * 0.5;
            }
            Some(srtt) => {
                self.rttvar = 0.75 * self.rttvar + 0.25 * (srtt - rtt).abs();
                self.srtt = Some(0.875 * srtt + 0.125 * rtt);
            }
        }
    }

    /// Removes an in-flight packet, keeping the running byte total exact.
    fn remove_pending(&mut self, sequence: u32) -> Option<SentPacket> {
        let packet = self.pending.remove(&sequence)?;
        self.pending_byte_count -= packet.payload.len();
        Some(packet)
    }

    /// Latches the channel dead when the 32-bit sequence space would wrap.
    ///
    /// There is no rekey at this layer: after the wrap, `sequence >=
    /// next_expected` and the 32-bit ACK deltas misjudge wrapped values, which
    /// can silently retire undelivered data or overwrite still-pending
    /// entries. Failing closed is the only behaviour that keeps the
    /// reliability and replay guarantees; the channel must be recreated.
    fn latch_sequence_exhaustion(&mut self) {
        self.failed = true;
        if self.error.is_none() {
            self.error = Some(TransportError::SequenceExhausted);
        }
    }

    fn advance_delivery(&mut self) {
        while self.delivered.len() < self.config.max_delivered {
            if self.next_expected == u32::MAX {
                // Delivering this sequence would wrap `next_expected` back to
                // zero, making every buffered/duplicate old sequence look
                // fresh again. Stop at the ceiling instead.
                self.latch_sequence_exhaustion();
                break;
            }
            let Some(payload) = self.received.remove(&self.next_expected) else {
                break;
            };
            self.next_expected = self.next_expected.wrapping_add(1);
            self.delivered.push_back(payload);
            self.stats.delivered += 1;
        }
    }

    /// The single framing decision for one received datagram (`security-net` #4).
    ///
    /// Returns `Ok` only when this channel may read what arrived: an untagged
    /// datagram on an unkeyed channel, or a tagged one whose tag verifies under
    /// this channel's receive key. Every other combination is a typed refusal.
    fn authenticate(&self, decoded: &DecodedDatagram<'_>) -> Result<(), TransportError> {
        match (&self.header_auth, decoded.tagged) {
            (HeaderAuth::Plain, false) => Ok(()),
            (HeaderAuth::Keyed(keys), true) => match decoded.tag {
                Some(tag)
                    if keys
                        .recv
                        .verify(&decoded.header_bytes, decoded.payload.len(), tag) =>
                {
                    Ok(())
                }
                _ => Err(TransportError::UnauthenticatedHeader),
            },
            // An untagged header on a keyed channel is the downgrade this item
            // exists to refuse, and by name rather than by mis-parsing.
            (HeaderAuth::Keyed(_), false) => Err(TransportError::UnsupportedVersion {
                magic: PLAIN_PROTOCOL_MAGIC,
            }),
            // A tagged datagram on an unkeyed channel: nothing here can verify
            // it, and "not a packet for this channel" is the accurate answer. It
            // is a discard, not a fatal condition, so a keyless deployment cannot
            // be ended by one forged tagged datagram.
            (HeaderAuth::Plain, true) => Err(TransportError::ProtocolMismatch),
        }
    }

    fn datagram(&self, sequence: u32, payload: &[u8]) -> Vec<u8> {
        let header = PacketHeader {
            sequence,
            ack: if self.ack_valid {
                self.ack_latest
            } else {
                NO_ACK
            },
            ack_bits: if self.ack_valid { self.ack_bits } else { 0 },
            cumulative_ack: if self.next_expected == 0 {
                NO_ACK
            } else {
                self.next_expected - 1
            },
        };
        match &self.header_auth {
            HeaderAuth::Plain => encode_datagram(header, payload, None),
            HeaderAuth::Keyed(keys) => encode_datagram(header, payload, Some(&keys.send)),
        }
    }
}

/// The 20 header bytes exactly as they appear on the wire.
///
/// The magic is in the tagged bytes, so a tag also binds the version: rewriting
/// `FGT2` to `FGT1` and dropping the tag fails the tag check it no longer passes.
fn header_bytes(header: PacketHeader, tagged: bool) -> [u8; HEADER_BYTES] {
    let magic = if tagged {
        PROTOCOL_MAGIC
    } else {
        PLAIN_PROTOCOL_MAGIC
    };
    let mut bytes = [0u8; HEADER_BYTES];
    bytes[0..4].copy_from_slice(&magic.to_le_bytes());
    bytes[4..8].copy_from_slice(&header.sequence.to_le_bytes());
    bytes[8..12].copy_from_slice(&header.ack.to_le_bytes());
    bytes[12..16].copy_from_slice(&header.ack_bits.to_le_bytes());
    bytes[16..20].copy_from_slice(&header.cumulative_ack.to_le_bytes());
    bytes
}

fn encode_datagram(header: PacketHeader, payload: &[u8], mac: Option<&HeaderMac>) -> Vec<u8> {
    let bytes = header_bytes(header, mac.is_some());
    let mut w = Writer::with_capacity(MAX_DATAGRAM_BYTES + payload.len());
    w.write_raw(&bytes);
    if let Some(mac) = mac {
        // Recomputed per transmission on purpose: a retransmission carries the
        // same sequence with different acknowledgement fields.
        w.write_raw(&mac.tag(&bytes, payload.len()));
    }
    w.write_raw(payload);
    w.into_inner()
}

/// One parsed datagram: its header, the raw header bytes for the tag check, and
/// the payload, split by the framing the magic names.
struct DecodedDatagram<'a> {
    header: PacketHeader,
    header_bytes: [u8; HEADER_BYTES],
    tag: Option<&'a [u8]>,
    payload: &'a [u8],
    tagged: bool,
}

fn decode_datagram(bytes: &[u8]) -> Result<DecodedDatagram<'_>, TransportError> {
    // The magic is checked before the length so a foreign short datagram is
    // reported as "not ours" rather than as a truncated one: the two errors mean
    // different things to the caller, and only a datagram carrying our magic is
    // ours to call malformed.
    if bytes.len() < 4 {
        return Err(TransportError::Malformed);
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let tagged = match magic {
        PROTOCOL_MAGIC => true,
        PLAIN_PROTOCOL_MAGIC => false,
        _ => return Err(TransportError::ProtocolMismatch),
    };
    if bytes.len() < HEADER_BYTES {
        return Err(TransportError::Malformed);
    }
    let mut header_bytes = [0u8; HEADER_BYTES];
    header_bytes.copy_from_slice(&bytes[..HEADER_BYTES]);
    let rest = &bytes[HEADER_BYTES..];
    let (tag, payload) = if tagged {
        if rest.len() < HEADER_TAG_BYTES {
            return Err(TransportError::Malformed);
        }
        (Some(&rest[..HEADER_TAG_BYTES]), &rest[HEADER_TAG_BYTES..])
    } else {
        (None, rest)
    };
    let word =
        |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let header = PacketHeader {
        sequence: word(4),
        ack: word(8),
        ack_bits: word(12),
        cumulative_ack: word(16),
    };
    Ok(DecodedDatagram {
        header,
        header_bytes,
        tag,
        payload,
        tagged,
    })
}

// ---------------------------------------------------------------------------
// OS socket endpoint
// ---------------------------------------------------------------------------

use std::net::{SocketAddr, UdpSocket};

/// Thin non-blocking UDP endpoint: the operating-system side of the reliable
/// channel. `poll_outgoing` datagrams are sent through [`Self::send_to`] and
/// received datagrams are fed back into [`ReliableChannel::receive`].
#[derive(Debug)]
pub struct UdpEndpoint {
    socket: UdpSocket,
}

impl UdpEndpoint {
    pub fn bind(address: &str) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(address)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn send_to(&self, bytes: &[u8], peer: SocketAddr) -> std::io::Result<usize> {
        self.socket.send_to(bytes, peer)
    }

    pub fn recv_from(&self, buffer: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
        self.socket.recv_from(buffer)
    }

    pub fn socket(&self) -> &UdpSocket {
        &self.socket
    }
}

/// A [`ReliableChannel`] bound to one UDP peer.
///
/// This is the composition used by networked game sessions: the channel owns
/// the protocol state, the endpoint owns the OS socket, and `poll`/`receive`
/// move datagrams between them.
pub struct UdpLink {
    endpoint: UdpEndpoint,
    peer: SocketAddr,
    channel: ReliableChannel,
    /// Receive buffer sized for a full transport datagram.
    buffer: Vec<u8>,
    /// First receive error not yet drained by [`Self::take_error`].
    receive_error: Option<TransportError>,
}

/// Largest payload a single UDP datagram can carry (IPv4: 65,507 bytes).
const MAX_UDP_PAYLOAD: usize = 65_507;

/// Winsock's "the datagram was larger than the buffer you passed" code.
#[cfg(windows)]
const WSAEMSGSIZE: i32 = 10_040;

/// Whether `recv_from` failed only because the sender wrote more bytes than the
/// read buffer holds.
///
/// Winsock reports that case as `WSAEMSGSIZE`, an otherwise `Uncategorized`
/// `io::ErrorKind`, and consumes the datagram. It is therefore a dropped
/// datagram and not a transport failure: surfacing it as an error would let any
/// sender — the peer filter has not run yet — abort [`UdpLink::receive`] and so
/// the caller's frame. The BSD-derived kernels behind the unix targets do not
/// report it at all: they hand back a truncated datagram, which
/// [`ReliableChannel::receive`] then rejects as malformed on its own.
fn is_oversized_datagram(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(WSAEMSGSIZE)
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

impl UdpLink {
    /// Binds a local UDP socket and targets `peer`.
    pub fn bind(
        local: &str,
        peer: SocketAddr,
        config: ReliableChannelConfig,
    ) -> std::io::Result<Self> {
        Ok(Self::from_endpoint(UdpEndpoint::bind(local)?, peer, config))
    }

    pub fn from_endpoint(
        endpoint: UdpEndpoint,
        peer: SocketAddr,
        mut config: ReliableChannelConfig,
    ) -> Self {
        // No UDP datagram can carry more than this, and the receive buffer
        // must fit one full transport datagram (header, optional header tag,
        // and payload).
        config.max_payload = config.max_payload.min(MAX_UDP_PAYLOAD);
        let buffer = vec![0u8; MAX_DATAGRAM_BYTES + config.max_payload];
        Self {
            endpoint,
            peer,
            channel: ReliableChannel::new(config),
            buffer,
            receive_error: None,
        }
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn peer(&self) -> SocketAddr {
        self.peer
    }

    pub fn queue(&mut self, payload: Vec<u8>) -> Result<(), TransportError> {
        self.channel.queue(payload)
    }

    pub fn channel(&self) -> &ReliableChannel {
        &self.channel
    }

    pub fn channel_mut(&mut self) -> &mut ReliableChannel {
        &mut self.channel
    }

    /// Last pressure or disconnect condition from the channel or the receive
    /// path, if any.
    ///
    /// Callers should drain this after [`Self::poll`] and [`Self::receive`]:
    /// it reports queue backpressure, delivered-queue pressure, oversized or
    /// malformed incoming datagrams, and peer-unresponsive failures.
    pub fn take_error(&mut self) -> Option<TransportError> {
        if let Some(error) = self.channel.take_error() {
            return Some(error);
        }
        self.receive_error.take()
    }

    pub fn take_delivered(&mut self) -> Vec<Vec<u8>> {
        self.channel.take_delivered()
    }

    /// Sends every datagram the channel wants on the wire now.
    pub fn poll(&mut self, now: f64) -> std::io::Result<usize> {
        let datagrams = self.channel.poll_outgoing(now);
        let count = datagrams.len();
        for datagram in datagrams {
            self.endpoint.send_to(&datagram, self.peer)?;
        }
        Ok(count)
    }

    /// Drains the socket into the channel, ignoring datagrams from others.
    ///
    /// The receive buffer is sized from `max_payload`, so any configured
    /// payload fits. At most `max_datagrams_per_receive` datagrams are read per
    /// call (foreign datagrams count too, so a flood cannot spin one call
    /// forever); the rest stay in the socket buffer for the next call. A
    /// datagram too large for the buffer is dropped and reported through
    /// [`Self::take_error`], never as an [`std::io::Error`]: anyone who can
    /// reach the port must not be able to fail the caller's frame.
    pub fn receive(&mut self, now: f64) -> std::io::Result<usize> {
        let mut count = 0usize;
        let limit = self.channel.config().max_datagrams_per_receive.max(1);
        while count < limit {
            match self.endpoint.recv_from(&mut self.buffer) {
                Ok((length, from)) => {
                    count += 1;
                    if from != self.peer {
                        continue;
                    }
                    // A malformed datagram is dropped like UDP would, but the
                    // error is kept so pressure is visible through take_error.
                    if let Err(error) = self.channel.receive(&self.buffer[..length], now) {
                        if self.receive_error.is_none() {
                            self.receive_error = Some(error);
                        }
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    break;
                }
                Err(error) if is_oversized_datagram(&error) => {
                    // The datagram held more than `MAX_DATAGRAM_BYTES +
                    // max_payload` bytes, so it cannot be ours. It is already
                    // gone, so keep draining and report the drop through
                    // `take_error`.
                    count += 1;
                    if self.receive_error.is_none() {
                        self.receive_error = Some(TransportError::PayloadTooLarge {
                            size: self.buffer.len(),
                            max: self.channel.config().max_payload,
                        });
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(count)
    }
}

// ---------------------------------------------------------------------------
// Simulated link
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    AtoB,
    BtoA,
}

impl Direction {
    pub fn opposite(self) -> Self {
        match self {
            Direction::AtoB => Direction::BtoA,
            Direction::BtoA => Direction::AtoB,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LinkConfig {
    /// One-way latency in seconds.
    pub latency: f64,
    /// Uniform extra delay, seconds.
    pub jitter: f64,
    /// Probability of dropping a datagram.
    pub loss: f32,
    /// Probability of sending a datagram twice.
    pub duplicate: f32,
    /// Uniform extra delay that produces reordering, seconds.
    pub reorder: f64,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            latency: 0.02,
            jitter: 0.005,
            loss: 0.0,
            duplicate: 0.0,
            reorder: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub sent: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub delivered: u64,
}

#[derive(Debug, Clone, Copy)]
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

    fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    fn chance(&mut self, probability: f32) -> bool {
        probability > 0.0 && self.unit() < probability
    }
}

#[derive(Debug, Clone)]
struct InFlight {
    deliver_at: f64,
    bytes: Vec<u8>,
}

/// Deterministic unreliable datagram link with latency, jitter, loss,
/// duplication and reordering.
#[derive(Debug, Clone)]
pub struct SimulatedLink {
    config: LinkConfig,
    rng: Rng,
    now: f64,
    a_to_b: Vec<InFlight>,
    b_to_a: Vec<InFlight>,
    stats: LinkStats,
}

impl SimulatedLink {
    pub fn new(config: LinkConfig, seed: u32) -> Self {
        Self {
            config,
            rng: Rng::new(seed),
            now: 0.0,
            a_to_b: Vec::new(),
            b_to_a: Vec::new(),
            stats: LinkStats::default(),
        }
    }

    pub fn now(&self) -> f64 {
        self.now
    }

    pub fn advance(&mut self, dt: f64) {
        self.now += dt.max(0.0);
    }

    pub fn stats(&self) -> LinkStats {
        self.stats
    }

    pub fn in_flight(&self) -> usize {
        self.a_to_b.len() + self.b_to_a.len()
    }

    pub fn send(&mut self, direction: Direction, bytes: Vec<u8>) {
        self.stats.sent += 1;
        if self.rng.chance(self.config.loss) {
            self.stats.dropped += 1;
            return;
        }
        let delay = self.config.latency
            + self.config.jitter * self.rng.unit() as f64
            + self.config.reorder * self.rng.unit() as f64;
        let copies = if self.rng.chance(self.config.duplicate) {
            self.stats.duplicated += 1;
            2
        } else {
            1
        };
        for copy in 0..copies {
            // The duplicate is delayed slightly so it arrives after the original.
            let extra = copy as f64 * 0.001;
            let item = InFlight {
                deliver_at: self.now + delay + extra,
                bytes: bytes.clone(),
            };
            match direction {
                Direction::AtoB => self.a_to_b.push(item),
                Direction::BtoA => self.b_to_a.push(item),
            }
        }
    }

    /// Every datagram whose delivery time has passed, in delivery order.
    pub fn deliver(&mut self) -> Vec<(Direction, Vec<u8>)> {
        let mut out = Vec::new();
        for (direction, queue) in [
            (Direction::AtoB, &mut self.a_to_b),
            (Direction::BtoA, &mut self.b_to_a),
        ] {
            queue.sort_by(|a, b| {
                a.deliver_at
                    .partial_cmp(&b.deliver_at)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let mut remaining = Vec::with_capacity(queue.len());
            for item in queue.drain(..) {
                if item.deliver_at <= self.now {
                    out.push((direction, item.bytes));
                    self.stats.delivered += 1;
                } else {
                    remaining.push(item);
                }
            }
            *queue = remaining;
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Loopback
// ---------------------------------------------------------------------------

/// Errors a [`Loopback`] retains between drains.
const MAX_LOOPBACK_ERRORS: usize = 16;

/// Two reliable channels connected through a [`SimulatedLink`].
pub struct Loopback {
    pub client: ReliableChannel,
    pub server: ReliableChannel,
    pub link: SimulatedLink,
    /// Transport errors collected by [`Loopback::step`], drained with
    /// [`Loopback::take_errors`].
    errors: Vec<(Direction, TransportError)>,
}

impl Loopback {
    pub fn new(channel: ReliableChannelConfig, link: LinkConfig, seed: u32) -> Self {
        Self {
            client: ReliableChannel::new(channel.clone()),
            server: ReliableChannel::new(channel),
            link: SimulatedLink::new(link, seed),
            errors: Vec::new(),
        }
    }

    /// Advances time by `dt`, emits pending datagrams in both directions and
    /// delivers everything that is due.
    pub fn step(&mut self, dt: f64) {
        self.link.advance(dt);
        let now = self.link.now();
        for datagram in self.client.poll_outgoing(now) {
            self.link.send(Direction::AtoB, datagram);
        }
        for datagram in self.server.poll_outgoing(now) {
            self.link.send(Direction::BtoA, datagram);
        }
        for (direction, bytes) in self.link.deliver() {
            let result = match direction {
                Direction::AtoB => self.server.receive(&bytes, now),
                Direction::BtoA => self.client.receive(&bytes, now),
            };
            if let Err(error) = result {
                // A malformed datagram is dropped exactly like UDP would, but
                // pressure/disconnect errors are kept for the caller. The
                // buffer is bounded so an undrained loop cannot grow forever.
                if self.errors.len() < MAX_LOOPBACK_ERRORS {
                    self.errors.push((direction, error));
                }
            }
        }
    }

    /// Errors raised since the last call: datagrams the receiving channel
    /// rejected plus any latched channel conditions (e.g. peer unresponsive).
    ///
    /// Retention between calls is bounded, so an undrained [`Loopback`] cannot
    /// grow without limit; later errors are coalesced away rather than kept.
    pub fn take_errors(&mut self) -> Vec<(Direction, TransportError)> {
        let mut out = std::mem::take(&mut self.errors);
        if let Some(error) = self.client.take_error() {
            out.push((Direction::AtoB, error));
        }
        if let Some(error) = self.server.take_error() {
            out.push((Direction::BtoA, error));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interest::InterestConfig;
    use crate::messages::NetMessage;
    use crate::replication::{plan_packets, ReplicationConfig};
    use crate::snapshot::Snapshot;
    use crate::state::{EntityKind, EntityState};
    use ow_math::Vec3;

    fn channel() -> ReliableChannelConfig {
        ReliableChannelConfig {
            rto_base: 0.05,
            rto_min: 0.01,
            rto_max: 0.5,
            ..ReliableChannelConfig::default()
        }
    }

    #[test]
    fn in_order_delivery_without_loss() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"one".to_vec()).unwrap();
        sender.queue(b"two".to_vec()).unwrap();

        let datagrams = sender.poll_outgoing(0.0);
        assert_eq!(datagrams.len(), 2);
        for d in datagrams {
            receiver.receive(&d, 0.0).unwrap();
        }
        assert_eq!(
            receiver.take_delivered(),
            vec![b"one".to_vec(), b"two".to_vec()]
        );
    }

    #[test]
    fn acks_clear_pending_packets() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"payload".to_vec()).unwrap();
        let data = sender.poll_outgoing(0.0);
        receiver.receive(&data[0], 0.01).unwrap();
        let ack = receiver.poll_outgoing(0.01);
        assert_eq!(ack.len(), 1);
        sender.receive(&ack[0], 0.02).unwrap();
        assert_eq!(sender.pending_count(), 0);
        assert_eq!(sender.stats().acked, 1);
        assert!(sender.stats().rtt_ms > 0.0);
    }

    #[test]
    fn out_of_order_is_buffered_until_the_gap_fills() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"zero".to_vec()).unwrap();
        sender.queue(b"one".to_vec()).unwrap();
        let datagrams = sender.poll_outgoing(0.0);
        receiver.receive(&datagrams[1], 0.0).unwrap();
        assert_eq!(receiver.take_delivered(), Vec::<Vec<u8>>::new());
        receiver.receive(&datagrams[0], 0.0).unwrap();
        assert_eq!(
            receiver.take_delivered(),
            vec![b"zero".to_vec(), b"one".to_vec()]
        );
    }

    #[test]
    fn duplicates_are_suppressed() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"once".to_vec()).unwrap();
        let datagrams = sender.poll_outgoing(0.0);
        receiver.receive(&datagrams[0], 0.0).unwrap();
        receiver.receive(&datagrams[0], 0.001).unwrap();
        assert_eq!(receiver.take_delivered(), vec![b"once".to_vec()]);
        assert_eq!(receiver.stats().duplicates, 1);
    }

    #[test]
    fn retransmission_recovers_a_lost_datagram() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"lost then found".to_vec()).unwrap();

        let first = sender.poll_outgoing(0.0);
        assert_eq!(first.len(), 1);
        // The datagram is dropped on the floor.
        let rto = sender.rto();
        let retry = sender.poll_outgoing(rto + 0.001);
        assert_eq!(retry.len(), 1);
        assert_eq!(sender.stats().retransmitted, 1);

        receiver.receive(&retry[0], rto + 0.01).unwrap();
        assert_eq!(receiver.take_delivered(), vec![b"lost then found".to_vec()]);
    }

    #[test]
    fn loopback_delivers_everything_in_order_under_loss_and_reorder() {
        let mut loopback = Loopback::new(
            channel(),
            LinkConfig {
                latency: 0.02,
                jitter: 0.01,
                loss: 0.2,
                duplicate: 0.1,
                reorder: 0.03,
            },
            0xDEAD_BEEF,
        );
        let messages: Vec<Vec<u8>> = (0..40u32)
            .map(|i| format!("message-{i:03}").into_bytes())
            .collect();
        for message in &messages {
            loopback.client.queue(message.clone()).unwrap();
        }

        let mut received = Vec::new();
        for _ in 0..4000 {
            loopback.step(1.0 / 120.0);
            received.extend(loopback.server.take_delivered());
            if received.len() == messages.len() {
                break;
            }
        }
        assert_eq!(received, messages);
        // Let the final acknowledgements drain before checking the sender queue.
        for _ in 0..300 {
            loopback.step(1.0 / 120.0);
        }
        assert_eq!(loopback.client.pending_count(), 0);

        let transport = loopback.client.stats();
        let link = loopback.link.stats();
        assert!(transport.retransmitted > 0, "loss must force retransmits");
        assert!(link.dropped > 0, "the link must actually drop packets");
    }

    #[test]
    fn udp_endpoints_exchange_a_datagram() {
        let a = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let b = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let peer = b.local_addr().unwrap();
        a.send_to(b"hello udp", peer).unwrap();

        let mut buffer = [0u8; 64];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match b.recv_from(&mut buffer) {
                Ok((n, from)) => {
                    assert_eq!(&buffer[..n], b"hello udp");
                    assert_eq!(from, a.local_addr().unwrap());
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "datagram never arrived"
                    );
                    std::thread::yield_now();
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    #[test]
    fn malformed_datagrams_are_rejected() {
        let mut channel = ReliableChannel::new(channel());
        assert_eq!(
            channel.receive(b"garbage", 0.0),
            Err(TransportError::ProtocolMismatch)
        );
        assert_eq!(
            channel.receive(&[0x31, 0x54, 0x47, 0x46], 0.0),
            Err(TransportError::Malformed)
        );
    }

    /// Fuzz-style pin for the datagram parser: deterministic pseudo-random
    /// bytes of every short length must never panic, whatever they decode to.
    #[test]
    fn arbitrary_datagrams_never_panic_the_receiver() {
        let mut seed = 0x1234_5678u32;
        let mut receiver = ReliableChannel::new(channel());
        for len in 0..=128usize {
            for _ in 0..16 {
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    bytes.push((seed >> 24) as u8);
                }
                let _ = receiver.receive(&bytes, 0.0);
            }
        }
    }

    #[test]
    fn oversized_payloads_are_rejected() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig {
            max_payload: 8,
            ..channel()
        });
        assert!(matches!(
            channel.queue(vec![0u8; 9]),
            Err(TransportError::PayloadTooLarge { .. })
        ));
    }

    #[test]
    fn send_queue_is_bounded_by_datagrams_and_bytes() {
        let mut by_count = ReliableChannel::new(ReliableChannelConfig {
            max_queued_datagrams: 2,
            ..channel()
        });
        by_count.queue(vec![1]).unwrap();
        by_count.queue(vec![2]).unwrap();
        assert_eq!(by_count.queued_len(), 2);
        assert_eq!(
            by_count.queue(vec![3]),
            Err(TransportError::QueueFull { queued: 2, max: 2 })
        );

        let mut by_bytes = ReliableChannel::new(ReliableChannelConfig {
            max_queued_bytes: 5,
            ..channel()
        });
        by_bytes.queue(vec![0; 3]).unwrap();
        assert_eq!(
            by_bytes.queue(vec![0; 3]),
            Err(TransportError::QueueFull { queued: 3, max: 5 })
        );
        by_bytes.queue(vec![0; 2]).unwrap();
        assert_eq!(by_bytes.queued_bytes(), 5);
        assert!(by_bytes.queue(vec![0]).is_err());
    }

    #[test]
    fn in_flight_data_is_bounded_and_leaves_the_queue_intact() {
        let mut by_count = ReliableChannel::new(ReliableChannelConfig {
            max_pending_datagrams: 2,
            ..channel()
        });
        for i in 0..5u8 {
            by_count.queue(vec![i]).unwrap();
        }
        assert_eq!(by_count.poll_outgoing(0.0).len(), 2);
        assert_eq!(by_count.pending_count(), 2);
        assert_eq!(
            by_count.queued_len(),
            3,
            "payloads beyond the pending cap stay queued"
        );

        // A payload that cannot fit in flight is not dequeued.
        let mut by_bytes = ReliableChannel::new(ReliableChannelConfig {
            max_pending_bytes: 3,
            ..channel()
        });
        by_bytes.queue(vec![0; 2]).unwrap();
        by_bytes.queue(vec![0; 2]).unwrap();
        assert_eq!(by_bytes.poll_outgoing(0.0).len(), 1);
        assert_eq!(by_bytes.pending_bytes(), 2);
        assert_eq!(by_bytes.queued_len(), 1);
    }

    #[test]
    fn unacknowledged_data_expires_and_reports_the_peer_unresponsive() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig {
            max_pending_lifetime: 1.0,
            ..channel()
        });
        channel.queue(b"stuck".to_vec()).unwrap();
        assert_eq!(channel.poll_outgoing(0.0).len(), 1);
        assert_eq!(channel.pending_count(), 1);
        assert!(channel.poll_outgoing(2.0).is_empty());
        assert_eq!(channel.pending_count(), 0);
        assert_eq!(channel.take_error(), Some(TransportError::PeerUnresponsive));
        assert_eq!(channel.take_error(), None, "the error is reported once");
    }

    #[test]
    fn pending_expiry_latches_the_channel_dead() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig {
            max_pending_lifetime: 1.0,
            ..channel()
        });
        channel.queue(b"stuck".to_vec()).unwrap();
        assert_eq!(channel.poll_outgoing(0.0).len(), 1);
        assert!(channel.poll_outgoing(2.0).is_empty());

        assert!(channel.is_failed());
        assert_eq!(channel.pending_bytes(), 0, "accounting follows the drop");
        assert_eq!(
            channel.queue(b"more".to_vec()),
            Err(TransportError::PeerUnresponsive)
        );
        // Even if the caller ignores the error, the channel stays quiet.
        assert!(channel.poll_outgoing(3.0).is_empty());
    }

    #[test]
    fn retransmit_give_up_latches_the_channel_dead() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig {
            max_retransmits: 1,
            ..channel()
        });
        channel.queue(b"lost".to_vec()).unwrap();
        assert_eq!(channel.poll_outgoing(0.0).len(), 1);

        // Never acknowledged: the RTO retransmission gives up and latches.
        let rto = channel.rto();
        assert!(channel.poll_outgoing(rto + 0.001).is_empty());
        assert!(channel.is_failed());
        assert_eq!(channel.pending_bytes(), 0);
        assert_eq!(channel.take_error(), Some(TransportError::PeerUnresponsive));
        assert_eq!(
            channel.queue(b"more".to_vec()),
            Err(TransportError::PeerUnresponsive)
        );
    }

    #[test]
    fn sequence_exhaustion_latches_the_sender_instead_of_wrapping() {
        let mut channel = ReliableChannel::new(channel());
        // The last sequence is never allocated: wrapping would reuse sequence
        // numbers that the peer's window arithmetic cannot distinguish.
        channel.next_sequence = u32::MAX;
        channel.queue(b"last".to_vec()).unwrap();
        assert!(channel.poll_outgoing(0.0).is_empty());
        assert!(channel.is_failed());
        assert_eq!(
            channel.take_error(),
            Some(TransportError::SequenceExhausted)
        );
        assert_eq!(
            channel.queued_len(),
            1,
            "no payload is dequeued at the ceiling"
        );
        assert_eq!(
            channel.queue(b"more".to_vec()),
            Err(TransportError::PeerUnresponsive)
        );
    }

    #[test]
    fn sequence_latch_waits_until_a_payload_actually_needs_a_sequence() {
        let mut channel = ReliableChannel::new(channel());
        channel.next_sequence = u32::MAX;
        // Nothing queued: there is no sequence to consume, so the channel must
        // stay usable for retransmissions and ACK retirement.
        assert!(channel.poll_outgoing(0.0).is_empty());
        assert!(!channel.is_failed());
        assert_eq!(channel.take_error(), None);

        // Only a payload that would actually allocate a sequence latches it.
        channel.queue(b"last".to_vec()).unwrap();
        assert!(channel.poll_outgoing(0.0).is_empty());
        assert!(channel.is_failed());
        assert_eq!(
            channel.take_error(),
            Some(TransportError::SequenceExhausted)
        );
        assert_eq!(channel.queued_len(), 1, "the payload is never dequeued");
    }

    #[test]
    fn sequence_latch_does_not_suppress_retransmits_of_the_last_in_flight() {
        let mut channel = ReliableChannel::new(channel());
        channel.next_sequence = u32::MAX;
        channel.pending.insert(
            u32::MAX - 1,
            SentPacket {
                payload: b"last".to_vec(),
                first_sent: 0.0,
                last_sent: 0.0,
                attempts: 1,
                sack_evidence: 0,
                fast_retransmit: false,
            },
        );
        channel.pending_byte_count = 4;

        let rto = channel.rto();
        let out = channel.poll_outgoing(rto + 0.001);
        assert_eq!(out.len(), 1, "the last in-flight packet is retransmitted");
        assert!(!channel.is_failed());
        assert_eq!(channel.take_error(), None);
        assert_eq!(
            channel.pending_count(),
            1,
            "the packet stays pending for its ACK"
        );
    }

    #[test]
    fn sequence_exhaustion_latches_the_receiver_instead_of_wrapping() {
        let mut channel = ReliableChannel::new(channel());
        channel.next_expected = u32::MAX;
        // A payload buffered exactly at the ceiling would wrap next_expected.
        channel.received.insert(u32::MAX, vec![1u8]);
        assert!(channel.take_delivered().is_empty());
        assert!(channel.is_failed());
        assert_eq!(
            channel.take_error(),
            Some(TransportError::SequenceExhausted)
        );
        assert_eq!(channel.next_expected(), u32::MAX);
    }

    #[test]
    fn empty_payloads_are_rejected() {
        let mut channel = ReliableChannel::new(channel());
        assert_eq!(channel.queue(Vec::new()), Err(TransportError::EmptyPayload));
        assert_eq!(channel.queued_len(), 0);
        assert!(channel.poll_outgoing(0.0).is_empty());
    }

    #[test]
    fn payloads_that_can_never_fit_in_flight_are_rejected_at_queue_time() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig {
            max_pending_bytes: 2,
            ..channel()
        });
        assert_eq!(
            channel.queue(vec![0; 3]),
            Err(TransportError::PayloadTooLarge { size: 3, max: 2 })
        );
        channel.queue(vec![0; 2]).unwrap();
        assert_eq!(channel.poll_outgoing(0.0).len(), 1);
    }

    #[test]
    fn byte_accounting_follows_queue_and_pending() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(vec![0; 10]).unwrap();
        assert_eq!(sender.queued_bytes(), 10);

        let datagrams = sender.poll_outgoing(0.0);
        assert_eq!(sender.queued_bytes(), 0);
        assert_eq!(sender.pending_bytes(), 10);

        receiver.receive(&datagrams[0], 0.01).unwrap();
        let ack = receiver.poll_outgoing(0.01);
        sender.receive(&ack[0], 0.02).unwrap();
        assert_eq!(sender.pending_bytes(), 0);
        assert_eq!(sender.pending_count(), 0);
    }

    #[test]
    fn buffered_duplicates_are_acked_even_when_delivered_is_full() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(ReliableChannelConfig {
            max_delivered: 1,
            ..channel()
        });
        sender.queue(vec![0]).unwrap();
        sender.queue(vec![1]).unwrap();
        let datagrams = sender.poll_outgoing(0.0);
        assert_eq!(datagrams.len(), 2);

        // Sequence 1 arrives first and is buffered out of order.
        receiver.receive(&datagrams[1], 0.0).unwrap();
        // Sequence 0 fills the single delivered slot.
        receiver.receive(&datagrams[0], 0.0).unwrap();
        assert_eq!(receiver.delivered_count(), 1);

        // A retransmitted duplicate of the buffered packet is ACKed, not
        // refused by the delivered cap.
        receiver.receive(&datagrams[1], 0.0).unwrap();
        assert_eq!(receiver.stats().duplicates, 1);
        let ack = receiver.poll_outgoing(0.1);
        let header = decode_datagram(&ack[0]).unwrap().header;
        assert_eq!(header.ack, 1, "the duplicate must update the ACK");
    }

    #[test]
    fn degenerate_configs_are_clamped_to_progress() {
        let defaults = ReliableChannelConfig::default();
        let mut clamped = ReliableChannel::new(ReliableChannelConfig {
            max_payload: 0,
            max_queued_bytes: 0,
            max_pending_bytes: 0,
            rto_base: 0.0,
            rto_min: 2.0,
            rto_max: 1.0,
            receive_window: 0,
            max_outgoing_per_poll: 0,
            max_queued_datagrams: 0,
            max_pending_datagrams: 0,
            max_delivered: 0,
            max_datagrams_per_receive: 0,
            max_pending_lifetime: f64::NAN,
            ..channel()
        });
        let config = clamped.config();
        assert_eq!(config.max_payload, 1);
        assert_eq!(config.max_queued_bytes, 1);
        assert_eq!(config.max_pending_bytes, 1);
        assert_eq!(config.receive_window, 1);
        assert_eq!(config.max_outgoing_per_poll, 1);
        assert_eq!(config.max_queued_datagrams, 1);
        assert_eq!(config.max_pending_datagrams, 1);
        assert_eq!(config.max_delivered, 1);
        assert_eq!(config.max_datagrams_per_receive, 1);
        assert_eq!(config.max_pending_lifetime, defaults.max_pending_lifetime);
        assert_eq!(config.rto_base, defaults.rto_base);
        assert_eq!(config.rto_min, 2.0);
        assert!(
            config.rto_max >= config.rto_min,
            "RTO bounds must stay ordered"
        );

        // One byte still moves end to end, and the first RTT sample must not
        // panic in `f64::clamp`.
        clamped.queue(vec![0]).unwrap();
        let datagram = clamped.poll_outgoing(1.0).pop().unwrap();
        let mut receiver = ReliableChannel::new(channel());
        receiver.receive(&datagram, 1.01).unwrap();
        let ack = receiver.poll_outgoing(1.02).pop().unwrap();
        clamped.receive(&ack, 1.03).unwrap();
        assert_eq!(clamped.rto(), 2.0);

        let negative = ReliableChannel::new(ReliableChannelConfig {
            max_pending_lifetime: -1.0,
            ..channel()
        });
        assert_eq!(
            negative.config().max_pending_lifetime,
            defaults.max_pending_lifetime
        );

        let nan_rto = ReliableChannel::new(ReliableChannelConfig {
            rto_min: f64::NAN,
            rto_max: f64::NAN,
            ..channel()
        });
        assert!(nan_rto.config().rto_min <= nan_rto.config().rto_max);
    }

    #[test]
    fn delivered_payloads_are_capped_until_the_application_drains() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(ReliableChannelConfig {
            max_delivered: 2,
            ..channel()
        });
        for i in 0..4u8 {
            sender.queue(vec![i]).unwrap();
        }
        let mut datagrams = Vec::new();
        let mut now = 0.0;
        while datagrams.len() < 4 {
            now += 0.1;
            datagrams.extend(sender.poll_outgoing(now));
        }
        for datagram in &datagrams[..2] {
            receiver.receive(datagram, 0.0).unwrap();
        }
        assert_eq!(receiver.delivered_count(), 2);
        assert_eq!(
            receiver.receive(&datagrams[2], 0.0),
            Err(TransportError::DeliveredFull {
                delivered: 2,
                max: 2
            })
        );
        assert_eq!(receiver.take_delivered().len(), 2);
        assert_eq!(receiver.delivered_count(), 0);
        receiver.receive(&datagrams[2], 0.0).unwrap();
        assert_eq!(receiver.take_delivered(), vec![vec![2u8]]);
    }

    #[test]
    fn incoming_payloads_over_max_payload_are_rejected() {
        let mut sender = ReliableChannel::new(ReliableChannelConfig {
            max_payload: 64,
            ..channel()
        });
        let mut receiver = ReliableChannel::new(ReliableChannelConfig {
            max_payload: 8,
            ..channel()
        });
        sender.queue(vec![7u8; 32]).unwrap();
        let datagram = sender.poll_outgoing(0.0).pop().unwrap();
        assert_eq!(
            receiver.receive(&datagram, 0.0),
            Err(TransportError::PayloadTooLarge { size: 32, max: 8 })
        );
        assert!(receiver.take_delivered().is_empty());
    }

    #[test]
    fn oversized_datagrams_still_process_their_ack() {
        let mut sender = ReliableChannel::new(ReliableChannelConfig {
            max_payload: 8,
            ..channel()
        });
        let mut receiver = ReliableChannel::new(channel());
        sender.queue(b"data".to_vec()).unwrap();
        let data = sender.poll_outgoing(0.0).pop().unwrap();
        receiver.receive(&data, 0.01).unwrap();
        let ack = receiver.poll_outgoing(0.01).pop().unwrap();
        assert_eq!(sender.pending_count(), 1);

        // Same ACK header, padded with a payload the sender must refuse.
        let mut oversized = ack[..HEADER_BYTES].to_vec();
        oversized.extend_from_slice(&[0u8; 32]);
        assert_eq!(
            sender.receive(&oversized, 0.02),
            Err(TransportError::PayloadTooLarge { size: 32, max: 8 })
        );
        assert_eq!(
            sender.pending_count(),
            0,
            "the ACK must retire the packet even when the payload is refused"
        );
    }

    #[test]
    fn udp_link_exposes_channel_errors() {
        let local = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let peer = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let mut link = UdpLink::from_endpoint(
            local,
            peer_addr,
            ReliableChannelConfig {
                max_pending_lifetime: 1.0,
                ..channel()
            },
        );
        link.queue(b"stuck".to_vec()).unwrap();
        link.poll(0.0).unwrap();
        link.poll(2.0).unwrap();
        assert_eq!(link.take_error(), Some(TransportError::PeerUnresponsive));
        assert_eq!(link.take_error(), None);
    }

    #[test]
    fn loopback_surfaces_receive_pressure() {
        let mut loopback = Loopback::new(
            ReliableChannelConfig {
                max_delivered: 1,
                ..channel()
            },
            LinkConfig::default(),
            0x11,
        );
        for i in 0..4u8 {
            loopback.client.queue(vec![i]).unwrap();
        }
        let mut reported = Vec::new();
        for _ in 0..200 {
            loopback.step(1.0 / 120.0);
            reported.extend(loopback.take_errors());
            if reported
                .iter()
                .any(|(_, error)| matches!(error, TransportError::DeliveredFull { .. }))
            {
                break;
            }
        }
        assert!(
            reported
                .iter()
                .any(|(direction, error)| *direction == Direction::AtoB
                    && matches!(error, TransportError::DeliveredFull { .. })),
            "step must surface the receiver's pressure: {reported:?}"
        );
    }

    #[test]
    fn loopback_error_collection_is_bounded() {
        let mut loopback = Loopback::new(
            ReliableChannelConfig {
                max_delivered: 1,
                ..channel()
            },
            LinkConfig::default(),
            0x22,
        );
        for i in 0..4u8 {
            loopback.client.queue(vec![i]).unwrap();
        }
        // Never drain: retransmissions of refused datagrams must not grow the
        // error collection without bound.
        for _ in 0..600 {
            loopback.step(1.0 / 120.0);
        }
        let errors = loopback.take_errors();
        assert!(!errors.is_empty());
        assert!(
            errors.len() <= MAX_LOOPBACK_ERRORS,
            "collected {} errors",
            errors.len()
        );
    }

    #[test]
    fn udp_receive_processes_a_bounded_number_of_datagrams_per_call() {
        let sender = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let receiver = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let sender_addr = sender.local_addr().unwrap();
        let receiver_addr = receiver.local_addr().unwrap();
        let mut link = UdpLink::from_endpoint(
            receiver,
            sender_addr,
            ReliableChannelConfig {
                max_datagrams_per_receive: 3,
                ..channel()
            },
        );
        for _ in 0..10 {
            sender.send_to(b"x", receiver_addr).unwrap();
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut total = 0;
        while total < 10 {
            let count = link.receive(0.0).unwrap();
            assert!(count <= 3, "one receive call handled {count} datagrams");
            total += count;
            if count == 0 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "datagrams never arrived"
                );
                std::thread::yield_now();
            }
        }
    }

    #[test]
    fn udp_link_exposes_delivered_full() {
        let sender_endpoint = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let receiver_endpoint = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let sender_addr = sender_endpoint.local_addr().unwrap();
        let receiver_addr = receiver_endpoint.local_addr().unwrap();
        let mut sender = UdpLink::from_endpoint(sender_endpoint, receiver_addr, channel());
        let mut receiver = UdpLink::from_endpoint(
            receiver_endpoint,
            sender_addr,
            ReliableChannelConfig {
                max_delivered: 1,
                ..channel()
            },
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);

        // First payload fills the single delivered slot.
        sender.queue(vec![0]).unwrap();
        sender.poll(0.0).unwrap();
        while receiver.channel().delivered_count() == 0 {
            receiver.receive(0.0).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "first datagram never arrived"
            );
            std::thread::yield_now();
        }

        // The second cannot be buffered: the link must report the pressure.
        sender.queue(vec![1]).unwrap();
        sender.poll(0.1).unwrap();
        let mut seen = None;
        while seen.is_none() {
            receiver.receive(0.0).unwrap();
            seen = receiver.take_error();
            if seen.is_none() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "delivered pressure was never reported"
                );
                std::thread::yield_now();
            }
        }
        assert!(
            matches!(seen, Some(TransportError::DeliveredFull { .. })),
            "expected delivered pressure, got {seen:?}"
        );
    }

    /// Anyone who can reach the port can write a datagram bigger than
    /// `max_payload`, and according to the address filter that datagram may
    /// even come from a host that is not the peer. Winsock reports the
    /// resulting truncated read as `WSAEMSGSIZE`; before this pin that error
    /// escaped [`UdpLink::receive`] and killed the call site's session. It has
    /// to be a reported drop that leaves the link working.
    #[test]
    fn an_oversized_datagram_is_reported_and_does_not_fail_the_link() {
        let a = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let b = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let addr_a = a.local_addr().unwrap();
        let addr_b = b.local_addr().unwrap();
        let config = ReliableChannelConfig {
            max_payload: 64,
            ..channel()
        };
        let mut sender = UdpLink::from_endpoint(a, addr_b, config.clone());
        let mut receiver = UdpLink::from_endpoint(b, addr_a, config);

        // A third party, not the peer, writes well past the buffer size.
        let foreign = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        foreign.send_to(&vec![0xEE; 4096], addr_b).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut reported = None;
        while reported.is_none() {
            receiver
                .receive(0.0)
                .expect("an oversized datagram must not fail the link");
            reported = receiver.take_error();
            assert!(
                std::time::Instant::now() < deadline,
                "the dropped datagram was never reported"
            );
            std::thread::yield_now();
        }
        assert!(
            matches!(reported, Some(TransportError::PayloadTooLarge { .. })),
            "expected a size report, got {reported:?}"
        );

        // Liveness: the peer's next payload still arrives.
        let payload = vec![7u8; 32];
        sender.queue(payload.clone()).unwrap();
        sender.poll(0.0).unwrap();
        loop {
            receiver
                .receive(0.0)
                .expect("the link must keep working after a dropped datagram");
            let delivered = receiver.take_delivered();
            if !delivered.is_empty() {
                assert_eq!(delivered, vec![payload]);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the link stopped delivering after the oversized datagram"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn udp_receives_payloads_larger_than_the_old_fixed_buffer() {
        let a = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let b = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let addr_a = a.local_addr().unwrap();
        let addr_b = b.local_addr().unwrap();
        let config = ReliableChannelConfig {
            max_payload: 3000,
            ..channel()
        };
        let mut sender = UdpLink::from_endpoint(a, addr_b, config.clone());
        let mut receiver = UdpLink::from_endpoint(b, addr_a, config);
        let payload = vec![0xAB; 3000];
        sender.queue(payload.clone()).unwrap();
        sender.poll(0.0).unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            receiver.receive(0.0).unwrap();
            let delivered = receiver.take_delivered();
            if !delivered.is_empty() {
                assert_eq!(delivered, vec![payload]);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "large datagram never arrived"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn delta_planner_flows_through_the_reliable_channel() {
        let known = Snapshot::new(1);
        let current = Snapshot::from_entities(
            2,
            (0..20u32).map(|id| {
                (
                    id,
                    EntityState {
                        kind: EntityKind::Ped,
                        position: Vec3::new(id as f32, 0.0, 0.0),
                        health: 100,
                        ..EntityState::default()
                    },
                )
            }),
        );
        let replication = ReplicationConfig {
            interest: InterestConfig {
                radius: 100.0,
                max_entities: 64,
            },
            max_entities_per_packet: 8,
        };
        let plan = plan_packets(&known, &current, Vec3::ZERO, &replication);
        assert!(plan.packets.len() > 1);

        let mut loopback = Loopback::new(
            channel(),
            LinkConfig {
                latency: 0.02,
                jitter: 0.005,
                loss: 0.15,
                duplicate: 0.05,
                reorder: 0.01,
            },
            7,
        );
        for packet in &plan.packets {
            loopback
                .client
                .queue(NetMessage::Delta(packet.clone()).encode().unwrap())
                .unwrap();
        }

        let mut world = known;
        let mut messages = Vec::new();
        for _ in 0..4000 {
            loopback.step(1.0 / 120.0);
            messages.extend(loopback.server.take_delivered());
            if messages.len() == plan.packets.len() {
                break;
            }
        }
        assert_eq!(messages.len(), plan.packets.len());
        for message in messages {
            match NetMessage::decode(&message).unwrap() {
                NetMessage::Delta(delta) => world.apply_delta(&delta).unwrap(),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(world.len(), 20);
        assert_eq!(world.tick, 2);
    }

    #[test]
    fn congestion_window_slow_starts_then_halves_and_adds() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());

        sender.queue(b"a".to_vec()).unwrap();
        let data = sender.poll_outgoing(0.0);
        assert_eq!(data.len(), 1);
        receiver.receive(&data[0], 0.01).unwrap();
        let ack = receiver.poll_outgoing(0.01);
        let before = sender.cwnd();
        sender.receive(&ack[0], 0.02).unwrap();
        // Slow start: each acknowledged segment opens the window by one.
        assert!((sender.cwnd() - (before + 1.0)).abs() < 1e-9);

        // A lost packet times out: the window halves and enters avoidance.
        sender.queue(b"b".to_vec()).unwrap();
        let lost = sender.poll_outgoing(0.03);
        assert_eq!(lost.len(), 1);
        let before_loss = sender.cwnd();
        let rto = sender.rto();
        let retry = sender.poll_outgoing(0.03 + rto + 0.001);
        assert_eq!(retry.len(), 1);
        assert_eq!(sender.stats().retransmitted, 1);
        let halved = (before_loss * 0.5).max(MIN_CWND);
        assert!((sender.cwnd() - halved).abs() < 1e-9);

        // The retransmission is acknowledged: growth is now additive (< 1 per ack).
        receiver.receive(&retry[0], 0.04).unwrap();
        let ack = receiver.poll_outgoing(0.04);
        sender.receive(&ack[0], 0.05).unwrap();
        assert!(sender.cwnd() > halved);
        assert!(sender.cwnd() - halved < 1.0);
    }

    #[test]
    fn fast_retransmit_resends_the_hole_on_sack_evidence() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        for i in 0..5u8 {
            sender.queue(vec![i]).unwrap();
        }
        let datagrams = {
            let mut datagrams = Vec::new();
            let mut now = 0.0;
            while datagrams.len() < 5 {
                now += 0.01;
                datagrams.extend(sender.poll_outgoing(now));
            }
            datagrams
        };
        assert_eq!(datagrams.len(), 5);

        // Sequence 1 is lost; everything else arrives and is selectively acked.
        receiver.receive(&datagrams[0], 0.01).unwrap();
        let ack = receiver.poll_outgoing(0.011);
        sender.receive(&ack[0], 0.012).unwrap();
        for index in [2usize, 3] {
            receiver.receive(&datagrams[index], 0.02).unwrap();
            let ack = receiver.poll_outgoing(0.021);
            sender.receive(&ack[0], 0.022).unwrap();
        }
        assert_eq!(sender.stats().retransmitted, 0);
        let before = sender.cwnd();
        assert!(before > INITIAL_CWND);

        // The third selective-ack report triggers a fast retransmit long
        // before the RTO would.
        receiver.receive(&datagrams[4], 0.02).unwrap();
        let ack = receiver.poll_outgoing(0.021);
        sender.receive(&ack[0], 0.022).unwrap();
        assert!(
            sender.cwnd() < before,
            "fast retransmit must halve the window"
        );
        assert!(sender.cwnd() >= MIN_CWND);

        let out = sender.poll_outgoing(0.03);
        assert_eq!(out.len(), 1);
        let decoded = decode_datagram(&out[0]).unwrap();
        assert_eq!(decoded.header.sequence, 1);
        assert_eq!(decoded.payload, &[1u8]);
        assert_eq!(sender.stats().retransmitted, 1);
    }

    #[test]
    fn pacing_budget_bounds_each_poll() {
        let mut sender = ReliableChannel::new(channel());
        let mut receiver = ReliableChannel::new(channel());
        for i in 0..200u32 {
            sender.queue(i.to_be_bytes().to_vec()).unwrap();
        }
        // The first poll only spends the initial burst, not the whole window.
        let first = sender.poll_outgoing(0.0);
        assert_eq!(first.len(), INITIAL_PACING_TOKENS as usize);

        let mut now = 0.0;
        let mut delivered = 0usize;
        let mut max_per_poll = 0usize;
        for _ in 0..4000 {
            now += 1.0 / 120.0;
            let budget = sender.refill_pacing(now);
            let datagrams = sender.poll_outgoing(now);
            assert!(
                datagrams.len() <= budget,
                "poll sent {} datagrams with a {budget}-datagram budget",
                datagrams.len()
            );
            max_per_poll = max_per_poll.max(datagrams.len());
            for datagram in datagrams {
                receiver.receive(&datagram, now + 0.01).unwrap();
            }
            for ack in receiver.poll_outgoing(now + 0.011) {
                sender.receive(&ack, now + 0.02).unwrap();
            }
            delivered += receiver.take_delivered().len();
            if delivered == 200 {
                break;
            }
        }
        assert_eq!(delivered, 200);
        // Pacing spreads the queue: no poll ever dumps everything at once.
        assert!(max_per_poll < 200, "pacing did not spread the sends");
    }

    #[test]
    fn congestion_window_grows_over_a_lossless_link() {
        let mut loopback = Loopback::new(channel(), LinkConfig::default(), 0x1234);
        for i in 0..100u32 {
            loopback.client.queue(i.to_be_bytes().to_vec()).unwrap();
        }
        let mut received = 0;
        for _ in 0..4000 {
            loopback.step(1.0 / 120.0);
            received += loopback.server.take_delivered().len();
            if received == 100 {
                break;
            }
        }
        assert_eq!(received, 100);
        assert!(loopback.client.cwnd() > INITIAL_CWND);
        assert_eq!(loopback.client.stats().dropped, 0);
    }

    #[test]
    fn congestion_window_halves_on_loss_and_recovers_over_a_lossy_link() {
        let mut loopback = Loopback::new(channel(), LinkConfig::default(), 0x5EED);
        for i in 0..2000u32 {
            loopback.client.queue(i.to_be_bytes().to_vec()).unwrap();
        }
        // Grow the window on a clean link first.
        for _ in 0..150 {
            loopback.step(1.0 / 120.0);
            loopback.server.take_delivered();
        }
        let grown = loopback.client.cwnd();
        assert!(
            grown > INITIAL_CWND,
            "window must grow without loss: {grown}"
        );

        // The link starts dropping: the window must shrink.
        loopback.link.config.loss = 0.3;
        let mut low: Option<f64> = None;
        for _ in 0..4000 {
            loopback.step(1.0 / 120.0);
            loopback.server.take_delivered();
            let cwnd = loopback.client.cwnd();
            if cwnd < grown * 0.75 {
                low = Some(cwnd);
                break;
            }
        }
        let low = low.expect("loss must shrink the window");
        assert!(low <= grown * 0.75);

        // With the loss gone the window must climb again.
        loopback.link.config.loss = 0.0;
        let mut recovered = false;
        for _ in 0..4000 {
            loopback.step(1.0 / 120.0);
            loopback.server.take_delivered();
            if loopback.client.cwnd() > low * 1.25 {
                recovered = true;
                break;
            }
        }
        assert!(recovered, "the window must recover after loss");
        assert!(loopback.client.stats().acked > 0);
    }
}

// ---------------------------------------------------------------------------
// Header authentication pins (`security-net` #4)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod header_auth_tests {
    use super::*;
    use crate::crypto::Aead;
    use crate::rustcrypto::ChaCha20Poly1305Aead;
    use std::time::Instant;

    /// A fixed session key, standing in for one a handshake would derive.
    const SESSION_KEY: [u8; 32] = [0x5A; 32];

    /// A client/server pair with both directions keyed, as a session installs them.
    fn keyed_pair() -> (ReliableChannel, ReliableChannel) {
        let c2s = derive_header_key(&SESSION_KEY, HeaderDirection::ClientToServer).unwrap();
        let s2c = derive_header_key(&SESSION_KEY, HeaderDirection::ServerToClient).unwrap();
        let mut client = ReliableChannel::new(ReliableChannelConfig::default());
        let mut server = ReliableChannel::new(ReliableChannelConfig::default());
        assert!(client.set_header_auth(&c2s, &s2c));
        assert!(server.set_header_auth(&s2c, &c2s));
        (client, server)
    }

    /// Queues one payload and returns the single datagram it leaves as.
    fn sent(channel: &mut ReliableChannel, payload: &[u8], now: f64) -> Vec<u8> {
        channel.queue(payload.to_vec()).unwrap();
        let mut out = channel.poll_outgoing(now);
        assert_eq!(out.len(), 1, "expected exactly one datagram");
        out.remove(0)
    }

    fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
        mac.update(message);
        let mut tag = [0u8; 32];
        tag.copy_from_slice(&mac.finalize().into_bytes());
        tag
    }

    fn hex(text: &str) -> [u8; 32] {
        assert_eq!(text.len(), 64, "one SHA-256 digest");
        let mut out = [0u8; 32];
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("hex");
        }
        out
    }

    /// The primitive is checked against the standard, not against itself.
    #[test]
    fn hmac_sha256_matches_rfc_4231_vectors() {
        // Case 2, the "Jefe" vector: key shorter than the hash block.
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?"),
            hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
        // Case 6: a 131-byte key, which exercises the hashed-key path.
        assert_eq!(
            hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            hex("60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54")
        );
    }

    /// Every authenticated byte is authenticated: one bit anywhere in the header
    /// is rejected, and nothing about the receiver changes.
    ///
    /// The four magic bytes are rejected earlier, by the framing check, with
    /// `ProtocolMismatch` (or `UnsupportedVersion` if a rewrite lands exactly on
    /// the plain magic) rather than by the tag: that is still a rejection with no
    /// state change, and it is the honest name for "this is not a tagged
    /// datagram". Bytes 4..20 are the ones only the tag protects.
    #[test]
    fn a_mutated_header_byte_is_rejected_before_any_state_changes() {
        for offset in 0..HEADER_BYTES {
            let (mut client, mut server) = keyed_pair();
            let wire = sent(&mut client, b"payload", 0.0);
            let mut forged = wire.clone();
            forged[offset] ^= 0x01;

            let expected = if offset < 4 {
                TransportError::ProtocolMismatch
            } else {
                TransportError::UnauthenticatedHeader
            };
            let before = server.stats();
            assert_eq!(
                server.receive(&forged, 0.01),
                Err(expected),
                "byte {offset} of the header must be rejected"
            );
            assert_eq!(server.stats(), before, "byte {offset}: no state change");
            assert_eq!(server.next_expected(), 0);
            assert!(server.take_delivered().is_empty());

            // Control leg: the same datagram, unmodified, is accepted and
            // delivered, so the pin cannot pass by refusing everything.
            server.receive(&wire, 0.02).unwrap();
            assert_eq!(server.take_delivered(), vec![b"payload".to_vec()]);
        }
    }

    /// The payload length is part of the authenticated boundary.
    #[test]
    fn a_changed_payload_length_is_rejected() {
        let (mut client, mut server) = keyed_pair();
        let wire = sent(&mut client, b"payload", 0.0);

        let mut short = wire.clone();
        short.pop();
        assert_eq!(
            server.receive(&short, 0.0),
            Err(TransportError::UnauthenticatedHeader)
        );

        let mut long = wire.clone();
        long.push(0);
        assert_eq!(
            server.receive(&long, 0.0),
            Err(TransportError::UnauthenticatedHeader)
        );
        assert_eq!(server.next_expected(), 0);

        server.receive(&wire, 0.0).unwrap();
        assert_eq!(server.take_delivered(), vec![b"payload".to_vec()]);
    }

    /// The item's own attack: a forged cumulative ack must not retire in-flight
    /// data, and the untagged framing is where that attack lives.
    #[test]
    fn a_forged_cumulative_ack_cannot_retire_in_flight_data() {
        let (mut client, mut server) = keyed_pair();
        let wire = sent(&mut client, b"in flight", 0.0);
        assert_eq!(client.pending_count(), 1);

        // The peer accepts the genuine datagram (control leg).
        server.receive(&wire, 0.01).unwrap();
        assert_eq!(server.take_delivered(), vec![b"in flight".to_vec()]);

        // Forge: claim that everything up to u32::MAX has arrived. Believed, this
        // retires the entire in-flight window.
        let mut forged = wire.clone();
        forged[8..12].copy_from_slice(&0u32.to_le_bytes());
        forged[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        let before = client.stats();
        assert_eq!(
            client.receive(&forged, 1.0),
            Err(TransportError::UnauthenticatedHeader)
        );
        assert_eq!(
            client.pending_count(),
            1,
            "a rejected header must not retire in-flight data"
        );
        assert_eq!(
            client.stats(),
            before,
            "a rejected header changes no counters"
        );

        // Failing-first: the same forgery on an untagged channel retires the
        // packet, which is the behaviour the tag check above prevents.
        let mut plain = ReliableChannel::new(ReliableChannelConfig::default());
        let mut plain_wire = sent(&mut plain, b"in flight", 0.0);
        assert_eq!(plain.pending_count(), 1);
        plain_wire[8..12].copy_from_slice(&0u32.to_le_bytes());
        plain_wire[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        plain.receive(&plain_wire, 1.0).unwrap();
        assert_eq!(
            plain.pending_count(),
            0,
            "without a header tag the forged ack retires the window"
        );
    }

    /// The two directions are separate keys, so a datagram cannot be reflected.
    #[test]
    fn a_reflected_datagram_is_rejected() {
        let (mut client, mut server) = keyed_pair();
        let wire = sent(&mut client, b"reflected", 0.0);
        assert_eq!(
            client.receive(&wire, 0.0),
            Err(TransportError::UnauthenticatedHeader),
            "a client must not accept its own client-to-server datagram"
        );
        server.receive(&wire, 0.0).unwrap();
        assert_eq!(server.take_delivered(), vec![b"reflected".to_vec()]);
    }

    /// The old framing is refused by name on a keyed channel, and still works on
    /// an unkeyed one (the netplay path).
    #[test]
    fn an_untagged_datagram_is_a_named_version_error_on_a_keyed_channel() {
        let (mut client, _server) = keyed_pair();
        let tagged = sent(&mut client, b"current", 0.0);
        assert_eq!(tagged[0..4], PROTOCOL_MAGIC.to_le_bytes());

        let mut plain_sender = ReliableChannel::new(ReliableChannelConfig::default());
        let plain = sent(&mut plain_sender, b"legacy", 0.0);
        assert_eq!(plain[0..4], PLAIN_PROTOCOL_MAGIC.to_le_bytes());
        assert_ne!(
            PROTOCOL_MAGIC, PLAIN_PROTOCOL_MAGIC,
            "the two framings must never share a magic"
        );

        let (_client2, mut keyed_receiver) = keyed_pair();
        let before = keyed_receiver.stats();
        assert_eq!(
            keyed_receiver.receive(&plain, 0.0),
            Err(TransportError::UnsupportedVersion {
                magic: PLAIN_PROTOCOL_MAGIC
            })
        );
        assert_eq!(keyed_receiver.stats(), before);
        assert_eq!(keyed_receiver.next_expected(), 0);

        // Control leg: an unkeyed channel accepts the untagged framing, which is
        // what the prologue's netplay path speaks.
        let mut plain_receiver = ReliableChannel::new(ReliableChannelConfig::default());
        plain_receiver.receive(&plain, 0.0).unwrap();
        assert_eq!(plain_receiver.take_delivered(), vec![b"legacy".to_vec()]);
    }

    /// No key state is silently "keyed with nothing".
    #[test]
    fn a_missing_or_short_key_leaves_the_channel_named_plain() {
        let mut channel = ReliableChannel::new(ReliableChannelConfig::default());
        assert_eq!(channel.header_auth_state(), HeaderAuthState::Plain);
        assert!(!channel.set_header_auth(&[], &[0u8; HEADER_KEY_BYTES]));
        assert!(!channel.set_header_auth(&[0u8; 8], &[0u8; HEADER_KEY_BYTES]));
        assert!(!channel.set_header_auth(&[0u8; HEADER_KEY_BYTES], &[]));
        assert_eq!(
            channel.header_auth_state(),
            HeaderAuthState::Plain,
            "a refused install must not change the framing"
        );

        let wire = sent(&mut channel, b"plain", 0.0);
        assert_eq!(wire.len(), HEADER_BYTES + 5);
        assert_eq!(wire[0..4], PLAIN_PROTOCOL_MAGIC.to_le_bytes());

        // A tagged datagram offered to a keyless channel is refused, not parsed.
        let (mut keyed, _) = keyed_pair();
        let tagged = sent(&mut keyed, b"tagged", 0.0);
        assert_eq!(
            channel.receive(&tagged, 0.0),
            Err(TransportError::ProtocolMismatch)
        );
        assert!(channel.take_delivered().is_empty());
    }

    /// Bytes and CPU on the wire, measured rather than estimated.
    #[test]
    fn header_tag_cost_is_measured() {
        let (mut client, _server) = keyed_pair();
        let mut plain = ReliableChannel::new(ReliableChannelConfig::default());

        let full = sent(&mut client, &[0x11u8; 1200], 0.0);
        let small = sent(&mut client, &[0x11u8; 64], 0.0);
        let plain_full = sent(&mut plain, &[0x11u8; 1200], 0.0);

        // The overhead is exactly the tag; nothing else moved.
        assert_eq!(full.len(), HEADER_BYTES + HEADER_TAG_BYTES + 1200);
        assert_eq!(small.len(), HEADER_BYTES + HEADER_TAG_BYTES + 64);
        assert_eq!(plain_full.len(), HEADER_BYTES + 1200);

        // An ACK-only datagram carries the full overhead too.
        let (mut peer, _) = keyed_pair();
        let ack_only = sent(&mut peer, b"x", 0.0);
        assert_eq!(ack_only.len(), HEADER_BYTES + HEADER_TAG_BYTES + 1);

        let c2s = derive_header_key(&SESSION_KEY, HeaderDirection::ClientToServer).unwrap();
        let mac = HeaderMac::new(&c2s).unwrap();
        let header = header_bytes(
            PacketHeader {
                sequence: 7,
                ack: 5,
                ack_bits: 0x0f0f_0f0f,
                cumulative_ack: 4,
            },
            true,
        );
        let rounds = 20_000usize;

        let start = Instant::now();
        let mut sink = 0u8;
        for _ in 0..rounds {
            sink ^= mac.tag(&header, 1200)[0];
        }
        let tag_ns = start.elapsed().as_nanos() as f64 / rounds as f64;

        let tag = mac.tag(&header, 1200);
        let start = Instant::now();
        for _ in 0..rounds {
            assert!(mac.verify(&header, 1200, &tag));
        }
        let verify_ns = start.elapsed().as_nanos() as f64 / rounds as f64;

        // Yardstick: the AEAD the session already pays per frame.
        let aead = ChaCha20Poly1305Aead::new();
        let key = vec![0x22u8; 32];
        let nonce = [0u8; 12];
        let body = vec![0x33u8; 1200];
        let start = Instant::now();
        for _ in 0..rounds {
            let sealed = aead.seal(&key, &nonce, b"aad", &body);
            assert!(!sealed.is_empty());
            sink ^= sealed[0];
        }
        let seal_ns = start.elapsed().as_nanos() as f64 / rounds as f64;

        println!(
            "header tag cost: {} bytes/datagram; tag {:.0} ns, verify {:.0} ns, \
             ChaCha20-Poly1305 seal of 1200 B {:.0} ns (per frame, {rounds} rounds)",
            HEADER_TAG_BYTES, tag_ns, verify_ns, seal_ns
        );
        assert_ne!(sink, 0xF0, "the measurement loop must have run");
    }
}
