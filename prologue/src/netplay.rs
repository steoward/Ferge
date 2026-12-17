//! Two-peer netplay driver.
//!
//! This is the missing link between the `ow_net` replication crate and the game
//! binary: `ow_net` owns the wire format, the delta codec and the reliable
//! channels, and this module owns the *session* — which peer is authoritative,
//! how a fixed tick turns into a snapshot, and how a received delta is applied
//! to a caller-owned entity list.
//!
//! # Contract
//!
//! * The host is authoritative: it calls [`NetplaySession::snapshot`] with its
//!   own entity list once per tick and sends the resulting delta against the last
//!   baseline it sent. The peer never authors world state.
//! * The peer calls [`NetplaySession::poll`] each frame, and the decoded deltas
//!   are accumulated into an internal [`Snapshot`]. [`NetplaySession::apply_remote`]
//!   copies that state into the caller's entity list.
//! * A join never waits for world state to consider the session live: while it
//!   has not heard from the host it sends a bounded liveness probe
//!   ([`PROBE_INTERVAL_TICKS`] apart), and the host answers each probe with a
//!   ping echo. A ping carries no state and is never applied to the remote
//!   snapshot, so a host with an empty world still connects a join, and a later
//!   first entity still arrives as an ordinary delta.
//! * Both sides share one tick counter ([`NetplaySession::tick`]) that advances
//!   from the caller's clock through [`NetplaySession::advance`]; the delta
//!   carries the tick so a peer can tell a stale packet from a fresh one.
//! * Single-player is untouched: [`NetplayMode::Disabled`] sessions own no
//!   transport, produce no events and refuse to author state.
//!
//! # Honest limits
//!
//! * Two peers only. There is no server loop, no matchmaking and no relay.
//! * Snapshot replication only: no interest management, no priority, no
//!   compression beyond the field-mask delta, and no client-side prediction or
//!   reconciliation. A peer renders the last state it received, so remote
//!   entities lag by one round trip.
//! * `local_input` buffers opaque bytes. There is no input protocol in
//!   `ow_net` and this module does not invent one; a caller that wants input
//!   replication must encode and send it itself.
//! * No NAT traversal, no encryption beyond what the transport's reliable
//!   channel already provides, and no guarantee a peer is who it claims to be.
//! * The in-process transport ([`NetplaySession::pair`]) is for tests and demos:
//!   it is deterministic and lossless only to the extent its own
//!   [`SimulatedLink`](ow_net::transport::SimulatedLink) configuration says.

use std::cell::RefCell;
use std::fmt;
use std::net::SocketAddr;
use std::rc::Rc;

use ow_math::Vec3;
use ow_net::messages::NetMessage;
use ow_net::serialize::NetError;
use ow_net::snapshot::Snapshot;
use ow_net::state::{EntityFlags, EntityKind, EntityState};
use ow_net::transport::{
    LinkConfig, Loopback, ReliableChannelConfig, TransportError, UdpLink,
};

/// Default snapshot rate. The engine's fixed step is 60 Hz, so the wire carries
/// every other tick by default.
pub const DEFAULT_TICK_RATE: f64 = 30.0;

/// Upper bound on a session's tick rate, so a hostile config cannot ask for an
/// absurd number of ticks per second.
pub const MAX_TICK_RATE: f64 = 240.0;

/// Upper bound on replicated entities per snapshot.
pub const MAX_NETPLAY_ENTITIES: usize = 64;

/// Upper bound on buffered local input, in bytes.
pub const MAX_INPUT_BYTES: usize = 256;

/// How many ticks a join waits between liveness probes while it has not heard
/// from the host yet.
///
/// A probe is a `Ping`, not world state: at most one is queued per interval,
/// the host answers each one with a single echo, and the receiver never applies
/// it to the remote snapshot. At the default 30 Hz this is one probe per second.
pub const PROBE_INTERVAL_TICKS: u32 = 30;

/// Which end of a two-peer session this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetplayMode {
    /// Netplay is off: single-player behaviour, no transport, no ticks.
    Disabled,
    /// This peer is authoritative and sends snapshots.
    Host,
    /// This peer receives snapshots and applies them to its own entities.
    Join,
}

impl NetplayMode {
    pub fn is_enabled(self) -> bool {
        self != NetplayMode::Disabled
    }

    /// True when this end is allowed to author world state.
    pub fn is_authoritative(self) -> bool {
        self == NetplayMode::Host
    }
}

/// Session configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct NetplayConfig {
    pub mode: NetplayMode,
    /// Local bind address for the UDP transport, e.g. `0.0.0.0:0`.
    pub bind: String,
    /// The other peer's UDP address. Required unless the mode is disabled or the
    /// session is built with [`NetplaySession::pair`].
    pub peer: Option<SocketAddr>,
    /// Snapshots per second.
    pub tick_rate: f64,
    /// Maximum number of replicated entities.
    pub max_entities: usize,
}

impl Default for NetplayConfig {
    fn default() -> Self {
        Self {
            mode: NetplayMode::Disabled,
            bind: "0.0.0.0:0".to_string(),
            peer: None,
            tick_rate: DEFAULT_TICK_RATE,
            max_entities: MAX_NETPLAY_ENTITIES,
        }
    }
}

impl NetplayConfig {
    /// A disabled (single-player) configuration.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// A host configuration that sends to `peer`.
    pub fn host(peer: SocketAddr) -> Self {
        Self {
            mode: NetplayMode::Host,
            peer: Some(peer),
            ..Self::default()
        }
    }

    /// A joining configuration that sends to `peer`.
    pub fn join(peer: SocketAddr) -> Self {
        Self {
            mode: NetplayMode::Join,
            peer: Some(peer),
            ..Self::default()
        }
    }

    /// Rejects a configuration this module cannot honour.
    pub fn validate(&self) -> Result<(), NetplayError> {
        if !self.mode.is_enabled() {
            return Ok(());
        }
        if !self.tick_rate.is_finite() || self.tick_rate < 1.0 || self.tick_rate > MAX_TICK_RATE {
            return Err(NetplayError::InvalidConfig(
                "tick_rate must be finite and within 1..=240",
            ));
        }
        if self.max_entities == 0 || self.max_entities > MAX_NETPLAY_ENTITIES {
            return Err(NetplayError::InvalidConfig(
                "max_entities must be within 1..=MAX_NETPLAY_ENTITIES",
            ));
        }
        if self.bind.trim().is_empty() {
            return Err(NetplayError::InvalidConfig("bind address is empty"));
        }
        if self.peer.is_none() {
            return Err(NetplayError::InvalidConfig("peer address is required"));
        }
        Ok(())
    }
}

/// One replicated entity, in engine units.
///
/// `kind` and `model` are the wire identity the host authored: a joining peer
/// keeps them so the renderer can draw the entity as what it is instead of a
/// generic object. [`Self::new`] defaults to an object with model `0`, which is
/// what the prologue's own player entity has always been.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetplayEntity {
    pub id: u32,
    pub kind: EntityKind,
    pub model: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    /// Facing angle in radians, wrapped into `0..TAU` on the wire.
    pub yaw: f32,
}

impl NetplayEntity {
    pub fn new(id: u32, position: Vec3, velocity: Vec3, yaw: f32) -> Self {
        Self {
            id,
            kind: EntityKind::Object,
            model: 0,
            position,
            velocity,
            yaw,
        }
    }

    /// The same entity with its replicated kind set.
    pub fn with_kind(mut self, kind: EntityKind) -> Self {
        self.kind = kind;
        self
    }

    /// The same entity with its replicated model id set.
    pub fn with_model(mut self, model: u32) -> Self {
        self.model = model;
        self
    }

    /// The wire form of this entity.
    pub fn to_state(self) -> EntityState {
        EntityState {
            kind: self.kind,
            model: self.model,
            position: finite_or_zero(self.position),
            velocity: finite_or_zero(self.velocity),
            heading: wrap_heading(self.yaw),
            health: 100,
            flags: EntityFlags::default(),
        }
    }

    /// The engine form of a received entity.
    pub fn from_state(id: u32, state: &EntityState) -> Self {
        Self {
            id,
            kind: state.kind,
            model: state.model,
            position: state.position,
            velocity: state.velocity,
            yaw: state.heading,
        }
    }
}

/// Something the session observed while pumping the transport.
///
/// A dead link is not an event: [`NetplaySession::poll`] reports it as
/// [`NetplayError::Transport`] and the caller ends the session. There is
/// deliberately no `Disconnected` variant, so the error stays the one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetplayEvent {
    /// The peer was first heard from: a delta or a liveness ping arrived.
    Connected,
    /// A received delta was applied to the remote snapshot.
    Delta {
        tick: u32,
        added: usize,
        updated: usize,
        removed: usize,
    },
}

/// Everything that can go wrong in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetplayError {
    /// The operation needs netplay but the session is disabled.
    Disabled,
    /// The configuration was rejected; the string states the rule.
    InvalidConfig(&'static str),
    /// The local socket could not be bound.
    Bind(String),
    /// The reliable channel reported a condition (pressure, disconnect, ...).
    Transport(TransportError),
    /// A received or produced message was malformed.
    Codec(NetError),
    /// A snapshot exceeded the configured entity cap.
    TooManyEntities { count: usize, cap: usize },
    /// A snapshot carried duplicate entity ids.
    DuplicateEntity(u32),
    /// Local input exceeded [`MAX_INPUT_BYTES`].
    InputTooLarge(usize),
}

impl fmt::Display for NetplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetplayError::Disabled => write!(f, "netplay is disabled"),
            NetplayError::InvalidConfig(rule) => write!(f, "invalid netplay config: {rule}"),
            NetplayError::Bind(message) => write!(f, "cannot bind netplay socket: {message}"),
            NetplayError::Transport(error) => write!(f, "netplay transport error: {error:?}"),
            NetplayError::Codec(error) => write!(f, "netplay codec error: {error:?}"),
            NetplayError::TooManyEntities { count, cap } => {
                write!(f, "netplay snapshot has {count} entities, cap is {cap}")
            }
            NetplayError::DuplicateEntity(id) => write!(f, "netplay snapshot repeats id {id}"),
            NetplayError::InputTooLarge(len) => {
                write!(f, "netplay input is {len} bytes, cap is {MAX_INPUT_BYTES}")
            }
        }
    }
}

impl std::error::Error for NetplayError {}

impl From<TransportError> for NetplayError {
    fn from(error: TransportError) -> Self {
        NetplayError::Transport(error)
    }
}

impl From<NetError> for NetplayError {
    fn from(error: NetError) -> Self {
        NetplayError::Codec(error)
    }
}

/// Which half of an in-process [`Loopback`] this session owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Client,
    Server,
}

/// Where the bytes go.
enum Transport {
    /// Single-player: no transport at all.
    Offline,
    /// Two sessions in one process sharing a simulated link.
    InProcess {
        link: Rc<RefCell<Loopback>>,
        side: Side,
    },
    /// A real UDP socket with a reliable channel on top.
    Udp(Box<UdpLink>),
}

/// One end of a two-peer session.
pub struct NetplaySession {
    mode: NetplayMode,
    tick_rate: f64,
    max_entities: usize,
    transport: Transport,
    tick: u32,
    accumulator: f64,
    last_now: Option<f64>,
    /// State the host last sent; deltas are computed against it.
    baseline: Snapshot,
    /// State received from the host.
    remote: Snapshot,
    input: Vec<u8>,
    connected: bool,
    /// Tick of the last liveness probe this join queued, if any.
    last_probe_tick: Option<u32>,
    /// Datagrams the transport discards without the session ending.
    ///
    /// A peer address is not authenticated, so anything that reaches the socket
    /// must be able to be ignored: malformed, oversized and codec-rejected
    /// datagrams are counted here instead of returning an error that would stop
    /// the frame.
    dropped_datagrams: u64,
}

impl NetplaySession {
    /// Builds a session for `config`.
    ///
    /// A disabled config returns an inert session and never touches the
    /// network. An enabled config binds a UDP socket and targets
    /// [`NetplayConfig::peer`].
    pub fn new(config: &NetplayConfig) -> Result<Self, NetplayError> {
        config.validate()?;
        let transport = if config.mode.is_enabled() {
            let peer = config
                .peer
                .ok_or(NetplayError::InvalidConfig("peer address is required"))?;
            let link = UdpLink::bind(&config.bind, peer, ReliableChannelConfig::default())
                .map_err(|error| NetplayError::Bind(error.to_string()))?;
            Transport::Udp(Box::new(link))
        } else {
            Transport::Offline
        };
        Ok(Self::with_transport(config, transport))
    }

    /// Builds two sessions wired to each other in this process.
    ///
    /// This is the deterministic transport used by tests and by the two-window
    /// demo; it never touches a socket.
    pub fn pair(tick_rate: f64, max_entities: usize) -> Result<(Self, Self), NetplayError> {
        let link = Rc::new(RefCell::new(Loopback::new(
            ReliableChannelConfig::default(),
            LinkConfig::default(),
            0x5eed_1234,
        )));
        let host_config = NetplayConfig {
            mode: NetplayMode::Host,
            peer: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
            tick_rate,
            max_entities,
            ..NetplayConfig::default()
        };
        host_config.validate()?;
        let host = Self::with_transport(
            &host_config,
            Transport::InProcess {
                link: Rc::clone(&link),
                side: Side::Server,
            },
        );
        let join_config = NetplayConfig {
            mode: NetplayMode::Join,
            ..host_config
        };
        let join = Self::with_transport(
            &join_config,
            Transport::InProcess {
                link,
                side: Side::Client,
            },
        );
        Ok((host, join))
    }

    fn with_transport(config: &NetplayConfig, transport: Transport) -> Self {
        Self {
            mode: config.mode,
            tick_rate: config.tick_rate,
            max_entities: config.max_entities,
            transport,
            tick: 0,
            accumulator: 0.0,
            last_now: None,
            baseline: Snapshot::new(0),
            remote: Snapshot::new(0),
            input: Vec::new(),
            connected: false,
            last_probe_tick: None,
            dropped_datagrams: 0,
        }
    }

    /// Datagrams the transport discarded without the session ending.
    ///
    /// Nothing surfaces as an error for these, so this counter is the only way
    /// a caller can tell "the peer stopped sending" from "every packet is being
    /// rejected".
    pub fn dropped_datagrams(&self) -> u64 {
        self.dropped_datagrams
    }

    pub fn mode(&self) -> NetplayMode {
        self.mode
    }

    /// True once the peer has been heard from (a delta or a liveness ping).
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// The tick this session is on.
    pub fn tick(&self) -> u32 {
        self.tick
    }

    /// The tick of the last state received from the host.
    pub fn remote_tick(&self) -> u32 {
        self.remote.tick
    }

    /// Number of entities currently held for the remote world.
    pub fn remote_len(&self) -> usize {
        self.remote.len()
    }

    /// Advances the fixed-tick counter from the caller's clock.
    ///
    /// Returns how many ticks were consumed. A non-finite or backwards `now`
    /// advances nothing, so a stalled clock cannot spin the counter.
    pub fn advance(&mut self, now: f64) -> Result<u32, NetplayError> {
        if !self.mode.is_enabled() {
            return Ok(0);
        }
        if !now.is_finite() {
            return Ok(0);
        }
        let Some(previous) = self.last_now else {
            self.last_now = Some(now);
            return Ok(0);
        };
        let elapsed = now - previous;
        self.last_now = Some(now);
        if elapsed <= 0.0 {
            return Ok(0);
        }
        self.accumulator += elapsed * self.tick_rate;
        let steps = self.accumulator.floor();
        if steps < 1.0 {
            return Ok(0);
        }
        self.accumulator -= steps;
        let steps = steps.min(u32::MAX as f64) as u32;
        self.tick = self.tick.wrapping_add(steps);
        Ok(steps)
    }

    /// Pumps the transport and returns whatever the session observed.
    ///
    /// Call this once per frame before [`Self::apply_remote`]. A datagram that
    /// arrives but cannot be used is counted in [`Self::dropped_datagrams`] and
    /// skipped; only conditions that mean the link itself is dead come back as
    /// an error. A join that has not heard from the host yet also queues a
    /// liveness probe here (see [`PROBE_INTERVAL_TICKS`]); the host echoes it.
    pub fn poll(&mut self, now: f64) -> Result<Vec<NetplayEvent>, NetplayError> {
        let mut events = Vec::new();
        if !self.mode.is_enabled() {
            return Ok(events);
        }
        let datagrams = self.drain_transport(now)?;
        for bytes in datagrams {
            let message = match NetMessage::decode(&bytes) {
                Ok(message) => message,
                Err(_) => {
                    // Delivered, but not a netplay message: a codec mismatch
                    // (or an injected payload) is one lost datagram, not a
                    // reason to end the session. The counter keeps it visible.
                    self.dropped_datagrams = self.dropped_datagrams.saturating_add(1);
                    continue;
                }
            };
            match message {
                NetMessage::Delta(delta) => {
                    if self.remote.apply_delta(&delta).is_err() {
                        // A delta the snapshot refuses — an update for an entity
                        // this peer never received, or a field mask `ow_net` does
                        // not define — is one unusable datagram, not a dead link:
                        // `apply_delta` validates the whole delta before it
                        // mutates anything, so the previous state survives intact.
                        // Counted like every other unusable datagram (see
                        // `dropped_datagrams`) and skipped. Trusting it instead
                        // would let a forged update replace the authoritative
                        // state; returning an error would let one packet end the
                        // session.
                        self.dropped_datagrams = self.dropped_datagrams.saturating_add(1);
                        continue;
                    }
                    if !self.connected {
                        self.connected = true;
                        events.push(NetplayEvent::Connected);
                    }
                    events.push(NetplayEvent::Delta {
                        tick: delta.tick,
                        added: delta.added.len(),
                        updated: delta.updated.len(),
                        removed: delta.removed.len(),
                    });
                }
                NetMessage::Ping { id } => {
                    if !self.connected {
                        self.connected = true;
                        events.push(NetplayEvent::Connected);
                    }
                    if self.mode == NetplayMode::Host {
                        // The join probes and the host answers; echoing the id
                        // keeps the reply tied to its probe. A ping carries no
                        // state, so nothing is applied to the remote snapshot.
                        let reply = NetMessage::Ping { id }.encode()?;
                        // A failed echo is retried by the join's next probe.
                        let _ = self.queue(&reply);
                    }
                }
            }
        }
        self.maybe_probe()?;
        Ok(events)
    }

    /// Queues a liveness probe for a join that has not heard from the host.
    ///
    /// Probes are rate-limited to one per [`PROBE_INTERVAL_TICKS`] and stop as
    /// soon as the peer is heard from, so an empty world costs one small
    /// datagram per interval instead of silence forever. A probe carries no
    /// state: if the send queue is full it is simply retried on a later poll,
    /// while a channel that is already dead surfaces like any other terminal
    /// condition instead of being probed forever.
    fn maybe_probe(&mut self) -> Result<(), NetplayError> {
        if self.mode != NetplayMode::Join || self.connected {
            return Ok(());
        }
        if self
            .last_probe_tick
            .is_some_and(|last| self.tick.wrapping_sub(last) < PROBE_INTERVAL_TICKS)
        {
            return Ok(());
        }
        let bytes = NetMessage::Ping { id: self.tick }.encode()?;
        match self.queue(&bytes) {
            Ok(()) => {
                self.last_probe_tick = Some(self.tick);
                Ok(())
            }
            // Backpressure, not a dead link: the send queue clears as the
            // transport drains, so the probe is retried on a later poll.
            Err(NetplayError::Transport(TransportError::QueueFull { .. })) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Sends the authoritative state of `entities` at the current tick.
    ///
    /// Only the host may call this; the delta is computed against the state this
    /// host sent last, so repeated calls with unchanged entities send nothing,
    /// even when the tick has advanced. No state is repeated on the delta
    /// stream: liveness is the join's probe answered by a ping (see
    /// [`Self::poll`]), so an empty world still connects. A caller that needs a
    /// timeout for a host that stopped answering must still time it out itself.
    pub fn snapshot(&mut self, entities: &[NetplayEntity]) -> Result<bool, NetplayError> {
        if !self.mode.is_enabled() {
            return Err(NetplayError::Disabled);
        }
        if !self.mode.is_authoritative() {
            return Err(NetplayError::InvalidConfig("only the host authors snapshots"));
        }
        if entities.len() > self.max_entities {
            return Err(NetplayError::TooManyEntities {
                count: entities.len(),
                cap: self.max_entities,
            });
        }
        let mut current = Snapshot::new(self.tick);
        for entity in entities {
            if current.get(entity.id).is_some() {
                return Err(NetplayError::DuplicateEntity(entity.id));
            }
            current.insert(entity.id, entity.to_state());
        }
        let delta = current.delta_from(&self.baseline);
        if delta.change_count() == 0 {
            // The tick may have advanced, but the world did not change: an
            // empty delta carries no state, so it is not queued. The baseline
            // keeps the tick of the last state actually sent, which is what
            // `baseline_tick` means.
            return Ok(false);
        }
        let bytes = NetMessage::Delta(delta).encode()?;
        self.queue(&bytes)?;
        self.baseline = current;
        Ok(true)
    }

    /// Copies the last received authoritative state into `entities`.
    ///
    /// Entities present remotely are updated in place, remote entities missing
    /// locally are appended, and local entities unknown to the host are left
    /// alone (they are the caller's own). Returns how many entries changed.
    pub fn apply_remote(&mut self, entities: &mut Vec<NetplayEntity>) -> usize {
        let mut changed = 0;
        for (&id, state) in &self.remote.entities {
            let received = NetplayEntity::from_state(id, state);
            match entities.iter_mut().find(|entity| entity.id == id) {
                Some(slot) => {
                    if *slot != received {
                        *slot = received;
                        changed += 1;
                    }
                }
                None => {
                    entities.push(received);
                    changed += 1;
                }
            }
        }
        changed
    }

    /// Buffers opaque local input for the next tick.
    ///
    /// `ow_net` has no input protocol; this module stores and hands back the
    /// bytes so a caller can put them in its own delta or chat channel.
    pub fn local_input(&mut self, bytes: &[u8]) -> Result<(), NetplayError> {
        if !self.mode.is_enabled() {
            return Err(NetplayError::Disabled);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        if self.input.len() + bytes.len() > MAX_INPUT_BYTES {
            return Err(NetplayError::InputTooLarge(self.input.len() + bytes.len()));
        }
        self.input.extend_from_slice(bytes);
        Ok(())
    }

    /// Takes the buffered local input, leaving the buffer empty.
    pub fn take_input(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.input)
    }

    /// Queues `bytes` on the session's own channel.
    fn queue(&mut self, bytes: &[u8]) -> Result<(), NetplayError> {
        match &mut self.transport {
            Transport::Offline => Err(NetplayError::Disabled),
            Transport::InProcess { link, side } => {
                let side = *side;
                let mut loopback = link.borrow_mut();
                let channel = match side {
                    Side::Client => &mut loopback.client,
                    Side::Server => &mut loopback.server,
                };
                channel.queue(bytes.to_vec())?;
                Ok(())
            }
            Transport::Udp(link) => {
                link.queue(bytes.to_vec())?;
                Ok(())
            }
        }
    }

    /// Steps the transport to `now` and returns freshly delivered datagrams.
    ///
    /// Socket failures (bind/send/receive) stay fatal: they say nothing about a
    /// datagram and the link cannot make progress. Recorded channel conditions
    /// are split by [`is_discarded_datagram`].
    fn drain_transport(&mut self, now: f64) -> Result<Vec<Vec<u8>>, NetplayError> {
        match &mut self.transport {
            Transport::Offline => Ok(Vec::new()),
            Transport::InProcess { link, side } => {
                let side = *side;
                let mut loopback = link.borrow_mut();
                let link_now = loopback.link.now();
                if now.is_finite() && now > link_now {
                    loopback.step(now - link_now);
                }
                let delivered = match side {
                    Side::Client => loopback.client.take_delivered(),
                    Side::Server => loopback.server.take_delivered(),
                };
                drop(loopback);
                Ok(delivered)
            }
            Transport::Udp(link) => {
                link.poll(now)
                    .map_err(|error| NetplayError::Bind(error.to_string()))?;
                link.receive(now)
                    .map_err(|error| NetplayError::Bind(error.to_string()))?;
                if let Some(error) = link.take_error() {
                    if !is_discarded_datagram(&error) {
                        if matches!(error, TransportError::PeerUnresponsive) {
                            self.connected = false;
                        }
                        return Err(NetplayError::Transport(error));
                    }
                    // The transport already dropped this datagram; end nothing.
                    self.dropped_datagrams = self.dropped_datagrams.saturating_add(1);
                }
                Ok(link.take_delivered())
            }
        }
    }
}

impl fmt::Debug for NetplaySession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetplaySession")
            .field("mode", &self.mode)
            .field("tick", &self.tick)
            .field("connected", &self.connected)
            .field("remote_len", &self.remote.len())
            .finish()
    }
}

/// Whether a recorded transport condition describes one discarded datagram
/// rather than a channel that can no longer be used.
///
/// Only the conditions that mean the channel itself is dead stay fatal: an
/// unresponsive peer and an exhausted 32-bit sequence space both leave the link
/// unusable, so the session has to end and say so. Everything else on this list
/// is a single datagram the transport already dropped — malformed, oversized,
/// unqueueable — or local backpressure that clears when the application drains.
/// Treating those as fatal would let one packet end the session, and the peer
/// address is not authenticated, so the packet need not even come from the peer.
/// The wildcard is deliberate: an unknown condition stays fatal.
fn is_discarded_datagram(error: &TransportError) -> bool {
    matches!(
        error,
        TransportError::Malformed
            | TransportError::ProtocolMismatch
            | TransportError::PayloadTooLarge { .. }
            | TransportError::EmptyPayload
            | TransportError::QueueFull { .. }
            | TransportError::DeliveredFull { .. }
    )
}

/// Zeroes a non-finite vector so a broken caller cannot put NaN on the wire.
///
/// `ow_math::Vec3` has no aggregate `is_finite`, so every component is checked
/// and the whole vector is dropped if any one of them is not finite: a partially
/// sanitised position would still be wrong.
fn finite_or_zero(value: Vec3) -> Vec3 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() {
        value
    } else {
        Vec3::ZERO
    }
}

/// Wraps a heading into `0..TAU`, mapping a non-finite yaw to zero.
fn wrap_heading(yaw: f32) -> f32 {
    if yaw.is_finite() {
        yaw.rem_euclid(std::f32::consts::TAU)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_net::snapshot::{Delta, EntityDelta};
    use ow_net::state::FIELD_POSITION;

    fn entity(id: u32, x: f32) -> NetplayEntity {
        NetplayEntity::new(id, Vec3::new(x, 0.0, 0.0), Vec3::ZERO, 0.0)
    }

    #[test]
    fn a_disabled_session_owns_no_transport_and_authors_nothing() {
        let mut session = NetplaySession::new(&NetplayConfig::disabled()).unwrap();
        assert_eq!(session.mode(), NetplayMode::Disabled);
        assert_eq!(session.poll(1.0).unwrap(), Vec::new());
        assert_eq!(session.advance(1.0).unwrap(), 0);
        assert_eq!(session.snapshot(&[entity(1, 0.0)]), Err(NetplayError::Disabled));
        assert_eq!(session.local_input(&[1]), Err(NetplayError::Disabled));
        assert_eq!(session.take_input(), Vec::<u8>::new());
    }

    #[test]
    fn configuration_rules_are_enforced() {
        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.tick_rate = 0.0;
        assert!(matches!(
            config.validate(),
            Err(NetplayError::InvalidConfig(_))
        ));

        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.tick_rate = f64::NAN;
        assert!(config.validate().is_err());

        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.max_entities = 0;
        assert!(config.validate().is_err());

        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.max_entities = MAX_NETPLAY_ENTITIES + 1;
        assert!(config.validate().is_err());

        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.peer = None;
        assert!(config.validate().is_err());

        let mut config = NetplayConfig::host(SocketAddr::from(([127, 0, 0, 1], 9)));
        config.bind = "   ".to_string();
        assert!(config.validate().is_err());

        // The disabled configuration never needs a peer.
        assert!(NetplayConfig::disabled().validate().is_ok());
    }

    #[test]
    fn the_tick_counter_accumulates_and_ignores_bad_clocks() {
        let (mut host, _join) = NetplaySession::pair(30.0, 8).unwrap();
        assert_eq!(host.tick(), 0);
        assert_eq!(host.advance(10.0).unwrap(), 0);
        assert_eq!(host.tick(), 0);
        // 0.5 s at 30 Hz is 15 ticks.
        assert_eq!(host.advance(10.5).unwrap(), 15);
        assert_eq!(host.tick(), 15);
        // A backwards clock and a non-finite clock advance nothing.
        assert_eq!(host.advance(10.0).unwrap(), 0);
        assert_eq!(host.advance(f64::NAN).unwrap(), 0);
        assert_eq!(host.advance(f64::INFINITY).unwrap(), 0);
        assert_eq!(host.tick(), 15);
    }

    #[test]
    fn the_peer_applies_the_host_snapshot() {
        let (mut host, mut join) = NetplaySession::pair(30.0, 8).unwrap();
        assert_eq!(host.mode(), NetplayMode::Host);
        assert_eq!(join.mode(), NetplayMode::Join);

        let mut clock = 0.0;
        let sent = host.snapshot(&[entity(1, 1.0), entity(2, 2.0)]).unwrap();
        assert!(sent);
        assert_eq!(join.remote_len(), 0);

        // Pump both ends until the delta lands.
        let mut events = Vec::new();
        for _ in 0..64 {
            clock += 0.05;
            host.poll(clock).unwrap();
            events.extend(join.poll(clock).unwrap());
            if join.is_connected() {
                break;
            }
        }
        assert!(join.is_connected(), "peer never received the snapshot");
        assert_eq!(events.first(), Some(&NetplayEvent::Connected));

        let mut world = Vec::new();
        assert_eq!(join.apply_remote(&mut world), 2);
        assert_eq!(world.len(), 2);
        assert_eq!(world[0], entity(1, 1.0));
        assert_eq!(world[1], entity(2, 2.0));
        // Applying the same state again changes nothing.
        assert_eq!(join.apply_remote(&mut world), 0);
    }

    #[test]
    fn the_peer_updates_local_entities_in_place_and_keeps_its_own() {
        let (mut host, mut join) = NetplaySession::pair(30.0, 8).unwrap();
        host.snapshot(&[entity(7, 5.0)]).unwrap();
        let mut clock = 0.0;
        while !join.is_connected() && clock < 3.2 {
            clock += 0.05;
            host.poll(clock).unwrap();
            join.poll(clock).unwrap();
        }
        assert!(join.is_connected());

        let mut world = vec![entity(7, 0.0), entity(99, 42.0)];
        assert_eq!(join.apply_remote(&mut world), 1);
        assert_eq!(world[0].position.x, 5.0);
        // The caller's own entity is untouched.
        assert_eq!(world[1].position.x, 42.0);
    }

    #[test]
    fn an_unchanged_snapshot_sends_nothing() {
        let (mut host, _join) = NetplaySession::pair(30.0, 8).unwrap();
        assert!(host.snapshot(&[entity(1, 1.0)]).unwrap());
        assert!(!host.snapshot(&[entity(1, 1.0)]).unwrap());
        let mut moved = entity(1, 1.0);
        moved.position.y = 2.0;
        assert!(host.snapshot(&[moved]).unwrap());
    }

    /// A static world at advancing ticks must not put anything on the wire.
    ///
    /// The tick is metadata, not state: an empty delta used to be queued
    /// whenever the tick advanced, so an idle host sent one datagram per fixed
    /// step and the peer's remote tick moved for no state. The counts in the
    /// failure messages are the measurement: before the fix the 32-step loop
    /// queued 31 datagrams (the first step only seeds the clock) and the peer
    /// received the same number of empty deltas; after it, zero of each.
    #[test]
    fn an_unchanged_world_sends_nothing_even_as_the_tick_advances() {
        let (mut host, mut join) = NetplaySession::pair(30.0, 8).unwrap();
        let still = [entity(1, 1.0)];
        assert!(host.snapshot(&still).unwrap());

        // Deliver the first snapshot so the peer is connected and its clock is on.
        let mut clock = 0.0;
        while !join.is_connected() && clock < 3.2 {
            clock += 0.05;
            host.poll(clock).unwrap();
            join.poll(clock).unwrap();
        }
        assert!(join.is_connected(), "peer never received the snapshot");
        let remote_tick = join.remote_tick();
        let tick_before = host.tick();

        // 32 fixed steps with nothing changing: only the host tick advances.
        let mut queued = 0usize;
        let mut received = 0usize;
        for _ in 0..32 {
            clock += 0.05;
            host.advance(clock).unwrap();
            queued += usize::from(host.snapshot(&still).unwrap());
            host.poll(clock).unwrap();
            received += join
                .poll(clock)
                .unwrap()
                .iter()
                .filter(|event| matches!(event, NetplayEvent::Delta { .. }))
                .count();
        }
        assert!(
            host.tick() > tick_before,
            "the pin is meaningless unless the tick advanced"
        );
        assert_eq!(queued, 0, "a static world queued {queued} datagrams in 32 steps");
        assert_eq!(received, 0, "the peer received {received} empty deltas");
        assert_eq!(
            join.remote_tick(),
            remote_tick,
            "the remote tick must not move without state"
        );

        // A real change still goes out and applies after the long silence.
        let moved = entity(1, 2.0);
        assert!(host.snapshot(&[moved]).unwrap());
        let mut events = Vec::new();
        for _ in 0..64 {
            clock += 0.05;
            host.poll(clock).unwrap();
            events.extend(join.poll(clock).unwrap());
            if events
                .iter()
                .any(|event| matches!(event, NetplayEvent::Delta { .. }))
            {
                break;
            }
        }
        assert!(
            events.iter().any(|event| matches!(
                event,
                NetplayEvent::Delta {
                    added: 0,
                    updated: 1,
                    removed: 0,
                    ..
                }
            )),
            "the change after the silence must arrive as an update: {events:?}"
        );
        let mut world = Vec::new();
        assert_eq!(join.apply_remote(&mut world), 1);
        assert_eq!(world[0], moved);
    }

    /// An empty world must still connect a join.
    ///
    /// The host publishes nothing when its entity set is empty (an empty delta
    /// carries no state), so connection cannot depend on the first payload: the
    /// join probes the session and the host answers, which is a no-op for the
    /// remote snapshot. The first real entity afterwards still arrives.
    #[test]
    fn an_empty_world_still_connects_the_join() {
        let (mut host, mut join) = NetplaySession::pair(30.0, 8).unwrap();
        let mut clock = 0.0;
        let mut connected_after = None;
        for step in 0..64 {
            clock += 0.05;
            host.advance(clock).unwrap();
            join.advance(clock).unwrap();
            assert!(
                !host.snapshot(&[]).unwrap(),
                "an empty world has no state to send"
            );
            host.poll(clock).unwrap();
            let events = join.poll(clock).unwrap();
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, NetplayEvent::Delta { .. })),
                "an empty world must not put a delta on the wire: {events:?}"
            );
            if join.is_connected() {
                connected_after = Some(step);
                break;
            }
        }
        assert!(
            connected_after.is_some(),
            "an empty-world host must still let the join connect"
        );
        assert_eq!(join.remote_len(), 0, "a liveness ping must not apply anything");
        assert_eq!(
            join.remote_tick(),
            0,
            "a liveness ping must not move the remote tick"
        );

        // The first entity after the empty start still arrives as a delta.
        let first = entity(1, 3.0);
        assert!(host.snapshot(std::slice::from_ref(&first)).unwrap());
        let mut events = Vec::new();
        for _ in 0..64 {
            clock += 0.05;
            host.advance(clock).unwrap();
            join.advance(clock).unwrap();
            host.poll(clock).unwrap();
            events.extend(join.poll(clock).unwrap());
            if events
                .iter()
                .any(|event| matches!(event, NetplayEvent::Delta { .. }))
            {
                break;
            }
        }
        assert!(
            events.iter().any(|event| matches!(
                event,
                NetplayEvent::Delta {
                    added: 1,
                    updated: 0,
                    removed: 0,
                    ..
                }
            )),
            "the first entity must arrive after the empty start: {events:?}"
        );
        let mut world = Vec::new();
        join.apply_remote(&mut world);
        assert_eq!(world, vec![first]);
    }

    #[test]
    fn the_entity_cap_and_duplicate_ids_are_refused() {
        let (mut host, _join) = NetplaySession::pair(30.0, 2).unwrap();
        let too_many = [entity(1, 0.0), entity(2, 0.0), entity(3, 0.0)];
        assert_eq!(
            host.snapshot(&too_many),
            Err(NetplayError::TooManyEntities { count: 3, cap: 2 })
        );
        assert_eq!(
            host.snapshot(&[entity(4, 0.0), entity(4, 1.0)]),
            Err(NetplayError::DuplicateEntity(4))
        );
    }

    #[test]
    fn only_the_host_authors_snapshots() {
        let (_host, mut join) = NetplaySession::pair(30.0, 8).unwrap();
        assert!(matches!(
            join.snapshot(&[entity(1, 0.0)]),
            Err(NetplayError::InvalidConfig(_))
        ));
    }

    #[test]
    fn kind_and_model_round_trip_through_the_wire_state() {
        // The default constructor stays the generic object the prologue has
        // always replicated.
        let plain = NetplayEntity::new(1, Vec3::ZERO, Vec3::ZERO, 0.0);
        assert_eq!(plain.kind, EntityKind::Object);
        assert_eq!(plain.model, 0);

        let entity = NetplayEntity::new(
            9,
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::new(0.5, 0.0, -0.25),
            0.0,
        )
        .with_kind(EntityKind::Vehicle)
        .with_model(7);
        let state = entity.to_state();
        assert_eq!(state.kind, EntityKind::Vehicle);
        assert_eq!(state.model, 7);
        assert_eq!(NetplayEntity::from_state(9, &state), entity);
    }

    #[test]
    fn headings_are_wrapped_and_non_finite_state_is_neutralised() {
        let entity = NetplayEntity::new(
            1,
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
            -std::f32::consts::FRAC_PI_2,
        );
        let state = entity.to_state();
        assert_eq!(state.position, Vec3::ZERO);
        assert_eq!(state.velocity, Vec3::ZERO);
        assert!((state.heading - std::f32::consts::TAU * 0.75).abs() < 1e-4);
        assert_eq!(wrap_heading(f32::NAN), 0.0);
        assert_eq!(wrap_heading(std::f32::consts::TAU), 0.0);
    }

    #[test]
    fn local_input_is_bounded_and_drains() {
        let (mut host, _join) = NetplaySession::pair(30.0, 8).unwrap();
        host.local_input(&[1, 2, 3]).unwrap();
        assert_eq!(host.take_input(), vec![1, 2, 3]);
        assert_eq!(host.take_input(), Vec::<u8>::new());
        assert_eq!(host.local_input(&[]), Ok(()));

        let oversized = vec![0u8; MAX_INPUT_BYTES + 1];
        assert_eq!(
            host.local_input(&oversized),
            Err(NetplayError::InputTooLarge(MAX_INPUT_BYTES + 1))
        );
        // A rejected write leaves the buffer unchanged.
        assert_eq!(host.take_input(), Vec::<u8>::new());
    }

    #[test]
    fn errors_carry_a_readable_message() {
        let cases = [
            NetplayError::Disabled,
            NetplayError::InvalidConfig("rule"),
            NetplayError::Bind("socket".to_string()),
            NetplayError::TooManyEntities { count: 9, cap: 8 },
            NetplayError::DuplicateEntity(3),
            NetplayError::InputTooLarge(999),
        ];
        for error in cases {
            assert!(!error.to_string().is_empty());
        }
    }

    // -- Datagram drops at the consumer boundary ---------------------------

    /// A session on a real loopback UDP socket plus the far end, so a test can
    /// write bytes *as the peer*. `lifetime` is the channel's pending lifetime:
    /// small values let a test reach `PeerUnresponsive` without waiting.
    fn udp_session(
        mode: NetplayMode,
        lifetime: f64,
    ) -> (NetplaySession, ow_net::UdpEndpoint, SocketAddr) {
        let local = ow_net::UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let local_addr = local.local_addr().unwrap();
        let peer = ow_net::UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let config = NetplayConfig {
            mode,
            peer: Some(peer_addr),
            ..NetplayConfig::default()
        };
        let channel = ReliableChannelConfig {
            max_pending_lifetime: lifetime,
            rto_min: 0.01,
            rto_max: 0.05,
            ..ReliableChannelConfig::default()
        };
        let link = UdpLink::from_endpoint(local, peer_addr, channel);
        (
            NetplaySession::with_transport(&config, Transport::Udp(Box::new(link))),
            peer,
            local_addr,
        )
    }

    /// A peer address is not authenticated, so a datagram that reaches the
    /// socket must be droppable. Before this pin the transport error recording
    /// the drop came back as `NetplayError::Transport` and ended the frame.
    #[test]
    fn a_rejected_datagram_does_not_end_the_session() {
        let (mut session, peer, local_addr) = udp_session(NetplayMode::Join, 30.0);

        peer.send_to(b"not a ferge transport packet", local_addr).unwrap();
        let events = session
            .poll(1.0)
            .expect("a dropped datagram must not fail the frame");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(
            session.dropped_datagrams(),
            1,
            "the drop must be counted, not swallowed"
        );

        // The session keeps running: more garbage is more drops, not an error.
        peer.send_to(b"still not a packet", local_addr).unwrap();
        let mut now = 1.0;
        for _ in 0..200 {
            now += 0.01;
            session.poll(now).expect("drops must never become fatal");
            if session.dropped_datagrams() == 2 {
                break;
            }
        }
        assert_eq!(session.dropped_datagrams(), 2);
    }

    /// A delivered datagram whose payload is not a netplay message is one lost
    /// datagram, not a fatal codec error: the transport delivered it, so only
    /// the codec can reject it.
    #[test]
    fn a_delivered_payload_that_is_not_a_message_is_dropped() {
        let (mut session, peer_endpoint, local_addr) = udp_session(NetplayMode::Join, 30.0);
        let mut peer_link = UdpLink::from_endpoint(
            peer_endpoint,
            local_addr,
            ReliableChannelConfig::default(),
        );
        peer_link
            .queue(b"this is not a netplay message".to_vec())
            .expect("the peer queues a payload");
        peer_link.poll(1.0).expect("the peer sends it");

        let events = session
            .poll(1.0)
            .expect("a useless payload must not fail the frame");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(session.dropped_datagrams(), 1);
        assert!(!session.is_connected());
    }

    /// The *decodable* delta that the snapshot still refuses. Wave 18 pinned the
    /// codec rejection above and left this inner error unpinned: the delta
    /// decodes, so the session is past the `Err(_)` arm, and then
    /// [`Snapshot::apply_delta`] says no — an update for an entity this peer never
    /// received, or a field mask `ow_net` does not define. Nothing failed when
    /// this arm was deleted, made unreachable or turned into a session error.
    ///
    /// Everything here is real: a genuine `NetMessage::Delta` built with the
    /// genuine encoder, sent through a genuine UDP socket by a genuine
    /// `UdpLink`. No transport is mocked; the payload is simply hostile, which is
    /// the threat model the module states (a peer address is not authenticated).
    #[test]
    fn a_delta_the_snapshot_cannot_apply_is_dropped_not_fatal() {
        let (mut session, peer_endpoint, local_addr) = udp_session(NetplayMode::Join, 30.0);
        let mut peer_link =
            UdpLink::from_endpoint(peer_endpoint, local_addr, ReliableChannelConfig::default());
        let state = entity(1, 0.0).to_state();

        // (1) An update for an id this peer has never seen.
        let unknown_entity = Delta {
            tick: 1,
            baseline_tick: 0,
            added: Vec::new(),
            updated: vec![EntityDelta {
                id: 4_242,
                mask: FIELD_POSITION,
                state,
            }],
            removed: Vec::new(),
        };
        // (2) A mask bit that is not a field at all — a real decoder keeps it.
        let unknown_field = Delta {
            tick: 2,
            baseline_tick: 0,
            added: Vec::new(),
            updated: vec![EntityDelta {
                id: 1,
                mask: 1 << 15,
                state,
            }],
            removed: Vec::new(),
        };
        for (now, delta) in [(1.0, unknown_entity), (2.0, unknown_field)] {
            peer_link
                .queue(NetMessage::Delta(delta).encode().expect("a delta encodes"))
                .expect("the peer queues the packet");
            peer_link.poll(now).expect("the peer sends it");
            let events = session
                .poll(now)
                .expect("an unusable delta must not fail the frame");
            assert!(events.is_empty(), "a rejected delta reports nothing: {events:?}");
            assert_eq!(
                session.remote_len(),
                0,
                "a refused delta must not half-apply its other sections"
            );
            assert!(
                !session.is_connected(),
                "a refused delta must not connect the peer"
            );
        }
        assert_eq!(
            session.dropped_datagrams(),
            2,
            "each unusable delta is counted, exactly once"
        );

        // The session is not wedged: the next good delta still applies, and the
        // refusal did not consume the connection event it should have produced.
        let good = Delta {
            tick: 3,
            baseline_tick: 0,
            added: vec![(7, entity(7, 1.0).to_state())],
            updated: Vec::new(),
            removed: Vec::new(),
        };
        peer_link
            .queue(NetMessage::Delta(good).encode().expect("a delta encodes"))
            .expect("the peer queues the packet");
        // The channel paces sends, so give it a bounded number of retries rather
        // than assuming one frame is enough.
        let mut events = Vec::new();
        let mut now = 3.0;
        for _ in 0..200 {
            peer_link.poll(now).expect("the peer retries");
            now += 0.01;
            events.extend(session.poll(now).expect("the good delta applies"));
            if !events.is_empty() {
                break;
            }
        }
        assert!(
            events
                .iter()
                .any(|event| matches!(event, NetplayEvent::Connected)),
            "the good delta must connect the peer: {events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                NetplayEvent::Delta { tick: 3, added: 1, .. }
            )),
            "the good delta must be reported: {events:?}"
        );
        assert_eq!(session.remote_len(), 1);
        assert_eq!(
            session.dropped_datagrams(),
            2,
            "a good delta must not be counted as a drop"
        );
    }

    /// The fatal half: a peer that never acknowledges is a dead channel, so the
    /// session has to say so instead of counting drops forever.
    #[test]
    fn an_unresponsive_peer_still_ends_the_session() {
        let (mut session, _peer, _local_addr) = udp_session(NetplayMode::Host, 0.2);
        session
            .snapshot(&[entity(1, 1.0)])
            .expect("the host side queues a payload");

        // Nothing ever acknowledges it, so the channel expires the sequence.
        let mut now = 0.0;
        let mut outcome = None;
        for _ in 0..400 {
            now += 0.01;
            match session.poll(now) {
                Ok(events) => assert!(events.is_empty(), "{events:?}"),
                Err(error) => {
                    outcome = Some(error);
                    break;
                }
            }
        }
        assert_eq!(
            outcome,
            Some(NetplayError::Transport(TransportError::PeerUnresponsive)),
            "an unresponsive peer must stay a fatal transport error"
        );
        assert!(!session.is_connected());
    }

    /// The classification is the contract, so pin it directly: the end-to-end
    /// test above can only reach one terminal condition.
    #[test]
    fn only_dead_channel_conditions_stay_fatal() {
        for dropped in [
            TransportError::Malformed,
            TransportError::ProtocolMismatch,
            TransportError::PayloadTooLarge {
                size: 4096,
                max: 1200,
            },
            TransportError::EmptyPayload,
            TransportError::QueueFull { queued: 9, max: 8 },
            TransportError::DeliveredFull {
                delivered: 9,
                max: 8,
            },
        ] {
            assert!(
                is_discarded_datagram(&dropped),
                "{dropped:?} only discards a datagram"
            );
        }
        for fatal in [
            TransportError::PeerUnresponsive,
            TransportError::SequenceExhausted,
        ] {
            assert!(
                !is_discarded_datagram(&fatal),
                "{fatal:?} means the channel is dead"
            );
        }
    }
}
