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
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetplayEntity {
    pub id: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    /// Facing angle in radians, wrapped into `0..TAU` on the wire.
    pub yaw: f32,
}

impl NetplayEntity {
    pub fn new(id: u32, position: Vec3, velocity: Vec3, yaw: f32) -> Self {
        Self {
            id,
            position,
            velocity,
            yaw,
        }
    }

    /// The wire form of this entity.
    pub fn to_state(self) -> EntityState {
        EntityState {
            kind: EntityKind::Object,
            model: 0,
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
            position: state.position,
            velocity: state.velocity,
            yaw: state.heading,
        }
    }
}

/// Something the session observed while pumping the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetplayEvent {
    /// The first delta arrived: the peer is live.
    Connected,
    /// A received delta was applied to the remote snapshot.
    Delta {
        tick: u32,
        added: usize,
        updated: usize,
        removed: usize,
    },
    /// The transport reported a terminal condition.
    Disconnected,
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
        }
    }

    pub fn mode(&self) -> NetplayMode {
        self.mode
    }

    /// True once a delta has been received.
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
    /// Call this once per frame before [`Self::apply_remote`].
    pub fn poll(&mut self, now: f64) -> Result<Vec<NetplayEvent>, NetplayError> {
        let mut events = Vec::new();
        if !self.mode.is_enabled() {
            return Ok(events);
        }
        let datagrams = self.drain_transport(now)?;
        for bytes in datagrams {
            match NetMessage::decode(&bytes)? {
                NetMessage::Delta(delta) => {
                    if let Err(error) = self.remote.apply_delta(&delta) {
                        // A malformed or inconsistent delta must not kill the
                        // session: drop it and keep the previous state.
                        let _ = error;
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
                NetMessage::Ping { .. } => {}
            }
        }
        Ok(events)
    }

    /// Sends the authoritative state of `entities` at the current tick.
    ///
    /// Only the host may call this; the delta is computed against the state this
    /// host sent last, so repeated calls with unchanged entities send nothing.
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
        if delta.is_empty() && delta.tick == self.baseline.tick {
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
                    if matches!(error, TransportError::PeerUnresponsive) {
                        self.connected = false;
                    }
                    return Err(NetplayError::Transport(error));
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
}
