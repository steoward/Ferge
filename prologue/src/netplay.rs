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
//! # Authenticated transport
//!
//! [`NetplaySession::new`] and [`NetplaySession::pair`] keep the historical
//! sessionless path: `NetMessage` bytes go straight into a
//! [`ReliableChannel`](ow_net::transport::ReliableChannel) and the transport
//! header is unauthenticated. The authenticated constructors
//! ([`NetplaySession::new_authenticated`], [`NetplaySession::pair_authenticated`]
//! and [`NetplaySession::pair_authenticated_with`]) run a real
//! [`SecureSessionTransport`](ow_net::SecureSessionTransport) instead: the
//! session owns the channel, every application message is sealed, and once the
//! handshake establishes the transport header carries an HMAC derived from the
//! session key. A modified header is then rejected before it can retire,
//! retransmit or reorder anything, and [`NetplaySession::rehandshake`] rotates
//! the keys by running a fresh handshake. [`CoopConfig::authenticated`] selects
//! the same path for the co-op driver.
//!
//! # Co-op slice
//!
//! On top of the two-peer session this module carries a small co-op protocol
//! on the same reliable channel, as tagged messages the session multiplexes
//! next to [`NetMessage`]:
//!
//! * The joining peer samples its input ([`CoopInput`]) into numbered
//!   [`InputFrame`]s, predicts its own player locally ([`PredictedPlayer`])
//!   and repeats the unacknowledged window until the host acknowledges it.
//! * The host applies each sequence exactly once, keeps the authoritative copy
//!   of the joining player, and answers with an [`AuthorityState`] carrying
//!   the acknowledged sequence and the exact pose.
//! * The joining peer rebases its prediction on that authority and replays the
//!   still-unacknowledged inputs, so the prediction converges to the
//!   authoritative pose instead of drifting.
//! * The host's world (its own player, cops, vehicles) is replicated as
//!   ordinary deltas; the joining peer interpolates between received snapshots
//!   ([`RemoteInterpolator`]) and derives a locomotion pose for animation
//!   ([`RemoteAnimation`]).
//! * Combat runs on the host's copy of the joining player's [`Weapon`]: a
//!   `fire` bit is applied exactly once per sequence, the shot is resolved
//!   against the host's world, and the outcome ([`ShotResult`]: fired, hit,
//!   magazine) is replicated back in a [`CombatState`]. The join predicts the
//!   same weapon locally ([`PredictedWeapon`]) and rebases on the authority
//!   like its movement.
//!
//! # Hostile input policy
//!
//! In the sessionless path a peer address is not authenticated, so every input
//! is treated as hostile; the authenticated path still treats every *payload*
//! as hostile once it is decrypted. One policy covers all of it:
//!
//! * Input is integer-only on the wire: [`InputFrame`] carries fixed-point axes
//!   and a quantized heading, so a decoded input can never be non-finite. The
//!   axes are clamped to the unit stick and the movement to unit length by the
//!   same function on both sides, so a hostile frame cannot teleport a player.
//!   A non-finite [`CoopInput`] is zeroed before it is ever encoded.
//! * A payload over [`MAX_INPUT_PACKET_BYTES`], a packet with more than
//!   [`MAX_INPUTS_PER_PACKET`] frames, a truncated packet or one with trailing
//!   bytes is refused by the decoder and counted as one dropped datagram; the
//!   session never ends for it.
//! * A replayed or out-of-order sequence is ignored by the host, which applies
//!   `last + 1` exactly once. A join ignores authority that acknowledges an
//!   input it never authored, is not newer than the last one applied, or
//!   carries a non-finite pose.
//! * A join never authors combat: the host owns the weapon, the hit test and
//!   the ammo, and a [`CombatState`] arriving at the host is ignored (and
//!   counted). The join's `fire` bit only asks the host to pull the trigger;
//!   it cannot manufacture a hit, and its local prediction is corrected by the
//!   authority, never trusted.
//! * The join's unacknowledged window is bounded ([`MAX_PENDING_INPUTS`]).
//!   When it is full the *new* input is refused, never the history, so a
//!   latency spike cannot make the peers disagree about which inputs happened;
//!   the window drains as acknowledgements arrive.
//!
//! # Honest limits
//!
//! * Two peers only. There is no server loop, no matchmaking and no relay.
//! * Snapshot replication only: no interest management, no priority and no
//!   compression beyond the field-mask delta. A peer renders the last state it
//!   received, so remote entities lag by one round trip; the co-op layer
//!   interpolates between the last snapshots rather than extrapolating.
//! * The co-op combat slice is the smallest real loop: one weapon for the
//!   joining player, hitscan resolved against the host's replicated entities
//!   (and the host's level, when one is installed), and no damage, death or
//!   pickup simulation. The host owns the outcome; the join only predicts it.
//! * `local_input` still buffers opaque bytes for callers that want their own
//!   channel; the co-op protocol above uses its own tagged messages instead.
//! * The authenticated mode protects the transport header after the handshake,
//!   not the handshake itself: HELLO, HELLO_CHALLENGE and WELCOME have no key
//!   yet and are protected end to end by the transcript only (see
//!   `docs/design/net-transport-auth.md` §2.4). Before establishment an
//!   attacker can make the handshake fail; it cannot forge a session.
//! * Authenticated UDP is the production path: `app.rs` builds it through
//!   [`NetplaySession::new_authenticated`] with a fresh per-process identity
//!   and, for a join, trust-on-first-use ([`AuthenticatedTrust::Tofu`])
//!   because there is no pinning UI yet. The plain constructors remain for the
//!   deterministic in-process loopback ([`NetplaySession::pair`]).
//! * No NAT traversal. The authenticated mode authenticates the peer only as
//!   far as its trust policy (`Pinned` or `Tofu`) says; the sessionless path
//!   has no guarantee a peer is who it claims to be.
//! * The in-process transports ([`NetplaySession::pair`] and
//!   [`NetplaySession::pair_authenticated`]) are for tests and demos: they are
//!   deterministic and lossless only to the extent their own
//!   [`SimulatedLink`](ow_net::transport::SimulatedLink) configuration says.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

use ow_math::Vec3;
use ow_net::messages::NetMessage;
use ow_net::secure::AuthenticatedTrust;
use ow_net::serialize::{NetError, Reader, Writer};
use ow_net::snapshot::Snapshot;
use ow_net::state::{
    dequantize_heading, quantize_heading, EntityFlags, EntityKind, EntityState,
};
use ow_net::transport::{
    Direction, HeaderAuthState, LinkConfig, Loopback, ReliableChannelConfig, SimulatedLink,
    TransportError, UdpEndpoint, UdpLink,
};
use ow_net::{
    Ed25519Identity, Identity, SecureSession, SecureSessionTransport, SessionConfig,
    SessionOutput, SessionTransportError,
};

use crate::actors::{PLAYER_HEIGHT, PLAYER_RADIUS};
use crate::level::Level;
use crate::weapons::{hitscan, spread_dir, Rng, Weapon, WeaponClass};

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

/// Fixed-point scale of a replicated movement axis: one unit of `move_x` or
/// `move_z` on the wire is `1 / INPUT_SCALE` of the full stick.
pub const INPUT_SCALE: f32 = 1024.0;

/// Default planar speed of a co-op player, in metres per second.
pub const PLAYER_SPEED: f32 = 5.0;

/// Entity id the host uses for its own player in a co-op slice.
pub const HOST_PLAYER_ID: u32 = 1;

/// Entity id reserved for the joining player in both peers' worlds.
pub const JOIN_PLAYER_ID: u32 = 2;

/// Most input frames one input packet may carry.
pub const MAX_INPUTS_PER_PACKET: usize = 32;

/// Most bytes one encoded input packet may occupy.
pub const MAX_INPUT_PACKET_BYTES: usize = 1024;

/// Most unacknowledged inputs a join keeps for replay.
pub const MAX_PENDING_INPUTS: usize = 32;

/// Most co-op protocol messages a session buffers between drains.
pub const MAX_COOP_INBOX: usize = 64;

/// Most shot results one [`CombatState`] may carry.
pub const MAX_COMBAT_SHOTS: usize = MAX_INPUTS_PER_PACKET;

/// Most shot results the host keeps for repetition.
const MAX_COMBAT_LOG: usize = MAX_INPUTS_PER_PACKET * 2;

/// Most replicated snapshots an interpolator keeps.
pub const MAX_INTERPOLATION_SAMPLES: usize = 32;

/// Ticks between authoritative heartbeats from the host.
pub const AUTHORITY_HEARTBEAT_TICKS: u32 = 30;

/// Message tag of an [`InputPacket`] on the session's channel.
///
/// `ow_net`'s own message tags are 1 and 2; the co-op protocol lives in its own
/// range so the two can share one reliable channel without a format change.
const COOP_TAG_INPUT: u8 = 0x40;

/// Message tag of an [`AuthorityState`] on the session's channel.
const COOP_TAG_AUTHORITY: u8 = 0x41;

/// Message tag of a [`CombatState`] on the session's channel.
const COOP_TAG_COMBAT: u8 = 0x42;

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
    /// The authenticated session cannot seal yet (handshake still running, or
    /// the session ended). Nothing was sent and the caller may retry.
    SessionUnavailable,
    /// The authenticated session ended; the string states why.
    SessionEnded(&'static str),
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
            NetplayError::SessionUnavailable => {
                f.write_str("netplay session is not ready to send")
            }
            NetplayError::SessionEnded(reason) => write!(f, "netplay session ended: {reason}"),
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

impl From<SessionTransportError> for NetplayError {
    fn from(error: SessionTransportError) -> Self {
        match error {
            SessionTransportError::SessionUnavailable => NetplayError::SessionUnavailable,
            SessionTransportError::Transport(error) => NetplayError::Transport(error),
        }
    }
}

/// Which half of an in-process link this session owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Client,
    Server,
}

/// Datagram direction this side sends in: the client is side A.
fn send_direction(side: Side) -> Direction {
    match side {
        Side::Client => Direction::AtoB,
        Side::Server => Direction::BtoA,
    }
}

/// Largest payload a single UDP datagram can carry (IPv4: 65,507 bytes).
///
/// The authenticated UDP transport reads into a buffer of this size, so no
/// datagram can ever be truncated: the oversized-datagram error the sessionless
/// path has to special-case cannot occur here.
const MAX_UDP_PAYLOAD: usize = 65_507;

/// Datagrams one authenticated UDP receive call drains at most, so a flood
/// cannot spin one poll forever.
const MAX_DATAGRAMS_PER_RECEIVE: usize = 64;

/// Shared datagram path of an in-process authenticated pair.
///
/// The [`SimulatedLink`] is the same deterministic lossy link the sessionless
/// path uses, but each endpoint owns its own
/// [`SecureSessionTransport`](ow_net::SecureSessionTransport) (and with it its
/// own reliable channel), so the link cannot be stepped from one [`Loopback`].
/// Each side steps the link to its own clock and sends its outgoing datagrams;
/// deliveries are routed into per-end inboxes that the matching side drains on
/// its next poll, so a datagram for the other side is never consumed by the
/// wrong endpoint.
struct SecureWire {
    link: SimulatedLink,
    to_client: VecDeque<Vec<u8>>,
    to_server: VecDeque<Vec<u8>>,
}

impl SecureWire {
    fn new(link: LinkConfig, seed: u32) -> Self {
        Self {
            link: SimulatedLink::new(link, seed),
            to_client: VecDeque::new(),
            to_server: VecDeque::new(),
        }
    }

    /// Advances the link to `now` and routes every due datagram to its receiver.
    fn advance_to(&mut self, now: f64) {
        if now.is_finite() && now > self.link.now() {
            self.link.advance(now - self.link.now());
        }
        for (direction, bytes) in self.link.deliver() {
            match direction {
                Direction::AtoB => self.to_server.push_back(bytes),
                Direction::BtoA => self.to_client.push_back(bytes),
            }
        }
    }
}

/// What an authenticated transport needs to build (and rebuild) its session.
#[derive(Clone)]
struct SessionAuth {
    /// This endpoint's Ed25519 identity. The host signs its WELCOME with it;
    /// the join only uses its verification half.
    identity: Arc<Ed25519Identity>,
    /// How the join decides the host is the peer it expected.
    trust: AuthenticatedTrust,
}

/// Session timeouts used by the authenticated netplay transport.
fn session_config() -> SessionConfig {
    SessionConfig::default()
}

/// Builds this endpoint's half of an authenticated handshake.
fn build_session(mode: NetplayMode, auth: &SessionAuth) -> Result<SecureSession, NetplayError> {
    let identity: Arc<dyn Identity> = auth.identity.clone();
    match mode {
        NetplayMode::Host => Ok(SecureSession::server_secure(session_config(), identity)),
        NetplayMode::Join => Ok(SecureSession::client_secure(
            session_config(),
            auth.trust.clone(),
            identity,
        )),
        NetplayMode::Disabled => Err(NetplayError::InvalidConfig(
            "an authenticated session needs host or join mode",
        )),
    }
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
    /// An authenticated session over the shared in-process link.
    SecureInProcess {
        wire: Rc<RefCell<SecureWire>>,
        side: Side,
        transport: Box<SecureSessionTransport>,
    },
    /// An authenticated session over a real UDP socket.
    SecureUdp {
        endpoint: UdpEndpoint,
        peer: SocketAddr,
        transport: Box<SecureSessionTransport>,
        /// Receive buffer, sized for the largest possible UDP datagram.
        buffer: Vec<u8>,
    },
}

/// One end of a two-peer session.
pub struct NetplaySession {
    mode: NetplayMode,
    tick_rate: f64,
    max_entities: usize,
    transport: Transport,
    /// Handshake material of the authenticated transport, if this session has
    /// one; `None` on the sessionless path.
    auth: Option<SessionAuth>,
    /// Simulation time of the last [`Self::advance`]/[`Self::poll`], used to
    /// timestamp sealed sends.
    now: f64,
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
    /// Co-op protocol messages received since the last
    /// [`NetplaySession::take_coop_messages`].
    coop_inbox: Vec<CoopMessage>,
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
    /// demo; it never touches a socket. The link is the default in-process
    /// link with a fixed seed, so a run is reproducible.
    pub fn pair(tick_rate: f64, max_entities: usize) -> Result<(Self, Self), NetplayError> {
        Self::pair_with(tick_rate, max_entities, LinkConfig::default(), 0x5eed_1234)
    }

    /// [`Self::pair`] with an explicit link configuration and seed.
    ///
    /// Tests and the co-op slice use this to run the same session under
    /// simulated latency, jitter, loss or reordering: the link's RNG is
    /// seeded, so two runs with the same parameters are identical.
    pub fn pair_with(
        tick_rate: f64,
        max_entities: usize,
        link_config: LinkConfig,
        seed: u32,
    ) -> Result<(Self, Self), NetplayError> {
        let link = Rc::new(RefCell::new(Loopback::new(
            ReliableChannelConfig::default(),
            link_config,
            seed,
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

    /// Builds a session whose transport runs an authenticated session.
    ///
    /// `identity` is this endpoint's Ed25519 identity: the host signs its
    /// WELCOME with it, the join only presents it as the verifier (which key is
    /// accepted is decided by the trust policy, not by the verifier's own key).
    /// A join must also pass the trust policy for the host (`Pinned` or
    /// `Tofu`); a host ignores `trust`. This is the UDP counterpart of
    /// [`Self::pair_authenticated`].
    pub fn new_authenticated(
        config: &NetplayConfig,
        identity: Ed25519Identity,
        trust: Option<AuthenticatedTrust>,
    ) -> Result<Self, NetplayError> {
        config.validate()?;
        if !config.mode.is_enabled() {
            return Ok(Self::with_transport(config, Transport::Offline));
        }
        let endpoint =
            UdpEndpoint::bind(&config.bind).map_err(|error| NetplayError::Bind(error.to_string()))?;
        Self::with_endpoint_authenticated(config, endpoint, identity, trust)
    }

    /// [`Self::new_authenticated`] over an already bound UDP endpoint.
    ///
    /// The endpoint's local address is the session's bind address; the peer
    /// still comes from [`NetplayConfig::peer`].
    pub fn with_endpoint_authenticated(
        config: &NetplayConfig,
        endpoint: UdpEndpoint,
        identity: Ed25519Identity,
        trust: Option<AuthenticatedTrust>,
    ) -> Result<Self, NetplayError> {
        config.validate()?;
        if !config.mode.is_enabled() {
            return Ok(Self::with_transport(config, Transport::Offline));
        }
        let peer = config
            .peer
            .ok_or(NetplayError::InvalidConfig("peer address is required"))?;
        let identity = Arc::new(identity);
        let trust = match config.mode {
            NetplayMode::Join => trust.ok_or(NetplayError::InvalidConfig(
                "a joining session needs the host's trust policy",
            ))?,
            // The host's own trust is never consulted; keep a valid value so
            // the field is uniform.
            _ => trust.unwrap_or(AuthenticatedTrust::Pinned(identity.verifying_key())),
        };
        let auth = SessionAuth { identity, trust };
        let session = build_session(config.mode, &auth)?;
        let mut transport =
            SecureSessionTransport::with_channel_config(session, ReliableChannelConfig::default());
        if config.mode == NetplayMode::Join {
            for datagram in transport.start(0.0) {
                endpoint
                    .send_to(&datagram, peer)
                    .map_err(|error| NetplayError::Bind(error.to_string()))?;
            }
        }
        Ok(Self::with_transport_and_auth(
            config,
            Transport::SecureUdp {
                endpoint,
                peer,
                transport: Box::new(transport),
                buffer: vec![0u8; MAX_UDP_PAYLOAD],
            },
            Some(auth),
        ))
    }

    /// Builds two sessions wired to each other with an authenticated
    /// transport.
    ///
    /// Both ends run a real `SecureSessionTransport` (ChaCha20-Poly1305 over
    /// X25519, Ed25519-pinned host identity) over the same deterministic
    /// in-process link as [`Self::pair`]. The host is the session server and
    /// the join its client, matching the snapshot direction. The long-term
    /// identities are fixed seeds so a re-handshake keeps verifying against
    /// the same pin; the session keys are still fresh per handshake.
    pub fn pair_authenticated(
        tick_rate: f64,
        max_entities: usize,
    ) -> Result<(Self, Self), NetplayError> {
        Self::pair_authenticated_with(tick_rate, max_entities, LinkConfig::default(), 0x5eed_1234)
    }

    /// [`Self::pair_authenticated`] with an explicit link configuration and
    /// seed.
    pub fn pair_authenticated_with(
        tick_rate: f64,
        max_entities: usize,
        link_config: LinkConfig,
        seed: u32,
    ) -> Result<(Self, Self), NetplayError> {
        let host_config = NetplayConfig {
            mode: NetplayMode::Host,
            peer: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
            tick_rate,
            max_entities,
            ..NetplayConfig::default()
        };
        host_config.validate()?;
        let join_config = NetplayConfig {
            mode: NetplayMode::Join,
            ..host_config.clone()
        };

        // Deterministic identities: the host's key is what the join pins, so
        // a re-handshake (which keeps the long-term identity) still verifies.
        let server_identity = Arc::new(Ed25519Identity::from_seed([0x5e; 32]));
        let client_identity = Arc::new(Ed25519Identity::from_seed([0x0c; 32]));
        let server_pin = server_identity.verifying_key();
        let host_auth = SessionAuth {
            identity: Arc::clone(&server_identity),
            trust: AuthenticatedTrust::Pinned(server_pin),
        };
        let join_auth = SessionAuth {
            identity: Arc::clone(&client_identity),
            trust: AuthenticatedTrust::Pinned(server_pin),
        };

        let host_session = build_session(NetplayMode::Host, &host_auth)?;
        let join_session = build_session(NetplayMode::Join, &join_auth)?;
        let wire = Rc::new(RefCell::new(SecureWire::new(link_config, seed)));
        let host_transport =
            SecureSessionTransport::with_channel_config(host_session, ReliableChannelConfig::default());
        let mut join_transport = SecureSessionTransport::with_channel_config(
            join_session,
            ReliableChannelConfig::default(),
        );
        for datagram in join_transport.start(0.0) {
            wire.borrow_mut().link.send(Direction::AtoB, datagram);
        }
        let host = Self::with_transport_and_auth(
            &host_config,
            Transport::SecureInProcess {
                wire: Rc::clone(&wire),
                side: Side::Server,
                transport: Box::new(host_transport),
            },
            Some(host_auth),
        );
        let join = Self::with_transport_and_auth(
            &join_config,
            Transport::SecureInProcess {
                wire,
                side: Side::Client,
                transport: Box::new(join_transport),
            },
            Some(join_auth),
        );
        Ok((host, join))
    }

    fn with_transport(config: &NetplayConfig, transport: Transport) -> Self {
        Self::with_transport_and_auth(config, transport, None)
    }

    fn with_transport_and_auth(
        config: &NetplayConfig,
        transport: Transport,
        auth: Option<SessionAuth>,
    ) -> Self {
        Self {
            mode: config.mode,
            tick_rate: config.tick_rate,
            max_entities: config.max_entities,
            transport,
            auth,
            now: 0.0,
            tick: 0,
            accumulator: 0.0,
            last_now: None,
            baseline: Snapshot::new(0),
            remote: Snapshot::new(0),
            input: Vec::new(),
            connected: false,
            last_probe_tick: None,
            dropped_datagrams: 0,
            coop_inbox: Vec::new(),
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
        self.now = now;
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
        if now.is_finite() {
            self.now = now;
        }
        let datagrams = self.drain_transport(now)?;
        for bytes in datagrams {
            let message = match NetMessage::decode(&bytes) {
                Ok(message) => message,
                Err(_) => {
                    // Delivered, but not an `ow_net` message: the co-op
                    // protocol this module layers on the same channel may own
                    // it. Anything else is one lost datagram, not a reason to
                    // end the session; the counter keeps it visible.
                    match CoopMessage::decode(&bytes) {
                        Ok(message) => {
                            if !self.connected {
                                self.connected = true;
                                events.push(NetplayEvent::Connected);
                            }
                            if self.coop_inbox.len() < MAX_COOP_INBOX {
                                self.coop_inbox.push(message);
                            } else {
                                // A bounded inbox loses the message like a
                                // dropped datagram; the sender repeats
                                // unacknowledged state, so nothing is lost for
                                // good.
                                self.dropped_datagrams =
                                    self.dropped_datagrams.saturating_add(1);
                            }
                        }
                        Err(_) => {
                            // A codec mismatch (or an injected payload) is one
                            // lost datagram, not a reason to end the session.
                            self.dropped_datagrams = self.dropped_datagrams.saturating_add(1);
                        }
                    }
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
            // transport drains, so the probe is retried on a later poll. A
            // handshake still running is the same "not yet": the probe carries
            // no state and is retried once the session can seal.
            Err(NetplayError::Transport(TransportError::QueueFull { .. }))
            | Err(NetplayError::SessionUnavailable) => Ok(()),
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
        match self.queue(&bytes) {
            Ok(()) => {}
            // The authenticated session is still handshaking (or ended): the
            // delta was not sent, so the baseline must not move and the same
            // delta is retried on the next tick.
            Err(NetplayError::SessionUnavailable) => return Ok(false),
            Err(error) => return Err(error),
        }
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

    /// Queues one co-op protocol message on this session's channel.
    ///
    /// Returns `Ok(false)` when the channel is under backpressure: the message
    /// was not queued and can be retried on a later tick. A dead channel is
    /// still an error, like every other send.
    pub fn send_coop(&mut self, message: &CoopMessage) -> Result<bool, NetplayError> {
        if !self.mode.is_enabled() {
            return Err(NetplayError::Disabled);
        }
        let bytes = message.encode()?;
        match self.queue(&bytes) {
            Ok(()) => Ok(true),
            Err(NetplayError::Transport(TransportError::QueueFull { .. }))
            | Err(NetplayError::SessionUnavailable) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Takes the co-op protocol messages received since the last call.
    pub fn take_coop_messages(&mut self) -> Vec<CoopMessage> {
        std::mem::take(&mut self.coop_inbox)
    }

    /// Queues `bytes` on the session's own channel.
    fn queue(&mut self, bytes: &[u8]) -> Result<(), NetplayError> {
        let now = self.now;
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
            Transport::SecureInProcess { transport, .. }
            | Transport::SecureUdp { transport, .. } => transport.send(bytes, now).map_err(Into::into),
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
            Transport::SecureInProcess {
                wire,
                side,
                transport,
            } => {
                let side = *side;
                let wire = Rc::clone(wire);
                let mut delivered = Vec::new();
                let mut errors = Vec::new();
                let mut ended = None;
                {
                    let mut wire = wire.borrow_mut();
                    wire.advance_to(now);
                    let inbox = match side {
                        Side::Client => &mut wire.to_client,
                        Side::Server => &mut wire.to_server,
                    };
                    let incoming: Vec<Vec<u8>> = inbox.drain(..).collect();
                    for datagram in incoming {
                        match transport.receive(&datagram, now) {
                            Ok(outputs) => {
                                collect_secure_outputs(outputs, &mut delivered, &mut ended)
                            }
                            Err(error) => errors.push(error),
                        }
                        if ended.is_some() {
                            break;
                        }
                    }
                    if ended.is_none() {
                        for datagram in transport.poll(now) {
                            wire.link.send(send_direction(side), datagram);
                        }
                    }
                }
                if let Some(error) = transport.take_error() {
                    errors.push(error);
                }
                finish_secure_drain(
                    delivered,
                    errors,
                    ended,
                    &mut self.dropped_datagrams,
                    &mut self.connected,
                )
            }
            Transport::SecureUdp {
                endpoint,
                peer,
                transport,
                buffer,
            } => {
                let mut delivered = Vec::new();
                let mut errors = Vec::new();
                let mut ended = None;
                for _ in 0..MAX_DATAGRAMS_PER_RECEIVE {
                    match endpoint.recv_from(buffer) {
                        Ok((length, from)) => {
                            if from != *peer {
                                continue;
                            }
                            match transport.receive(&buffer[..length], now) {
                                Ok(outputs) => {
                                    collect_secure_outputs(outputs, &mut delivered, &mut ended)
                                }
                                Err(error) => errors.push(error),
                            }
                            if ended.is_some() {
                                break;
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
                        Err(error) => return Err(NetplayError::Bind(error.to_string())),
                    }
                }
                if ended.is_none() {
                    for datagram in transport.poll(now) {
                        endpoint
                            .send_to(&datagram, *peer)
                            .map_err(|error| NetplayError::Bind(error.to_string()))?;
                    }
                }
                if let Some(error) = transport.take_error() {
                    errors.push(error);
                }
                finish_secure_drain(
                    delivered,
                    errors,
                    ended,
                    &mut self.dropped_datagrams,
                    &mut self.connected,
                )
            }
        }
    }

    /// Whether this session runs an authenticated transport at all.
    pub fn is_authenticated(&self) -> bool {
        self.auth.is_some()
    }

    /// Whether the transport header is currently MACed: authenticated mode,
    /// once the handshake has installed the keys.
    pub fn is_header_authenticated(&self) -> bool {
        match &self.transport {
            Transport::SecureInProcess { transport, .. }
            | Transport::SecureUdp { transport, .. } => transport.is_header_authenticated(),
            _ => false,
        }
    }

    /// The framing the transport channel writes, in authenticated mode.
    pub fn header_auth_state(&self) -> Option<HeaderAuthState> {
        match &self.transport {
            Transport::SecureInProcess { transport, .. }
            | Transport::SecureUdp { transport, .. } => {
                Some(transport.channel().header_auth_state())
            }
            _ => None,
        }
    }

    /// The established session id, shared by both ends; `None` before the
    /// handshake completes or on the sessionless path.
    pub fn session_id(&self) -> Option<u32> {
        match &self.transport {
            Transport::SecureInProcess { transport, .. }
            | Transport::SecureUdp { transport, .. } => transport.session().session_id(),
            _ => None,
        }
    }

    /// Re-runs the authenticated handshake with fresh sessions, rotating the
    /// transport header keys.
    ///
    /// The old keys are dropped before the first new handshake datagram and
    /// the new ones are installed at the new `Established` (the `ow_net`
    /// composition owns that lifecycle). Both peers must call this: a peer
    /// that does not is still on the old session and drops the new handshake.
    pub fn rehandshake(&mut self, now: f64) -> Result<(), NetplayError> {
        let auth = self
            .auth
            .as_ref()
            .ok_or(NetplayError::InvalidConfig(
                "re-handshake needs an authenticated transport",
            ))?
            .clone();
        let session = build_session(self.mode, &auth)?;
        if now.is_finite() {
            self.now = now;
        }
        match &mut self.transport {
            Transport::SecureInProcess {
                wire,
                side,
                transport,
            } => {
                let side = *side;
                let datagrams = transport.rehandshake(session, now);
                let mut wire = wire.borrow_mut();
                for datagram in datagrams {
                    wire.link.send(send_direction(side), datagram);
                }
                Ok(())
            }
            Transport::SecureUdp {
                endpoint,
                peer,
                transport,
                ..
            } => {
                for datagram in transport.rehandshake(session, now) {
                    endpoint
                        .send_to(&datagram, *peer)
                        .map_err(|error| NetplayError::Bind(error.to_string()))?;
                }
                Ok(())
            }
            _ => Err(NetplayError::InvalidConfig(
                "re-handshake needs an authenticated transport",
            )),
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
/// unqueueable, a forged header tag or a pre-#4 framing on a keyed channel — or
/// local backpressure that clears when the application drains. Treating those
/// as fatal would let one packet end the session, and even on the authenticated
/// path a datagram arrives before its tag is checked, so the packet need not
/// come from the peer. The wildcard is deliberate: an unknown condition stays
/// fatal.
fn is_discarded_datagram(error: &TransportError) -> bool {
    matches!(
        error,
        TransportError::Malformed
            | TransportError::ProtocolMismatch
            | TransportError::PayloadTooLarge { .. }
            | TransportError::EmptyPayload
            | TransportError::QueueFull { .. }
            | TransportError::DeliveredFull { .. }
            | TransportError::UnauthenticatedHeader
            | TransportError::UnsupportedVersion { .. }
    )
}

/// Routes the outputs of one received authenticated frame.
///
/// `SessionTransport` already consumes `Send` (it queues the frame on the
/// channel) and the empty key-readiness payload; what is left is application
/// data and the terminal states. A terminal state is kept as a reason string so
/// the drain can end the netplay session with a typed error.
fn collect_secure_outputs(
    outputs: Vec<SessionOutput>,
    delivered: &mut Vec<Vec<u8>>,
    ended: &mut Option<&'static str>,
) {
    for output in outputs {
        match output {
            SessionOutput::Payload(payload) => {
                if !payload.is_empty() {
                    delivered.push(payload);
                }
            }
            // The composition owns `Send` frames and the key-readiness signal.
            SessionOutput::Send(_) | SessionOutput::Established => {}
            SessionOutput::Closed => *ended = Some("the peer closed it"),
            SessionOutput::Fault(_) => *ended = Some("it hit a protocol fault"),
            SessionOutput::TimedOut => *ended = Some("it timed out"),
            SessionOutput::Failed(_) => *ended = Some("the handshake was rejected"),
        }
    }
}

/// Turns one authenticated drain's recorded conditions into the session's
/// outcome.
///
/// A single discarded datagram (a forged header included) is counted, never
/// fatal: anyone who can reach the port must not be able to end the session.
/// Only conditions that leave the channel unusable come back as an error, and
/// a terminal session state always does.
fn finish_secure_drain(
    delivered: Vec<Vec<u8>>,
    errors: Vec<TransportError>,
    ended: Option<&'static str>,
    dropped: &mut u64,
    connected: &mut bool,
) -> Result<Vec<Vec<u8>>, NetplayError> {
    if let Some(reason) = ended {
        *connected = false;
        return Err(NetplayError::SessionEnded(reason));
    }
    for error in errors {
        if !is_discarded_datagram(&error) {
            if matches!(error, TransportError::PeerUnresponsive) {
                *connected = false;
            }
            return Err(NetplayError::Transport(error));
        }
        *dropped = dropped.saturating_add(1);
    }
    Ok(delivered)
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

// ---------------------------------------------------------------------------
// Co-op slice: input protocol, prediction, reconciliation and interpolation
// ---------------------------------------------------------------------------

/// Whether every component of `value` is finite.
fn finite_vec(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

/// Clamps a movement intent to the unit stick disc.
///
/// Non-finite components are zeroed first, the vertical component is dropped
/// (co-op movement is planar) and a vector longer than one is normalized.
/// Every producer and consumer of an input runs this same function, so the
/// input the host applies is exactly the input the join predicted.
fn sanitize_movement(movement: Vec3) -> Vec3 {
    let finite = finite_or_zero(movement);
    let planar = Vec3::new(finite.x, 0.0, finite.z);
    if planar.length_squared() > 1.0 {
        planar.normalize()
    } else {
        planar
    }
}

/// Quantizes one movement axis to fixed point.
fn quantize_axis(value: f32) -> i16 {
    (value * INPUT_SCALE)
        .round()
        .clamp(-INPUT_SCALE, INPUT_SCALE) as i16
}

/// One numbered sample of the joining player's input.
///
/// The fields are integers on purpose: a decoded frame is finite by
/// construction, so no hostile payload can put a NaN into the simulation. The
/// axes are fixed point ([`INPUT_SCALE`]) and the heading reuses `ow_net`'s
/// 1/65536-turn quantization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputFrame {
    /// Monotonic sequence number; the host applies each `seq` exactly once.
    pub seq: u32,
    /// The join's tick when the frame was sampled. Diagnostic, not
    /// authoritative: the host never uses it to order input.
    pub tick: u32,
    pub move_x: i16,
    pub move_z: i16,
    pub aim: u16,
    pub fire: bool,
}

impl InputFrame {
    /// Samples `movement`, `aim_yaw` and `fire` as sequence `seq`.
    ///
    /// Movement is sanitized and quantized here, so the value the join
    /// predicts with is exactly the value the host will apply.
    pub fn new(seq: u32, tick: u32, movement: Vec3, aim_yaw: f32, fire: bool) -> Self {
        let movement = sanitize_movement(movement);
        Self {
            seq,
            tick,
            move_x: quantize_axis(movement.x),
            move_z: quantize_axis(movement.z),
            aim: quantize_heading(aim_yaw),
            fire,
        }
    }

    /// The planar movement this frame carries, clamped to the unit stick.
    pub fn movement(self) -> Vec3 {
        let x = (self.move_x as f32 / INPUT_SCALE).clamp(-1.0, 1.0);
        let z = (self.move_z as f32 / INPUT_SCALE).clamp(-1.0, 1.0);
        let planar = Vec3::new(x, 0.0, z);
        if planar.length_squared() > 1.0 {
            planar.normalize()
        } else {
            planar
        }
    }

    /// The aim heading in radians, wrapped into `0..TAU`.
    pub fn aim_yaw(self) -> f32 {
        dequantize_heading(self.aim)
    }

    fn write(self, w: &mut Writer) {
        w.write_varint(self.seq);
        w.write_varint(self.tick);
        w.write_zigzag(self.move_x as i32);
        w.write_zigzag(self.move_z as i32);
        w.write_u16(self.aim);
        w.write_u8(u8::from(self.fire));
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, NetError> {
        let seq = r.read_varint()?;
        let tick = r.read_varint()?;
        // The axes are i16 on the wire; a longer zigzag varint is clamped
        // rather than refused, and `movement` clamps again, so the value is
        // bounded either way.
        let move_x = r.read_zigzag()?.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let move_z = r.read_zigzag()?.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let aim = r.read_u16()?;
        let fire = match r.read_u8()? {
            0 => false,
            1 => true,
            _ => return Err(NetError::InvalidField("input fire flag")),
        };
        Ok(Self {
            seq,
            tick,
            move_x,
            move_z,
            aim,
            fire,
        })
    }
}

/// A bounded window of input frames, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputPacket {
    pub frames: Vec<InputFrame>,
}

impl InputPacket {
    /// Wraps `frames`, refusing more than [`MAX_INPUTS_PER_PACKET`].
    pub fn new(frames: Vec<InputFrame>) -> Result<Self, NetError> {
        if frames.len() > MAX_INPUTS_PER_PACKET {
            return Err(NetError::InvalidField("too many input frames"));
        }
        Ok(Self { frames })
    }

    /// Encodes the packet with its co-op tag.
    pub fn encode(&self) -> Result<Vec<u8>, NetError> {
        if self.frames.len() > MAX_INPUTS_PER_PACKET {
            return Err(NetError::InvalidField("too many input frames"));
        }
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_INPUT);
        w.write_varint(self.frames.len() as u32);
        for frame in &self.frames {
            frame.write(&mut w);
        }
        Ok(w.into_inner())
    }

    /// Decodes a tagged input packet.
    ///
    /// Refuses a payload over [`MAX_INPUT_PACKET_BYTES`], a frame count over
    /// [`MAX_INPUTS_PER_PACKET`], truncation and trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        if bytes.len() > MAX_INPUT_PACKET_BYTES {
            return Err(NetError::InvalidField("input packet too large"));
        }
        let mut r = Reader::new(bytes);
        if r.read_u8()? != COOP_TAG_INPUT {
            return Err(NetError::InvalidField("input packet tag"));
        }
        let count = r.read_varint()? as usize;
        if count > MAX_INPUTS_PER_PACKET {
            return Err(NetError::InvalidField("too many input frames"));
        }
        let mut frames = Vec::with_capacity(count);
        for _ in 0..count {
            frames.push(InputFrame::read(&mut r)?);
        }
        if !r.is_empty() {
            return Err(NetError::InvalidField("trailing bytes"));
        }
        Ok(Self { frames })
    }
}

/// The host's answer to applied input: the newest applied sequence and the
/// authoritative pose at that point.
///
/// The pose is sent as raw `f32` bits, not the snapshot's 1/32 m quantization,
/// so the join can rebase its prediction exactly and its replay converges to
/// the host's own value instead of to a rounded copy of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuthorityState {
    pub ack_seq: u32,
    pub tick: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
}

impl AuthorityState {
    /// The authoritative pose.
    pub fn pose(self) -> PlayerPose {
        PlayerPose {
            position: self.position,
            velocity: self.velocity,
            yaw: wrap_heading(self.yaw),
        }
    }

    /// Whether every floating-point field is finite.
    pub fn is_finite(self) -> bool {
        finite_vec(self.position) && finite_vec(self.velocity) && self.yaw.is_finite()
    }

    /// Encodes the state with its co-op tag.
    pub fn encode(self) -> Result<Vec<u8>, NetError> {
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_AUTHORITY);
        w.write_varint(self.ack_seq);
        w.write_varint(self.tick);
        for value in [
            self.position.x,
            self.position.y,
            self.position.z,
            self.velocity.x,
            self.velocity.y,
            self.velocity.z,
            self.yaw,
        ] {
            w.write_u32(value.to_bits());
        }
        Ok(w.into_inner())
    }

    /// Decodes a tagged authority message, refusing a non-finite pose.
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut r = Reader::new(bytes);
        if r.read_u8()? != COOP_TAG_AUTHORITY {
            return Err(NetError::InvalidField("authority tag"));
        }
        let ack_seq = r.read_varint()?;
        let tick = r.read_varint()?;
        let mut values = [0.0f32; 7];
        for value in &mut values {
            *value = f32::from_bits(r.read_u32()?);
        }
        if !r.is_empty() {
            return Err(NetError::InvalidField("trailing bytes"));
        }
        let state = Self {
            ack_seq,
            tick,
            position: Vec3::new(values[0], values[1], values[2]),
            velocity: Vec3::new(values[3], values[4], values[5]),
            yaw: values[6],
        };
        if !state.is_finite() {
            return Err(NetError::InvalidField("authority pose is not finite"));
        }
        Ok(state)
    }
}

/// Capsule shape a hitscan resolves against: feet, radius, height, alive.
type ShotTarget = (Vec3, f32, f32, bool);

/// Authoritative outcome of one applied fire sequence.
///
/// Produced only by the host's weapon and replicated to the join; the join's
/// own copy is a prediction and is never sent back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShotResult {
    /// Input sequence that carried the trigger sample.
    pub seq: u32,
    /// Whether the weapon actually fired (false: cooldown, empty or reloading).
    pub fired: bool,
    /// Entity id the shot hit, when it hit one. Resolved on the host only.
    pub hit: Option<u32>,
}

impl ShotResult {
    fn write(self, w: &mut Writer) {
        w.write_varint(self.seq);
        w.write_u8(u8::from(self.fired));
        match self.hit {
            Some(id) => {
                w.write_u8(1);
                w.write_varint(id);
            }
            None => w.write_u8(0),
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, NetError> {
        let seq = r.read_varint()?;
        let fired = match r.read_u8()? {
            0 => false,
            1 => true,
            _ => return Err(NetError::InvalidField("shot fired flag")),
        };
        let hit = match r.read_u8()? {
            0 => None,
            1 => Some(r.read_varint()?),
            _ => return Err(NetError::InvalidField("shot hit flag")),
        };
        Ok(Self { seq, fired, hit })
    }
}

/// The host's authoritative combat state for the joining player.
///
/// `ack_seq` is the newest input sequence the host applied; every shot in
/// `shots` is at or before it. `magazine` and `reserve` are the weapon's ammo
/// after those shots, which is what the join rebases on. The host repeats the
/// state until the join acknowledges it, so a lost message costs one round
/// trip, not the outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombatState {
    pub ack_seq: u32,
    pub tick: u32,
    /// Shot outcomes since the join's last acknowledged state, oldest first.
    pub shots: Vec<ShotResult>,
    pub magazine: u32,
    pub reserve: u32,
}

impl CombatState {
    /// Encodes the state with its co-op tag.
    pub fn encode(&self) -> Result<Vec<u8>, NetError> {
        if self.shots.len() > MAX_COMBAT_SHOTS {
            return Err(NetError::InvalidField("too many shot results"));
        }
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_COMBAT);
        w.write_varint(self.ack_seq);
        w.write_varint(self.tick);
        w.write_varint(self.shots.len() as u32);
        for shot in &self.shots {
            shot.write(&mut w);
        }
        w.write_varint(self.magazine);
        w.write_varint(self.reserve);
        Ok(w.into_inner())
    }

    /// Decodes a tagged combat message.
    ///
    /// Refuses a shot count over [`MAX_COMBAT_SHOTS`], a non-boolean fired or
    /// hit flag, truncation and trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut r = Reader::new(bytes);
        if r.read_u8()? != COOP_TAG_COMBAT {
            return Err(NetError::InvalidField("combat tag"));
        }
        let ack_seq = r.read_varint()?;
        let tick = r.read_varint()?;
        let count = r.read_varint()? as usize;
        if count > MAX_COMBAT_SHOTS {
            return Err(NetError::InvalidField("too many shot results"));
        }
        let mut shots = Vec::with_capacity(count);
        for _ in 0..count {
            shots.push(ShotResult::read(&mut r)?);
        }
        let magazine = r.read_varint()?;
        let reserve = r.read_varint()?;
        if !r.is_empty() {
            return Err(NetError::InvalidField("trailing bytes"));
        }
        Ok(Self {
            ack_seq,
            tick,
            shots,
            magazine,
            reserve,
        })
    }
}

/// Application messages the co-op slice multiplexes on a session's channel.
///
/// The session decodes these next to [`NetMessage`]'s deltas and pings; a
/// datagram that is neither is still just one dropped datagram.
#[derive(Debug, Clone, PartialEq)]
pub enum CoopMessage {
    /// Joining peer -> host: a window of input frames.
    Input(InputPacket),
    /// Host -> joining peer: acknowledgement and authoritative pose.
    Authority(AuthorityState),
    /// Host -> joining peer: authoritative shot outcomes and ammo.
    Combat(CombatState),
}

impl CoopMessage {
    /// Encodes the message for the session's channel.
    pub fn encode(&self) -> Result<Vec<u8>, NetError> {
        match self {
            CoopMessage::Input(packet) => packet.encode(),
            CoopMessage::Authority(state) => state.encode(),
            CoopMessage::Combat(state) => state.encode(),
        }
    }

    /// Decodes one tagged co-op message.
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        match bytes.first().copied() {
            Some(COOP_TAG_INPUT) => Ok(CoopMessage::Input(InputPacket::decode(bytes)?)),
            Some(COOP_TAG_AUTHORITY) => Ok(CoopMessage::Authority(AuthorityState::decode(bytes)?)),
            Some(COOP_TAG_COMBAT) => Ok(CoopMessage::Combat(CombatState::decode(bytes)?)),
            _ => Err(NetError::InvalidField("coop message tag")),
        }
    }
}

/// Kinematic state of one player, in engine units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerPose {
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
}

impl PlayerPose {
    /// A pose standing at `position`, facing `yaw`.
    pub fn at(position: Vec3, yaw: f32) -> Self {
        Self {
            position: finite_or_zero(position),
            velocity: Vec3::ZERO,
            yaw: wrap_heading(yaw),
        }
    }

    /// The replicated entity for this pose.
    pub fn entity(self, id: u32) -> NetplayEntity {
        NetplayEntity::new(id, self.position, self.velocity, self.yaw)
            .with_kind(EntityKind::Player)
    }
}

/// One deterministic input step, shared by prediction and the host's copy.
///
/// Both sides run exactly this function on exactly the same quantized frame
/// and `dt`, which is what makes a replayed prediction equal the authority.
pub fn step_player(pose: &mut PlayerPose, frame: &InputFrame, speed: f32, dt: f32) {
    pose.yaw = frame.aim_yaw();
    pose.velocity = frame.movement() * speed;
    pose.position += pose.velocity * dt;
}

/// One sample of local input for the co-op slice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoopInput {
    /// Planar movement intent; `y` is ignored.
    pub movement: Vec3,
    /// Aim heading in radians.
    pub aim_yaw: f32,
    /// Whether the fire button is held for this sample.
    pub fire: bool,
}

impl CoopInput {
    pub fn new(movement: Vec3, aim_yaw: f32, fire: bool) -> Self {
        Self {
            movement,
            aim_yaw,
            fire,
        }
    }
}

/// The joining peer's predicted copy of its own player.
///
/// Every accepted input is applied locally and kept until the host
/// acknowledges it. An authority message rebases the pose and replays the
/// still-unacknowledged window, so the prediction converges to the host's
/// authoritative pose instead of drifting away.
#[derive(Debug, Clone)]
pub struct PredictedPlayer {
    id: u32,
    pose: PlayerPose,
    pending: Vec<InputFrame>,
    next_seq: u32,
    last_acked: Option<u32>,
    max_pending: usize,
    dropped: u64,
}

impl PredictedPlayer {
    /// A player at `spawn` with room for `max_pending` unacknowledged inputs.
    pub fn new(id: u32, spawn: Vec3, max_pending: usize) -> Self {
        Self {
            id,
            pose: PlayerPose::at(spawn, 0.0),
            pending: Vec::new(),
            next_seq: 1,
            last_acked: None,
            max_pending: max_pending.clamp(1, MAX_PENDING_INPUTS),
            dropped: 0,
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn pose(&self) -> PlayerPose {
        self.pose
    }

    /// The unacknowledged input window, oldest first.
    pub fn pending(&self) -> &[InputFrame] {
        &self.pending
    }

    pub fn last_acked(&self) -> Option<u32> {
        self.last_acked
    }

    /// Inputs refused because the unacknowledged window was full.
    pub fn dropped_inputs(&self) -> u64 {
        self.dropped
    }

    /// The replicated entity for the predicted pose.
    pub fn entity(&self) -> NetplayEntity {
        self.pose.entity(self.id)
    }

    /// Predicts and queues one input.
    ///
    /// Returns `None` when the input was refused: the unacknowledged window is
    /// full (see the policy in the module docs) or the sequence space is
    /// exhausted. A refused input is never applied locally either, so the
    /// prediction keeps describing exactly the inputs the host can still
    /// receive.
    pub fn record(
        &mut self,
        input: CoopInput,
        tick: u32,
        speed: f32,
        dt: f32,
    ) -> Option<InputFrame> {
        if self.next_seq == u32::MAX || self.pending.len() >= self.max_pending {
            self.dropped += 1;
            return None;
        }
        let frame = InputFrame::new(self.next_seq, tick, input.movement, input.aim_yaw, input.fire);
        self.next_seq += 1;
        step_player(&mut self.pose, &frame, speed, dt);
        self.pending.push(frame);
        Some(frame)
    }

    /// The window of unacknowledged inputs to send, oldest first.
    pub fn input_packet(&self) -> Option<InputPacket> {
        if self.pending.is_empty() {
            return None;
        }
        let start = self.pending.len().saturating_sub(MAX_INPUTS_PER_PACKET);
        Some(InputPacket {
            frames: self.pending[start..].to_vec(),
        })
    }

    /// Rebases the prediction on `authority` and replays what it does not cover.
    ///
    /// Returns the distance, in metres, the predicted position moved, or
    /// `None` when the message was ignored: a non-finite pose, a sequence this
    /// join never authored, or one not newer than the last acknowledgement
    /// already applied.
    pub fn reconcile(
        &mut self,
        authority: &AuthorityState,
        speed: f32,
        dt: f32,
    ) -> Option<f32> {
        if !authority.is_finite() || authority.ack_seq >= self.next_seq {
            return None;
        }
        if self
            .last_acked
            .is_some_and(|last| authority.ack_seq <= last)
        {
            return None;
        }
        let before = self.pose.position;
        self.pending.retain(|frame| frame.seq > authority.ack_seq);
        self.pose = authority.pose();
        for frame in &self.pending {
            step_player(&mut self.pose, frame, speed, dt);
        }
        self.last_acked = Some(authority.ack_seq);
        Some((self.pose.position - before).length())
    }
}

/// The joining peer's predicted copy of its own weapon.
///
/// It runs the same [`Weapon`] as the host, one tick and one trigger sample per
/// accepted input frame, and keeps the weapon state after every frame so an
/// authority message can rebase exactly: restore the state after the
/// acknowledged sequence, adopt the host's ammo, then replay the
/// still-unacknowledged frames. Like [`PredictedPlayer`], the prediction is
/// corrected on authority, never trusted.
#[derive(Debug, Clone)]
pub struct PredictedWeapon {
    class: WeaponClass,
    weapon: Weapon,
    /// Weapon state after every recorded frame, oldest first. Bounded by
    /// [`MAX_PENDING_INPUTS`]: a frame that falls out is too old to rebase.
    history: Vec<(u32, Weapon)>,
    /// Fire outcomes predicted for sequences the host has not acknowledged.
    pending: Vec<ShotResult>,
    last_recorded: Option<u32>,
    last_acked: Option<u32>,
    corrections: u64,
}

impl PredictedWeapon {
    /// A predicted weapon of `class`, at its full starting ammo.
    pub fn new(class: WeaponClass) -> Self {
        Self {
            class,
            weapon: Weapon::of_class(class),
            history: Vec::new(),
            pending: Vec::new(),
            last_recorded: None,
            last_acked: None,
            corrections: 0,
        }
    }

    pub fn class(&self) -> WeaponClass {
        self.class
    }

    /// The predicted weapon state.
    pub fn weapon(&self) -> &Weapon {
        &self.weapon
    }

    pub fn last_acked(&self) -> Option<u32> {
        self.last_acked
    }

    /// Authority messages that disagreed with the prediction.
    pub fn corrections(&self) -> u64 {
        self.corrections
    }

    /// Predicts one accepted input frame: one weapon tick and one trigger
    /// sample, exactly the pair the host runs for the same sequence.
    pub fn record(&mut self, frame: &InputFrame, dt: f32) {
        self.weapon.tick(dt);
        let fired = self.weapon.try_fire(false, frame.fire).is_some();
        if frame.fire {
            self.pending.push(ShotResult {
                seq: frame.seq,
                fired,
                hit: None,
            });
        }
        self.last_recorded = Some(frame.seq);
        self.history.push((frame.seq, self.weapon.clone()));
        while self.history.len() > MAX_PENDING_INPUTS {
            let (oldest, _) = self.history.remove(0);
            self.pending.retain(|shot| shot.seq > oldest);
        }
    }

    /// Rebases on the host's combat state and replays the unacknowledged
    /// frames of `pending_frames`.
    ///
    /// Returns how many shot outcomes were compared and whether the predicted
    /// fire disagreed with the host, or `None` when the state is stale, acks a
    /// sequence this join never recorded, or falls outside the kept history.
    pub fn reconcile(
        &mut self,
        state: &CombatState,
        pending_frames: &[InputFrame],
        dt: f32,
    ) -> Option<(usize, bool)> {
        if self
            .last_recorded
            .is_none_or(|last| state.ack_seq > last)
        {
            return None;
        }
        if self
            .last_acked
            .is_some_and(|last| state.ack_seq <= last)
        {
            return None;
        }
        let index = self
            .history
            .iter()
            .position(|(seq, _)| *seq == state.ack_seq)?;
        let mut compared = 0usize;
        let mut corrected = false;
        for shot in state.shots.iter().filter(|shot| shot.seq <= state.ack_seq) {
            if let Some(predicted) = self.pending.iter().find(|predicted| predicted.seq == shot.seq)
            {
                compared += 1;
                corrected |= predicted.fired != shot.fired;
            }
        }
        if corrected {
            self.corrections += 1;
        }
        // The state after the acknowledged frame, with the host's ammo; the
        // rest of that state is the join's own prediction and replay base.
        let mut weapon = self.history[index].1.clone();
        weapon.in_magazine = state.magazine;
        weapon.reserve = state.reserve;
        self.history.clear();
        self.pending.retain(|shot| shot.seq > state.ack_seq);
        for frame in pending_frames
            .iter()
            .filter(|frame| frame.seq > state.ack_seq)
        {
            weapon.tick(dt);
            let fired = weapon.try_fire(false, frame.fire).is_some();
            if frame.fire {
                self.pending.push(ShotResult {
                    seq: frame.seq,
                    fired,
                    hit: None,
                });
            }
            self.history.push((frame.seq, weapon.clone()));
        }
        self.weapon = weapon;
        self.last_acked = Some(state.ack_seq);
        Some((compared, corrected))
    }
}

/// The host's authoritative copy of the joining player.
#[derive(Debug, Clone)]
struct RemotePlayer {
    id: u32,
    pose: PlayerPose,
    last_seq: Option<u32>,
}

impl RemotePlayer {
    fn new(id: u32, spawn: Vec3) -> Self {
        Self {
            id,
            pose: PlayerPose::at(spawn, 0.0),
            last_seq: None,
        }
    }

    /// Applies `frame` only if it is exactly the next sequence.
    fn apply(&mut self, frame: &InputFrame, speed: f32, dt: f32) -> bool {
        if self
            .last_seq
            .is_some_and(|last| frame.seq != last.saturating_add(1))
        {
            return false;
        }
        step_player(&mut self.pose, frame, speed, dt);
        self.last_seq = Some(frame.seq);
        true
    }

    fn authority(&self, tick: u32) -> Option<AuthorityState> {
        let ack_seq = self.last_seq?;
        Some(AuthorityState {
            ack_seq,
            tick,
            position: self.pose.position,
            velocity: self.pose.velocity,
            yaw: self.pose.yaw,
        })
    }

    fn entity(&self) -> NetplayEntity {
        self.pose.entity(self.id)
    }
}

/// Co-op slice configuration.
#[derive(Debug, Clone)]
pub struct CoopConfig {
    /// Session snapshot rate, in ticks per second.
    pub tick_rate: f64,
    /// Replicated entity cap; the joining player counts as one.
    pub max_entities: usize,
    /// Simulation step of one input frame, in seconds.
    pub input_dt: f32,
    /// Planar player speed, in metres per second.
    pub player_speed: f32,
    /// Ticks of interpolation delay applied to remote entities.
    pub interpolation_delay_ticks: u32,
    /// Unacknowledged inputs the join keeps for replay.
    pub max_pending_inputs: usize,
    /// Weapon the joining player carries; both peers build the same class.
    pub weapon: WeaponClass,
    /// Spawn of the joining player, shared by both peers.
    pub spawn: Vec3,
    /// In-process link used by [`CoopHost::pair`].
    pub link: LinkConfig,
    /// Seed of the in-process link.
    pub seed: u32,
    /// Whether [`CoopHost::pair`] runs the authenticated transport
    /// ([`NetplaySession::pair_authenticated_with`]) instead of the historical
    /// sessionless one. Off by default so the two paths can be compared.
    pub authenticated: bool,
}

impl Default for CoopConfig {
    fn default() -> Self {
        Self {
            tick_rate: DEFAULT_TICK_RATE,
            max_entities: MAX_NETPLAY_ENTITIES,
            input_dt: 1.0 / 60.0,
            player_speed: PLAYER_SPEED,
            interpolation_delay_ticks: 2,
            max_pending_inputs: MAX_PENDING_INPUTS,
            weapon: WeaponClass::Pistol,
            spawn: Vec3::ZERO,
            link: LinkConfig::default(),
            seed: 0x5eed_1234,
            authenticated: false,
        }
    }
}

impl CoopConfig {
    /// Rejects a configuration the co-op slice cannot honour.
    pub fn validate(&self) -> Result<(), NetplayError> {
        if !self.tick_rate.is_finite() || !(1.0..=MAX_TICK_RATE).contains(&self.tick_rate) {
            return Err(NetplayError::InvalidConfig(
                "co-op tick_rate must be finite and within 1..=240",
            ));
        }
        if self.max_entities == 0 || self.max_entities > MAX_NETPLAY_ENTITIES {
            return Err(NetplayError::InvalidConfig(
                "co-op max_entities must be within 1..=MAX_NETPLAY_ENTITIES",
            ));
        }
        if !self.input_dt.is_finite() || !(0.0..=1.0).contains(&self.input_dt) || self.input_dt == 0.0
        {
            return Err(NetplayError::InvalidConfig(
                "co-op input_dt must be finite and within 0..=1",
            ));
        }
        if !self.player_speed.is_finite() || !(0.0..=100.0).contains(&self.player_speed) {
            return Err(NetplayError::InvalidConfig(
                "co-op player_speed must be finite and within 0..=100",
            ));
        }
        if self.interpolation_delay_ticks > 30 {
            return Err(NetplayError::InvalidConfig(
                "co-op interpolation delay is capped at 30 ticks",
            ));
        }
        if self.max_pending_inputs == 0 || self.max_pending_inputs > MAX_PENDING_INPUTS {
            return Err(NetplayError::InvalidConfig(
                "co-op max_pending_inputs must be within 1..=MAX_PENDING_INPUTS",
            ));
        }
        if !finite_vec(self.spawn) {
            return Err(NetplayError::InvalidConfig("co-op spawn must be finite"));
        }
        let link = self.link;
        let rate_ok = |value: f64| value.is_finite() && value >= 0.0;
        let probability_ok = |value: f32| value.is_finite() && (0.0..=1.0).contains(&value);
        if !rate_ok(link.latency)
            || !rate_ok(link.jitter)
            || !rate_ok(link.reorder)
            || !probability_ok(link.loss)
            || !probability_ok(link.duplicate)
        {
            return Err(NetplayError::InvalidConfig(
                "co-op link parameters must be finite and non-negative, loss/duplicate within 0..=1",
            ));
        }
        Ok(())
    }
}

/// Something the co-op layer observed in one step.
#[derive(Debug, Clone, PartialEq)]
pub enum CoopEvent {
    /// The peer was first heard from.
    Connected,
    /// Host: an input frame was applied to the joining player.
    RemoteInput { seq: u32, fire: bool },
    /// Host: an input frame was ignored (replayed, gapped or duplicate).
    RemoteInputRejected { seq: u32 },
    /// Host: an applied fire sequence was resolved by the authoritative weapon.
    RemoteShot {
        seq: u32,
        fired: bool,
        hit: Option<u32>,
        magazine: u32,
    },
    /// Join: the prediction was rebased on authority; `correction` is the
    /// distance, in metres, the predicted position moved.
    Reconciled { ack_seq: u32, correction: f32 },
    /// Join: a combat authority message was applied. `shots` is how many shot
    /// outcomes were compared and `corrected` whether any predicted fire
    /// disagreed with the host.
    CombatReconciled {
        ack_seq: u32,
        shots: usize,
        corrected: bool,
    },
}

/// The authoritative end of a co-op slice.
///
/// Owns the session, the authoritative copy of the joining player and the
/// input policy. The caller supplies its own world (its player, cops,
/// vehicles) each step; the host replicates that world plus the joining player
/// and answers input with authority.
pub struct CoopHost {
    session: NetplaySession,
    remote: RemotePlayer,
    /// Authoritative weapon of the joining player.
    weapon: Weapon,
    /// Level the joining player's shots resolve against; empty until the
    /// caller installs the real one with [`CoopHost::set_level`].
    level: Level,
    /// Deterministic spread source, seeded from [`CoopConfig::seed`].
    rng: Rng,
    /// Recent shot outcomes, repeated until the join has acknowledged them.
    combat_log: VecDeque<ShotResult>,
    last_combat_sent: Option<u32>,
    rejected_combat: u64,
    speed: f32,
    input_dt: f32,
    now: f64,
    last_heartbeat: u32,
    events: Vec<CoopEvent>,
    applied: u64,
    ignored: u64,
}

impl CoopHost {
    /// Wraps a host-mode session.
    pub fn from_session(session: NetplaySession, config: &CoopConfig) -> Result<Self, NetplayError> {
        config.validate()?;
        if session.mode() != NetplayMode::Host {
            return Err(NetplayError::InvalidConfig(
                "a co-op host needs a host session",
            ));
        }
        Ok(Self {
            session,
            remote: RemotePlayer::new(JOIN_PLAYER_ID, config.spawn),
            weapon: Weapon::of_class(config.weapon),
            level: Level::empty(),
            rng: Rng::new(config.seed as u64),
            combat_log: VecDeque::new(),
            last_combat_sent: None,
            rejected_combat: 0,
            speed: config.player_speed,
            input_dt: config.input_dt,
            now: 0.0,
            last_heartbeat: 0,
            events: Vec::new(),
            applied: 0,
            ignored: 0,
        })
    }

    /// Two peers wired together in-process, under `config.link`.
    ///
    /// Runs the authenticated transport when [`CoopConfig::authenticated`] is
    /// set, and the historical sessionless one otherwise.
    pub fn pair(config: &CoopConfig) -> Result<(Self, CoopJoin), NetplayError> {
        config.validate()?;
        let (host, join) = if config.authenticated {
            NetplaySession::pair_authenticated_with(
                config.tick_rate,
                config.max_entities,
                config.link,
                config.seed,
            )?
        } else {
            NetplaySession::pair_with(
                config.tick_rate,
                config.max_entities,
                config.link,
                config.seed,
            )?
        };
        Ok((
            Self::from_session(host, config)?,
            CoopJoin::from_session(join, config)?,
        ))
    }

    /// [`Self::pair`] over the authenticated transport.
    pub fn pair_authenticated(config: &CoopConfig) -> Result<(Self, CoopJoin), NetplayError> {
        Self::pair(&CoopConfig {
            authenticated: true,
            ..config.clone()
        })
    }

    pub fn session(&self) -> &NetplaySession {
        &self.session
    }

    /// The authoritative joining player as replicated.
    pub fn remote_player(&self) -> NetplayEntity {
        self.remote.entity()
    }

    /// The authoritative joining player's pose.
    pub fn remote_pose(&self) -> PlayerPose {
        self.remote.pose
    }

    /// Input frames applied to the joining player.
    pub fn applied_inputs(&self) -> u64 {
        self.applied
    }

    /// Input frames ignored as replays, gaps or duplicates.
    pub fn ignored_inputs(&self) -> u64 {
        self.ignored
    }

    /// Events produced since the last [`Self::step`] (or direct packet call).
    pub fn events(&self) -> &[CoopEvent] {
        &self.events
    }

    /// Applies one input packet; returns the newest applied sequence.
    ///
    /// This is the transport-independent entry point [`Self::step`] uses for
    /// every decoded packet, exposed so an integration can feed input from a
    /// different channel, or test the loss policy by simply not delivering a
    /// packet. Without host entities a shot can only hit level geometry (see
    /// [`Self::set_level`]); [`Self::step`] resolves against its world.
    pub fn apply_input_packet(&mut self, packet: &InputPacket) -> Option<u32> {
        self.apply_input_packet_against(packet, &[])
    }

    /// [`Self::apply_input_packet`] with the host entities a shot can hit.
    fn apply_input_packet_against(
        &mut self,
        packet: &InputPacket,
        targets: &[NetplayEntity],
    ) -> Option<u32> {
        let mut newest = None;
        for frame in &packet.frames {
            if !self.remote.apply(frame, self.speed, self.input_dt) {
                self.ignored += 1;
                self.events.push(CoopEvent::RemoteInputRejected { seq: frame.seq });
                continue;
            }
            self.applied += 1;
            newest = Some(frame.seq);
            self.events.push(CoopEvent::RemoteInput {
                seq: frame.seq,
                fire: frame.fire,
            });
            if let Some(shot) = self.resolve_shot(frame, targets) {
                self.events.push(CoopEvent::RemoteShot {
                    seq: shot.seq,
                    fired: shot.fired,
                    hit: shot.hit,
                    magazine: self.weapon.in_magazine,
                });
                self.combat_log.push_back(shot);
                while self.combat_log.len() > MAX_COMBAT_LOG {
                    self.combat_log.pop_front();
                }
            }
        }
        newest
    }

    /// Runs one applied frame through the authoritative weapon.
    ///
    /// The trigger is sampled for every frame so the weapon's latch follows
    /// the same sequence as the join's, but a result is only produced for a
    /// frame that carried the fire bit. A fired shot is resolved by the real
    /// [`hitscan`] against the host's level and the entities in `targets`; the
    /// caller's slice order is preserved so the actor index maps back to the
    /// entity id. The join never runs this: its hit report does not exist.
    fn resolve_shot(
        &mut self,
        frame: &InputFrame,
        targets: &[NetplayEntity],
    ) -> Option<ShotResult> {
        self.weapon.tick(self.input_dt);
        let spread = self.weapon.try_fire(false, frame.fire);
        if !frame.fire {
            return None;
        }
        let mut hit = None;
        if let Some(spread) = spread {
            let origin = self.remote.pose.position + Vec3::new(0.0, PLAYER_HEIGHT - 0.14, 0.0);
            let aim = frame.aim_yaw();
            let forward = Vec3::new(aim.sin(), 0.0, aim.cos());
            let dir = spread_dir(forward, spread, &mut self.rng);
            let capsules: Vec<ShotTarget> = targets
                .iter()
                .map(|target| (target.position, PLAYER_RADIUS, PLAYER_HEIGHT, true))
                .collect();
            let spec = self.weapon.spec();
            if let Some(shot) = hitscan(&self.level, origin, dir, &spec, &capsules) {
                if let Some(actor) = shot.actor {
                    hit = targets.get(actor).map(|target| target.id);
                }
                self.weapon.record_hit(Some(shot));
            }
        }
        Some(ShotResult {
            seq: frame.seq,
            fired: spread.is_some(),
            hit,
        })
    }

    /// The authoritative weapon of the joining player.
    pub fn remote_weapon(&self) -> &Weapon {
        &self.weapon
    }

    /// Installs the level the joining player's shots resolve against.
    ///
    /// Without one the host resolves against an empty level: entity capsules
    /// still hit, world geometry never does.
    pub fn set_level(&mut self, level: Level) {
        self.level = level;
    }

    /// Combat messages from the joining peer that were discarded.
    pub fn rejected_combat_reports(&self) -> u64 {
        self.rejected_combat
    }

    /// One fixed step: advance the clock, pump the transport, apply input,
    /// publish the world and answer the join.
    ///
    /// `world` is the host's authoritative entity list (its player, cops,
    /// vehicles). The joining player is appended to it, so `world` must not
    /// contain [`JOIN_PLAYER_ID`].
    pub fn step(&mut self, dt: f64, world: &[NetplayEntity]) -> Result<&[CoopEvent], NetplayError> {
        if dt.is_finite() && dt > 0.0 {
            self.now += dt;
        }
        self.session.advance(self.now)?;
        self.events.clear();

        let events = self.session.poll(self.now)?;
        for event in events {
            if let NetplayEvent::Connected = event {
                self.events.push(CoopEvent::Connected);
            }
        }

        let mut authority_due = false;
        for message in self.session.take_coop_messages() {
            match message {
                CoopMessage::Input(packet) => {
                    authority_due |=
                        self.apply_input_packet_against(&packet, world).is_some();
                }
                // Combat is only ever host -> join: a join cannot report a
                // hit or author the host's ammo. Count and discard it.
                CoopMessage::Combat(_) => self.rejected_combat += 1,
                // Authority is only ever host -> join too.
                CoopMessage::Authority(_) => {}
            }
        }

        if world.iter().any(|entity| entity.id == self.remote.id) {
            return Err(NetplayError::DuplicateEntity(self.remote.id));
        }
        let mut entities = Vec::with_capacity(world.len() + 1);
        entities.extend_from_slice(world);
        entities.push(self.remote.entity());
        self.session.snapshot(&entities)?;

        let tick = self.session.tick();
        if authority_due || tick.wrapping_sub(self.last_heartbeat) >= AUTHORITY_HEARTBEAT_TICKS {
            if let Some(authority) = self.remote.authority(tick) {
                // Backpressure leaves the heartbeat due; it is retried next step.
                if self.session.send_coop(&CoopMessage::Authority(authority))? {
                    self.last_heartbeat = tick;
                }
            }
            self.send_combat_state(tick)?;
        }
        Ok(&self.events)
    }

    /// Publishes the authoritative combat state: the newest applied sequence,
    /// the shot results not sent yet, and the weapon's ammo.
    ///
    /// It is repeated with the authority heartbeat so a join that missed a
    /// message still converges on the ammo; only the entries the join has not
    /// acknowledged are carried, and a bounded slice of those at that.
    fn send_combat_state(&mut self, tick: u32) -> Result<(), NetplayError> {
        let Some(ack_seq) = self.remote.last_seq else {
            return Ok(());
        };
        let shots: Vec<ShotResult> = self
            .combat_log
            .iter()
            .copied()
            .filter(|shot| self.last_combat_sent.is_none_or(|sent| shot.seq > sent))
            .take(MAX_COMBAT_SHOTS)
            .collect();
        let newest = shots.last().map(|shot| shot.seq);
        let state = CombatState {
            ack_seq,
            tick,
            shots,
            magazine: self.weapon.in_magazine,
            reserve: self.weapon.reserve,
        };
        if self.session.send_coop(&CoopMessage::Combat(state))? {
            if let Some(newest) = newest {
                self.last_combat_sent = Some(newest);
            }
        }
        Ok(())
    }
}

/// The joining end of a co-op slice.
///
/// Owns the session, its predicted player and the remote-world interpolator.
pub struct CoopJoin {
    session: NetplaySession,
    predicted: PredictedPlayer,
    /// Predicted copy of the joining player's weapon.
    weapon: PredictedWeapon,
    interpolator: RemoteInterpolator,
    remote_world: Vec<NetplayEntity>,
    last_sample: Option<u32>,
    speed: f32,
    input_dt: f32,
    now: f64,
    events: Vec<CoopEvent>,
    reconciliations: u64,
}

impl CoopJoin {
    /// Wraps a join-mode session.
    pub fn from_session(session: NetplaySession, config: &CoopConfig) -> Result<Self, NetplayError> {
        config.validate()?;
        if session.mode() != NetplayMode::Join {
            return Err(NetplayError::InvalidConfig(
                "a co-op join needs a join session",
            ));
        }
        Ok(Self {
            session,
            predicted: PredictedPlayer::new(
                JOIN_PLAYER_ID,
                config.spawn,
                config.max_pending_inputs,
            ),
            weapon: PredictedWeapon::new(config.weapon),
            interpolator: RemoteInterpolator::new(
                config.interpolation_delay_ticks,
                config.tick_rate,
            ),
            remote_world: Vec::new(),
            last_sample: None,
            speed: config.player_speed,
            input_dt: config.input_dt,
            now: 0.0,
            events: Vec::new(),
            reconciliations: 0,
        })
    }

    pub fn session(&self) -> &NetplaySession {
        &self.session
    }

    pub fn predicted_player(&self) -> &PredictedPlayer {
        &self.predicted
    }

    /// The predicted weapon of the joining player.
    pub fn predicted_weapon(&self) -> &PredictedWeapon {
        &self.weapon
    }

    /// The predicted local player as a replicated entity.
    pub fn predicted_entity(&self) -> NetplayEntity {
        self.predicted.entity()
    }

    /// The host world as last applied, without this peer's own player.
    pub fn remote_world(&self) -> &[NetplayEntity] {
        &self.remote_world
    }

    /// Remote entities interpolated at the current tick.
    pub fn render_entities(&self) -> Vec<InterpolatedEntity> {
        self.interpolator.sample(self.session.tick() as f64)
    }

    pub fn interpolator(&self) -> &RemoteInterpolator {
        &self.interpolator
    }

    /// Authority messages that rebased the prediction.
    pub fn reconciliations(&self) -> u64 {
        self.reconciliations
    }

    pub fn events(&self) -> &[CoopEvent] {
        &self.events
    }

    /// One fixed step: sample input, send the unacknowledged window, pump the
    /// transport, apply replication, interpolate and reconcile.
    pub fn step(&mut self, dt: f64, input: Option<CoopInput>) -> Result<&[CoopEvent], NetplayError> {
        if dt.is_finite() && dt > 0.0 {
            self.now += dt;
        }
        self.session.advance(self.now)?;
        self.events.clear();

        if let Some(input) = input {
            if let Some(frame) =
                self.predicted
                    .record(input, self.session.tick(), self.speed, self.input_dt)
            {
                self.weapon.record(&frame, self.input_dt);
            }
        }
        if let Some(packet) = self.predicted.input_packet() {
            // The window is repeated until acknowledged. Backpressure leaves it
            // pending, so it is simply retried on the next tick.
            self.session.send_coop(&CoopMessage::Input(packet))?;
        }

        let events = self.session.poll(self.now)?;
        let mut delta = false;
        for event in events {
            match event {
                NetplayEvent::Connected => self.events.push(CoopEvent::Connected),
                NetplayEvent::Delta { .. } => delta = true,
            }
        }

        self.remote_world.clear();
        self.session.apply_remote(&mut self.remote_world);
        // The host replicates the authoritative copy of this peer too; the
        // join renders its own player from the prediction, not from the wire.
        self.remote_world.retain(|entity| entity.id != JOIN_PLAYER_ID);
        let remote_tick = self.session.remote_tick();
        if delta && self.last_sample != Some(remote_tick) {
            self.last_sample = Some(remote_tick);
            self.interpolator
                .push(remote_tick, self.remote_world.iter().copied());
        }

        for message in self.session.take_coop_messages() {
            match message {
                // Input is only ever join -> host; the host cannot send it.
                CoopMessage::Input(_) => {}
                CoopMessage::Authority(authority) => {
                    if let Some(correction) =
                        self.predicted
                            .reconcile(&authority, self.speed, self.input_dt)
                    {
                        self.reconciliations += 1;
                        self.events.push(CoopEvent::Reconciled {
                            ack_seq: authority.ack_seq,
                            correction,
                        });
                    }
                }
                CoopMessage::Combat(state) => {
                    if let Some((shots, corrected)) = self.weapon.reconcile(
                        &state,
                        self.predicted.pending(),
                        self.input_dt,
                    ) {
                        self.events.push(CoopEvent::CombatReconciled {
                            ack_seq: state.ack_seq,
                            shots,
                            corrected,
                        });
                    }
                }
            }
        }
        Ok(&self.events)
    }
}

/// One received remote world, keyed by its host tick.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteSample {
    pub tick: u32,
    pub entities: Vec<NetplayEntity>,
}

/// Locomotion state derived from replicated motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteLocomotion {
    Idle,
    Walk,
    Run,
    Drive,
}

/// Animation pose for one remote entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemoteAnimation {
    pub locomotion: RemoteLocomotion,
    /// Normalised cycle phase in `0..1`.
    pub phase: f32,
    /// Planar speed, in metres per second, the state was chosen from.
    pub speed: f32,
}

/// One remote entity interpolated to a render tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterpolatedEntity {
    pub id: u32,
    pub kind: EntityKind,
    pub model: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub yaw: f32,
    pub animation: RemoteAnimation,
}

/// Cycle length, in metres, used to derive the animation phase.
const ANIMATION_STRIDE: f32 = 2.0;

/// Derives a locomotion pose from replicated motion.
///
/// `seconds` is the time the pose is sampled at; the phase is the distance
/// travelled over one stride, wrapped into `0..1`, so a faster entity cycles
/// faster and a still one holds its phase.
pub fn animation_for(kind: EntityKind, velocity: Vec3, seconds: f32) -> RemoteAnimation {
    let speed = Vec3::new(velocity.x, 0.0, velocity.z).length();
    let locomotion = match kind {
        EntityKind::Vehicle => RemoteLocomotion::Drive,
        _ if speed < 0.1 => RemoteLocomotion::Idle,
        _ if speed < 4.0 => RemoteLocomotion::Walk,
        _ => RemoteLocomotion::Run,
    };
    let phase = if speed > 0.0 && seconds.is_finite() {
        (seconds * speed / ANIMATION_STRIDE).rem_euclid(1.0)
    } else {
        0.0
    };
    RemoteAnimation {
        locomotion,
        phase,
        speed,
    }
}

/// Blends two headings along the shorter arc.
fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let mut delta = (b - a).rem_euclid(std::f32::consts::TAU);
    if delta > std::f32::consts::PI {
        delta -= std::f32::consts::TAU;
    }
    (a + delta * t).rem_euclid(std::f32::consts::TAU)
}

/// Blends the world of two samples at `t` and derives each entity's animation.
fn blend_world(a: &RemoteSample, b: &RemoteSample, t: f32, tick_rate: f64) -> Vec<InterpolatedEntity> {
    let tick = a.tick as f32 + (b.tick - a.tick) as f32 * t;
    let seconds = tick / tick_rate as f32;
    let mut out = Vec::with_capacity(b.entities.len());
    for newer in &b.entities {
        let older = a.entities.iter().find(|entity| entity.id == newer.id);
        let (position, velocity, yaw) = match older {
            Some(older) => (
                older.position.lerp(&newer.position, t),
                older.velocity.lerp(&newer.velocity, t),
                lerp_angle(older.yaw, newer.yaw, t),
            ),
            // An entity the older sample did not have simply appears at its
            // newer state; there is nothing to interpolate from.
            None => (newer.position, newer.velocity, newer.yaw),
        };
        out.push(InterpolatedEntity {
            id: newer.id,
            kind: newer.kind,
            model: newer.model,
            position,
            velocity,
            yaw,
            animation: animation_for(newer.kind, velocity, seconds),
        });
    }
    out
}

/// Interpolates the remote world between the last received snapshots.
///
/// Remote state arrives at the host's snapshot rate and in bursts, so it is
/// rendered slightly in the past: the sampler picks the two samples around
/// `now - delay` and blends them. It never extrapolates past the newest
/// sample; when the render time is beyond it the newest state is held.
#[derive(Debug, Clone)]
pub struct RemoteInterpolator {
    samples: VecDeque<RemoteSample>,
    delay_ticks: f64,
    tick_rate: f64,
}

impl RemoteInterpolator {
    /// An interpolator delaying by `delay_ticks` (capped at 30) at `tick_rate`.
    pub fn new(delay_ticks: u32, tick_rate: f64) -> Self {
        Self {
            samples: VecDeque::new(),
            delay_ticks: delay_ticks.min(30) as f64,
            tick_rate: if tick_rate.is_finite() && tick_rate > 0.0 {
                tick_rate
            } else {
                DEFAULT_TICK_RATE
            },
        }
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn oldest_tick(&self) -> Option<u32> {
        self.samples.front().map(|sample| sample.tick)
    }

    pub fn newest_tick(&self) -> Option<u32> {
        self.samples.back().map(|sample| sample.tick)
    }

    /// Adds one sample; a tick not newer than the newest one is refused.
    pub fn push(&mut self, tick: u32, entities: impl IntoIterator<Item = NetplayEntity>) -> bool {
        if self
            .samples
            .back()
            .is_some_and(|newest| tick <= newest.tick)
        {
            return false;
        }
        self.samples.push_back(RemoteSample {
            tick,
            entities: entities.into_iter().collect(),
        });
        while self.samples.len() > MAX_INTERPOLATION_SAMPLES {
            self.samples.pop_front();
        }
        true
    }

    /// The remote world blended at `now_tick` (a session tick).
    pub fn sample(&self, now_tick: f64) -> Vec<InterpolatedEntity> {
        let (Some(first), Some(last)) = (self.samples.front(), self.samples.back()) else {
            return Vec::new();
        };
        let now = if now_tick.is_finite() { now_tick } else { 0.0 };
        let render = now - self.delay_ticks;
        if render <= first.tick as f64 {
            return blend_world(first, first, 0.0, self.tick_rate);
        }
        if render >= last.tick as f64 {
            return blend_world(last, last, 0.0, self.tick_rate);
        }
        for (a, b) in self.samples.iter().zip(self.samples.iter().skip(1)) {
            if render >= a.tick as f64 && render <= b.tick as f64 {
                let span = (b.tick - a.tick) as f64;
                let t = if span > 0.0 {
                    ((render - a.tick as f64) / span) as f32
                } else {
                    1.0
                };
                return blend_world(a, b, t, self.tick_rate);
            }
        }
        blend_world(last, last, 0.0, self.tick_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_net::snapshot::{Delta, EntityDelta};
    use ow_net::state::FIELD_POSITION;
    use ow_net::transport::ReliableChannel;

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
            // Post-#4: a forged header tag or a downgraded framing is one
            // datagram, not a dead channel - the whole point of verifying
            // before touching state.
            TransportError::UnauthenticatedHeader,
            TransportError::UnsupportedVersion { magic: 0x4647_5431 },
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

    // -- Co-op slice -------------------------------------------------------

    /// A co-op config with a deterministic in-process link of `latency`.
    fn coop_config(latency: f64) -> CoopConfig {
        CoopConfig {
            link: LinkConfig {
                latency,
                jitter: 0.0,
                loss: 0.0,
                duplicate: 0.0,
                reorder: 0.0,
            },
            seed: 7,
            ..CoopConfig::default()
        }
    }

    /// One session tick per step at the default rate.
    fn coop_dt() -> f64 {
        1.0 / DEFAULT_TICK_RATE
    }

    fn cop(id: u32, x: f32) -> NetplayEntity {
        NetplayEntity::new(id, Vec3::new(x, 0.0, 0.0), Vec3::ZERO, 0.0)
            .with_kind(EntityKind::Ped)
            .with_model(4)
    }

    fn car(id: u32, x: f32) -> NetplayEntity {
        NetplayEntity::new(id, Vec3::new(x, 0.0, 2.0), Vec3::ZERO, 0.0)
            .with_kind(EntityKind::Vehicle)
            .with_model(2)
    }

    /// The host's world: its player, a cop and a vehicle.
    fn host_world() -> Vec<NetplayEntity> {
        vec![
            NetplayEntity::new(HOST_PLAYER_ID, Vec3::new(-2.0, 0.0, 0.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Player),
            cop(10, 3.0),
            car(11, -4.0),
        ]
    }

    /// Queues `bytes` on `session`'s own channel, as the peer would have sent
    /// them. Tests only: the transport is in-process and private.
    fn inject_datagram(session: &mut NetplaySession, bytes: Vec<u8>) {
        match &mut session.transport {
            Transport::InProcess { link, side } => {
                let side = *side;
                let mut loopback = link.borrow_mut();
                let channel = match side {
                    Side::Client => &mut loopback.client,
                    Side::Server => &mut loopback.server,
                };
                channel.queue(bytes).expect("the injected payload fits");
            }
            _ => panic!("only the in-process transport is injectable"),
        }
    }

    #[test]
    fn input_frames_round_trip_and_sanitize() {
        // Non-finite and vertical movement is sanitized before it is encoded.
        let frame = InputFrame::new(7, 3, Vec3::new(f32::NAN, 9.0, f32::INFINITY), f32::NAN, true);
        assert_eq!(frame.movement(), Vec3::ZERO);
        assert_eq!(frame.aim_yaw(), 0.0);

        let frame = InputFrame::new(8, 4, Vec3::new(0.5, 5.0, 0.5), 1.25, false);
        let packet = InputPacket::new(vec![frame]).unwrap();
        let decoded = InputPacket::decode(&packet.encode().unwrap()).unwrap();
        assert_eq!(decoded.frames, vec![frame]);
        // Planar and within the unit stick.
        assert_eq!(decoded.frames[0].movement().y, 0.0);
        assert!(decoded.frames[0].movement().length() <= 1.0 + 1e-6);

        // A full-stick diagonal is clamped to unit length by both sides.
        let frame = InputFrame::new(9, 0, Vec3::ONE, 0.0, false);
        assert!(frame.movement().length() <= 1.0 + 1e-6);
    }

    #[test]
    fn input_packets_are_bounded_and_reject_garbage() {
        let many = vec![InputFrame::new(1, 0, Vec3::ZERO, 0.0, false); MAX_INPUTS_PER_PACKET + 1];
        assert!(InputPacket::new(many).is_err());

        // An oversized payload is refused before it is parsed.
        let oversized = vec![COOP_TAG_INPUT; MAX_INPUT_PACKET_BYTES + 1];
        assert!(InputPacket::decode(&oversized).is_err());

        // A frame count over the cap is refused before the frames are read.
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_INPUT);
        w.write_varint(MAX_INPUTS_PER_PACKET as u32 + 1);
        assert!(InputPacket::decode(w.as_slice()).is_err());

        let good = InputPacket::new(vec![InputFrame::new(1, 0, Vec3::ZERO, 0.0, false)])
            .unwrap()
            .encode()
            .unwrap();
        assert!(InputPacket::decode(&good[..good.len() - 1]).is_err());
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(InputPacket::decode(&trailing).is_err());

        // The fire flag is a strict boolean on the wire.
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_INPUT);
        w.write_varint(1);
        InputFrame::new(1, 0, Vec3::ZERO, 0.0, false).write(&mut w);
        let mut bytes = w.into_inner();
        *bytes.last_mut().unwrap() = 2;
        assert_eq!(
            InputPacket::decode(&bytes),
            Err(NetError::InvalidField("input fire flag"))
        );
    }

    #[test]
    fn coop_messages_dispatch_on_their_tag() {
        let packet = CoopMessage::Input(
            InputPacket::new(vec![InputFrame::new(1, 0, Vec3::new(1.0, 0.0, 0.0), 0.0, true)])
                .unwrap(),
        );
        assert_eq!(
            CoopMessage::decode(&packet.encode().unwrap()).unwrap(),
            packet
        );

        let authority = CoopMessage::Authority(AuthorityState {
            ack_seq: 3,
            tick: 9,
            position: Vec3::new(1.0, 2.0, 3.0),
            velocity: Vec3::ZERO,
            yaw: 1.0,
        });
        assert_eq!(
            CoopMessage::decode(&authority.encode().unwrap()).unwrap(),
            authority
        );

        let combat = CoopMessage::Combat(CombatState {
            ack_seq: 4,
            tick: 10,
            shots: vec![ShotResult {
                seq: 4,
                fired: true,
                hit: Some(7),
            }],
            magazine: 5,
            reserve: 60,
        });
        assert_eq!(
            CoopMessage::decode(&combat.encode().unwrap()).unwrap(),
            combat
        );

        assert!(CoopMessage::decode(&[0x99]).is_err());
        assert!(CoopMessage::decode(&[]).is_err());
    }

    #[test]
    fn a_replayed_input_sequence_is_applied_once() {
        let config = coop_config(0.0);
        let (mut host, _join) = CoopHost::pair(&config).unwrap();
        let packet = InputPacket::new(vec![
            InputFrame::new(1, 0, Vec3::new(1.0, 0.0, 0.0), 0.0, false),
            InputFrame::new(2, 0, Vec3::new(0.0, 0.0, 1.0), 0.5, true),
        ])
        .unwrap();
        assert_eq!(host.apply_input_packet(&packet), Some(2));
        let pose = host.remote_pose();
        assert_eq!(host.applied_inputs(), 2);

        // Replaying the same sequence changes nothing.
        assert_eq!(host.apply_input_packet(&packet), None);
        assert_eq!(host.remote_pose(), pose);
        assert_eq!(host.applied_inputs(), 2);
        assert_eq!(host.ignored_inputs(), 2);
    }

    #[test]
    fn a_gapped_sequence_waits_for_the_missing_frame() {
        let config = coop_config(0.0);
        let (mut host, _join) = CoopHost::pair(&config).unwrap();
        let frame = |seq| InputFrame::new(seq, 0, Vec3::new(1.0, 0.0, 0.0), 0.0, false);
        assert_eq!(
            host.apply_input_packet(&InputPacket::new(vec![frame(1)]).unwrap()),
            Some(1)
        );
        let pose = host.remote_pose();

        // Sequence 3 arrives before 2: nothing is applied out of order.
        assert_eq!(
            host.apply_input_packet(&InputPacket::new(vec![frame(3)]).unwrap()),
            None
        );
        assert_eq!(host.remote_pose(), pose);

        // The repeated window fills the gap, in order.
        assert_eq!(
            host.apply_input_packet(&InputPacket::new(vec![frame(2), frame(3)]).unwrap()),
            Some(3)
        );
        assert_eq!(host.applied_inputs(), 3);
    }

    /// A packet the application never delivers is covered by the next one:
    /// the unacknowledged window is repeated until it is acknowledged, so the
    /// host still applies every frame exactly once and agrees with the join.
    #[test]
    fn a_dropped_input_packet_does_not_desync() {
        let dt = 1.0 / 60.0;
        let mut predicted = PredictedPlayer::new(JOIN_PLAYER_ID, Vec3::ZERO, MAX_PENDING_INPUTS);
        let mut remote = RemotePlayer::new(JOIN_PLAYER_ID, Vec3::ZERO);

        for index in 0..4u32 {
            assert!(predicted
                .record(
                    CoopInput::new(
                        Vec3::new(1.0, 0.0, (index % 2) as f32),
                        0.25 * index as f32,
                        index == 3,
                    ),
                    index,
                    PLAYER_SPEED,
                    dt,
                )
                .is_some());
        }
        // This packet is dropped at the application boundary.
        let dropped = predicted.input_packet().unwrap();
        assert_eq!(dropped.frames.len(), 4);

        // More input arrives before the next send.
        assert!(predicted
            .record(CoopInput::new(Vec3::new(0.0, 0.0, -1.0), 1.0, false), 4, PLAYER_SPEED, dt)
            .is_some());
        let next = predicted.input_packet().unwrap();
        assert_eq!(
            next.frames.len(),
            5,
            "the next packet repeats the unacknowledged window"
        );
        for frame in &next.frames {
            assert!(remote.apply(frame, PLAYER_SPEED, dt));
        }
        assert_eq!(remote.pose, predicted.pose());
        assert!(remote.authority(0).is_some());
    }

    /// A fire from the join runs the host's weapon exactly once and the
    /// outcome (shot, hit, ammo) comes back to the join's prediction.
    #[test]
    fn a_join_fire_is_applied_on_the_host_and_replicated_back() {
        let config = coop_config(0.0);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let dt = coop_dt();
        let target =
            NetplayEntity::new(10, Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, 0.0)
                .with_kind(EntityKind::Ped);
        let world = [target];

        join.step(dt, Some(CoopInput::new(Vec3::ZERO, 0.0, true)))
            .unwrap();

        let mut host_events = Vec::new();
        let mut join_events = Vec::new();
        for _ in 0..240 {
            host.step(dt, &world).unwrap();
            host_events.extend_from_slice(host.events());
            join.step(dt, None).unwrap();
            join_events.extend_from_slice(join.events());
            if host.remote_weapon().shots_fired == 1
                && join.predicted_weapon().last_acked().is_some()
                && join_events
                    .iter()
                    .any(|event| matches!(event, CoopEvent::CombatReconciled { .. }))
            {
                break;
            }
        }

        assert_eq!(host.remote_weapon().shots_fired, 1, "one host-side shot");
        assert!(
            host_events.iter().any(|event| matches!(
                event,
                CoopEvent::RemoteShot {
                    fired: true,
                    hit: Some(10),
                    ..
                }
            )),
            "the host must resolve the hit: {host_events:?}"
        );
        assert!(
            join_events.iter().any(|event| matches!(
                event,
                CoopEvent::CombatReconciled {
                    corrected: false,
                    ..
                }
            )),
            "the outcome must replicate back: {join_events:?}"
        );
        assert_eq!(
            join.predicted_weapon().weapon().in_magazine,
            host.remote_weapon().in_magazine
        );
        assert_eq!(
            join.predicted_weapon().weapon().reserve,
            host.remote_weapon().reserve
        );
    }

    #[test]
    fn a_duplicated_input_packet_fires_once() {
        let config = coop_config(0.0);
        let (mut host, _join) = CoopHost::pair(&config).unwrap();
        let packet = InputPacket::new(vec![
            InputFrame::new(1, 0, Vec3::ZERO, 0.0, true),
            InputFrame::new(2, 0, Vec3::ZERO, 0.0, false),
        ])
        .unwrap();
        assert_eq!(host.apply_input_packet(&packet), Some(2));
        assert_eq!(host.remote_weapon().shots_fired, 1);
        let magazine = host.remote_weapon().in_magazine;

        // The same packet again applies nothing and fires nothing.
        assert_eq!(host.apply_input_packet(&packet), None);
        assert_eq!(host.remote_weapon().shots_fired, 1);
        assert_eq!(host.remote_weapon().in_magazine, magazine);
        assert_eq!(host.ignored_inputs(), 2);
    }

    /// A packet the application never delivers is covered by the next one:
    /// the repeated window leaves the host's weapon exactly where the join's
    /// prediction is.
    #[test]
    fn a_dropped_input_packet_does_not_desync_the_weapon() {
        let dt = 1.0 / 60.0;
        let config = coop_config(0.0);
        let (mut host, _join) = CoopHost::pair(&config).unwrap();
        let mut predicted = PredictedPlayer::new(JOIN_PLAYER_ID, Vec3::ZERO, MAX_PENDING_INPUTS);
        let mut weapon = PredictedWeapon::new(WeaponClass::Pistol);

        let inputs = [
            CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.0, true),
            CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.1, false),
            CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.2, true),
            CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.3, true),
        ];
        for (index, input) in inputs.into_iter().enumerate() {
            let frame = predicted
                .record(input, index as u32, PLAYER_SPEED, dt)
                .unwrap();
            weapon.record(&frame, dt);
        }
        // This packet is dropped at the application boundary.
        let dropped = predicted.input_packet().unwrap();
        assert_eq!(dropped.frames.len(), 4);

        // More input arrives before the next send: the window repeats it all.
        let frame = predicted
            .record(CoopInput::new(Vec3::ZERO, 0.5, false), 4, PLAYER_SPEED, dt)
            .unwrap();
        weapon.record(&frame, dt);
        let next = predicted.input_packet().unwrap();
        assert_eq!(next.frames.len(), 5);
        for frame in &next.frames {
            let single = InputPacket::new(vec![*frame]).unwrap();
            assert!(host.apply_input_packet(&single).is_some(), "{frame:?}");
        }

        assert_eq!(
            host.remote_weapon().shots_fired,
            weapon.weapon().shots_fired
        );
        assert_eq!(
            host.remote_weapon().in_magazine,
            weapon.weapon().in_magazine
        );
        assert_eq!(host.remote_weapon().reserve, weapon.weapon().reserve);
    }

    /// A join can only ask the host to pull the trigger: a combat message it
    /// forges is counted and changes nothing.
    #[test]
    fn a_forged_hit_report_from_the_join_is_ignored() {
        let config = coop_config(0.0);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let dt = coop_dt();
        let forged = CoopMessage::Combat(CombatState {
            ack_seq: u32::MAX - 1,
            tick: 1,
            shots: vec![ShotResult {
                seq: 1,
                fired: true,
                hit: Some(HOST_PLAYER_ID),
            }],
            magazine: 0,
            reserve: 0,
        });
        inject_datagram(&mut join.session, forged.encode().unwrap());

        let world = host_world();
        for _ in 0..64 {
            host.step(dt, &world).unwrap();
            if host.rejected_combat_reports() > 0 {
                break;
            }
        }
        assert_eq!(host.rejected_combat_reports(), 1);
        assert_eq!(
            host.remote_weapon().in_magazine,
            WeaponClass::Pistol.spec().magazine,
            "a forged report must not touch the ammo"
        );
        assert_eq!(host.remote_weapon().shots_fired, 0);
        assert_eq!(host.remote_pose(), PlayerPose::at(Vec3::ZERO, 0.0));
        assert!(!host
            .events()
            .iter()
            .any(|event| matches!(event, CoopEvent::RemoteShot { .. })));
    }

    #[test]
    fn combat_states_are_bounded_and_reject_garbage() {
        let state = CombatState {
            ack_seq: 3,
            tick: 9,
            shots: vec![ShotResult {
                seq: 2,
                fired: true,
                hit: Some(7),
            }],
            magazine: 5,
            reserve: 60,
        };
        let bytes = state.encode().unwrap();
        assert_eq!(CombatState::decode(&bytes).unwrap(), state);

        let mut trailing = bytes;
        trailing.push(0);
        assert!(CombatState::decode(&trailing).is_err());

        // A shot count over the cap is refused by both sides.
        let many = CombatState {
            shots: vec![
                ShotResult {
                    seq: 0,
                    fired: false,
                    hit: None,
                };
                MAX_COMBAT_SHOTS + 1
            ],
            ..state
        };
        assert!(many.encode().is_err());
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_COMBAT);
        w.write_varint(0);
        w.write_varint(0);
        w.write_varint(MAX_COMBAT_SHOTS as u32 + 1);
        assert!(CombatState::decode(w.as_slice()).is_err());

        // The fired flag is a strict boolean on the wire.
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_COMBAT);
        w.write_varint(0);
        w.write_varint(0);
        w.write_varint(1);
        w.write_varint(1);
        w.write_u8(2);
        assert_eq!(
            CombatState::decode(w.as_slice()),
            Err(NetError::InvalidField("shot fired flag"))
        );
    }

    #[test]
    fn combat_authority_cannot_ack_input_the_join_never_recorded() {
        let dt = 1.0 / 60.0;
        let mut weapon = PredictedWeapon::new(WeaponClass::Pistol);
        let frame = InputFrame::new(1, 0, Vec3::ZERO, 0.0, true);
        weapon.record(&frame, dt);
        let state = CombatState {
            ack_seq: 1,
            tick: 0,
            shots: Vec::new(),
            magazine: 0,
            reserve: 0,
        };
        // Sequence 2 was never recorded.
        let unauthored = CombatState {
            ack_seq: 2,
            ..state.clone()
        };
        assert_eq!(weapon.reconcile(&unauthored, &[], dt), None);
        assert_eq!(weapon.reconcile(&state, &[], dt), Some((0, false)));
        // A repeated acknowledgement is stale.
        assert_eq!(weapon.reconcile(&state, &[], dt), None);
    }

    /// The combat loop converges over the same seeded lossy link as movement.
    #[test]
    fn combat_converges_under_a_lossy_link() {
        let config = CoopConfig {
            link: LinkConfig {
                latency: 0.03,
                jitter: 0.01,
                loss: 0.2,
                duplicate: 0.1,
                reorder: 0.02,
            },
            seed: 0x0c0f_ffee,
            ..CoopConfig::default()
        };
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let world = host_world();
        let dt = coop_dt();
        for step in 0..180u32 {
            host.step(dt, &world).unwrap();
            join.step(
                dt,
                Some(CoopInput::new(
                    Vec3::new(1.0, 0.0, 0.25),
                    step as f32 * 0.1,
                    step % 9 == 0,
                )),
            )
            .unwrap();
        }
        for _ in 0..600 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }

        assert_eq!(
            join.predicted_weapon().weapon().in_magazine,
            host.remote_weapon().in_magazine
        );
        assert_eq!(
            join.predicted_weapon().weapon().reserve,
            host.remote_weapon().reserve
        );
        assert_eq!(join.predicted_weapon().last_acked(), host.remote.last_seq);
    }

    #[test]
    fn authority_cannot_ack_input_that_was_never_authored() {
        let mut predicted = PredictedPlayer::new(JOIN_PLAYER_ID, Vec3::ZERO, 8);
        let frame = predicted
            .record(
                CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.0, false),
                0,
                PLAYER_SPEED,
                1.0 / 60.0,
            )
            .unwrap();
        let authority = AuthorityState {
            ack_seq: frame.seq + 1,
            tick: 0,
            position: Vec3::new(99.0, 0.0, 0.0),
            velocity: Vec3::ZERO,
            yaw: 0.0,
        };
        assert_eq!(
            predicted.reconcile(&authority, PLAYER_SPEED, 1.0 / 60.0),
            None
        );
        assert_eq!(predicted.pending().len(), 1);
        assert_ne!(predicted.pose().position, Vec3::new(99.0, 0.0, 0.0));
    }

    #[test]
    fn a_non_finite_authority_pose_is_never_applied() {
        let dt = 1.0 / 60.0;
        let mut predicted = PredictedPlayer::new(JOIN_PLAYER_ID, Vec3::ZERO, 8);
        assert!(predicted
            .record(CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.0, false), 0, PLAYER_SPEED, dt)
            .is_some());
        let pose = predicted.pose();

        // A raw authority message with a NaN position is refused by the decoder.
        let mut w = Writer::new();
        w.write_u8(COOP_TAG_AUTHORITY);
        w.write_varint(1);
        w.write_varint(0);
        for value in [f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0] {
            w.write_u32(value.to_bits());
        }
        assert!(AuthorityState::decode(w.as_slice()).is_err());

        // And a caller-built state is refused by the reconciler.
        let authority = AuthorityState {
            ack_seq: 1,
            tick: 0,
            position: Vec3::new(f32::INFINITY, 0.0, 0.0),
            velocity: Vec3::ZERO,
            yaw: 0.0,
        };
        assert_eq!(predicted.reconcile(&authority, PLAYER_SPEED, dt), None);
        assert_eq!(predicted.pose(), pose);
    }

    #[test]
    fn a_huge_input_payload_is_one_dropped_datagram() {
        let config = coop_config(0.01);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let mut oversized = vec![COOP_TAG_INPUT];
        oversized.resize(MAX_INPUT_PACKET_BYTES + 8, 0);
        inject_datagram(&mut join.session, oversized);

        let mut dropped = false;
        for _ in 0..64 {
            host.step(0.01, &[]).unwrap();
            join.step(0.01, None).unwrap();
            if host.session().dropped_datagrams() > 0 {
                dropped = true;
                break;
            }
        }
        assert!(dropped, "the oversized payload must be counted and skipped");
        // The session survives the hostile payload.
        assert!(host.session().mode().is_enabled());
        assert_eq!(host.remote_pose(), PlayerPose::at(Vec3::ZERO, 0.0));
    }

    #[test]
    fn prediction_converges_to_the_host_authority_under_latency() {
        let config = coop_config(0.05);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let world = host_world();
        let dt = coop_dt();

        for step in 0..90u32 {
            let movement = Vec3::new(1.0, 0.0, if step % 2 == 0 { 0.5 } else { -0.5 });
            host.step(dt, &world).unwrap();
            join.step(
                dt,
                Some(CoopInput::new(movement, step as f32 * 0.05, step % 7 == 0)),
            )
            .unwrap();
        }
        // Stop producing input and let the last acknowledgements land.
        for _ in 0..180 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }

        assert!(join.reconciliations() > 0, "no authority ever arrived");
        let authority = host.remote_pose();
        let predicted = join.predicted_player().pose();
        assert!(
            (authority.position - predicted.position).length() < 1e-4,
            "prediction {:?} did not converge to authority {:?}",
            predicted.position,
            authority.position
        );
        assert_eq!(authority.yaw, predicted.yaw);
        // The join's own player is predicted, never applied from the wire.
        assert!(join
            .remote_world()
            .iter()
            .all(|entity| entity.id != JOIN_PLAYER_ID));
    }

    #[test]
    fn the_join_replicates_the_hosts_player_cop_and_vehicle() {
        let config = coop_config(0.02);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let world = host_world();
        let dt = coop_dt();
        for _ in 0..120 {
            host.step(dt, &world).unwrap();
            join.step(dt, Some(CoopInput::new(Vec3::ZERO, 0.0, false)))
                .unwrap();
        }

        let rendered = join.render_entities();
        for expected in &world {
            let found = rendered
                .iter()
                .find(|entity| entity.id == expected.id)
                .unwrap_or_else(|| panic!("entity {} missing from {rendered:?}", expected.id));
            assert_eq!(found.kind, expected.kind);
            assert_eq!(found.model, expected.model);
            // A static host world interpolates to exactly the replicated pose.
            assert!((found.position - expected.position).length() < 1e-4);
        }
        assert!(rendered.iter().all(|entity| entity.id != JOIN_PLAYER_ID));
    }

    #[test]
    fn remote_entities_interpolate_between_snapshots() {
        let mut interp = RemoteInterpolator::new(0, 30.0);
        assert!(interp.push(10, vec![cop(1, 0.0)]));
        assert!(interp.push(12, vec![cop(1, 4.0)]));
        // A duplicate or stale tick is refused.
        assert!(!interp.push(12, vec![cop(1, 9.0)]));
        assert!(!interp.push(8, vec![cop(1, 9.0)]));

        let middle = interp.sample(11.0);
        assert_eq!(middle.len(), 1);
        assert!((middle[0].position.x - 2.0).abs() < 1e-6, "{middle:?}");

        // Past the newest sample the newest state is held: no extrapolation.
        let held = interp.sample(99.0);
        assert!((held[0].position.x - 4.0).abs() < 1e-6);
        assert_eq!(held[0].kind, EntityKind::Ped);
        assert_eq!(held[0].model, 4);

        // A delayed sampler renders in the past instead: at now = 12 with a
        // 2-tick delay it renders tick 10, the first sample.
        let mut delayed = RemoteInterpolator::new(2, 30.0);
        assert!(delayed.push(10, vec![cop(1, 0.0)]));
        assert!(delayed.push(12, vec![cop(1, 4.0)]));
        assert_eq!(delayed.sample(12.0)[0].position.x, 0.0);
    }

    #[test]
    fn interpolated_headings_take_the_short_arc() {
        let mut a = cop(1, 0.0);
        a.yaw = 6.0;
        let mut b = cop(1, 1.0);
        b.yaw = 0.5;
        let mut interp = RemoteInterpolator::new(0, 30.0);
        interp.push(0, vec![a]);
        interp.push(2, vec![b]);

        let middle = interp.sample(1.0)[0].yaw;
        // The short arc from 6.0 to 0.5 crosses TAU, so the midpoint is near
        // 0.109, not the 3.25 a linear blend would give.
        assert!((middle - 0.1086).abs() < 0.01, "{middle}");
    }

    #[test]
    fn animation_follows_replicated_motion() {
        let idle = animation_for(EntityKind::Player, Vec3::ZERO, 1.0);
        assert_eq!(idle.locomotion, RemoteLocomotion::Idle);
        assert_eq!(idle.phase, 0.0);

        let walk = animation_for(EntityKind::Ped, Vec3::new(2.0, 0.0, 0.0), 0.3);
        assert_eq!(walk.locomotion, RemoteLocomotion::Walk);
        assert!((walk.speed - 2.0).abs() < 1e-6);
        assert!((0.0..1.0).contains(&walk.phase));

        let later = animation_for(EntityKind::Ped, Vec3::new(2.0, 0.0, 0.0), 0.7);
        assert_ne!(later.phase, walk.phase, "the phase must advance with time");

        let run = animation_for(EntityKind::Player, Vec3::new(6.0, 0.0, 0.0), 1.0);
        assert_eq!(run.locomotion, RemoteLocomotion::Run);

        let drive = animation_for(EntityKind::Vehicle, Vec3::new(6.0, 0.0, 0.0), 1.0);
        assert_eq!(drive.locomotion, RemoteLocomotion::Drive);
    }

    #[test]
    fn a_latency_spike_is_bounded_and_recovers() {
        let config = coop_config(0.05);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let world = host_world();
        let dt = coop_dt();

        // The host stops stepping: nothing is acknowledged while the join
        // keeps producing input. The unacknowledged window is capped and new
        // input is refused, never the history.
        for _ in 0..(MAX_PENDING_INPUTS as u32 * 3) {
            join.step(dt, Some(CoopInput::new(Vec3::new(1.0, 0.0, 0.0), 0.0, false)))
                .unwrap();
        }
        assert_eq!(join.predicted_player().pending().len(), MAX_PENDING_INPUTS);
        assert!(join.predicted_player().dropped_inputs() > 0);

        // Input stops; once the host catches up, the prediction converges.
        for _ in 0..400 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }
        let authority = host.remote_pose();
        let predicted = join.predicted_player().pose();
        assert!(
            (authority.position - predicted.position).length() < 1e-4,
            "spike did not recover: {:?} vs {:?}",
            predicted.position,
            authority.position
        );
    }

    /// Final state of one deterministic run, comparable bit for bit.
    #[derive(Debug, PartialEq)]
    struct SeededRun {
        authority: Vec3,
        predicted: Vec3,
        remote: Vec<(u32, Vec3)>,
    }

    fn seeded_run(config: &CoopConfig) -> SeededRun {
        let (mut host, mut join) = CoopHost::pair(config).unwrap();
        let world = host_world();
        let dt = coop_dt();
        for step in 0..120u32 {
            host.step(dt, &world).unwrap();
            join.step(
                dt,
                Some(CoopInput::new(
                    Vec3::new(1.0, 0.0, 0.25),
                    step as f32 * 0.1,
                    false,
                )),
            )
            .unwrap();
        }
        for _ in 0..120 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }
        SeededRun {
            authority: host.remote_pose().position,
            predicted: join.predicted_player().pose().position,
            remote: join
                .remote_world()
                .iter()
                .map(|entity| (entity.id, entity.position))
                .collect(),
        }
    }

    #[test]
    fn a_seeded_transport_is_deterministic() {
        let config = CoopConfig {
            link: LinkConfig {
                latency: 0.03,
                jitter: 0.01,
                loss: 0.2,
                duplicate: 0.1,
                reorder: 0.02,
            },
            seed: 0x0c0f_ffee,
            ..CoopConfig::default()
        };
        assert_eq!(seeded_run(&config), seeded_run(&config));
    }

    #[test]
    fn authority_heartbeats_do_not_put_empty_deltas_on_the_wire() {
        let config = coop_config(0.02);
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        let world = host_world();
        let dt = coop_dt();

        // One input establishes the joining player, then everything settles.
        for _ in 0..60 {
            host.step(dt, &world).unwrap();
            join.step(dt, Some(CoopInput::new(Vec3::ZERO, 0.0, false)))
                .unwrap();
        }
        for _ in 0..60 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }
        let remote_tick = join.session.remote_tick();
        let heartbeat = host.last_heartbeat;
        let tick_before = host.session.tick();

        // A static world for 120 steps: the heartbeat keeps flowing, deltas do not.
        for _ in 0..120 {
            host.step(dt, &world).unwrap();
            join.step(dt, None).unwrap();
        }
        assert_eq!(
            join.session.remote_tick(),
            remote_tick,
            "a static world must not send a delta"
        );
        assert!(host.session.tick() > tick_before);
        assert!(
            host.last_heartbeat > heartbeat,
            "the authority heartbeat must flow without world changes"
        );
    }

    #[test]
    fn the_host_reserves_the_joining_player_id() {
        let config = coop_config(0.0);
        let (mut host, _join) = CoopHost::pair(&config).unwrap();
        let world = [NetplayEntity::new(
            JOIN_PLAYER_ID,
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
        )];
        assert!(matches!(
            host.step(0.01, &world),
            Err(NetplayError::DuplicateEntity(id)) if id == JOIN_PLAYER_ID
        ));
    }

    #[test]
    fn coop_configuration_rules_are_enforced() {
        assert!(CoopConfig::default().validate().is_ok());
        for bad in [
            CoopConfig {
                tick_rate: 0.0,
                ..CoopConfig::default()
            },
            CoopConfig {
                max_entities: 0,
                ..CoopConfig::default()
            },
            CoopConfig {
                input_dt: f32::NAN,
                ..CoopConfig::default()
            },
            CoopConfig {
                player_speed: -1.0,
                ..CoopConfig::default()
            },
            CoopConfig {
                interpolation_delay_ticks: 31,
                ..CoopConfig::default()
            },
            CoopConfig {
                max_pending_inputs: 0,
                ..CoopConfig::default()
            },
            CoopConfig {
                spawn: Vec3::new(f32::NAN, 0.0, 0.0),
                ..CoopConfig::default()
            },
            CoopConfig {
                link: LinkConfig {
                    latency: f64::NAN,
                    ..LinkConfig::default()
                },
                ..CoopConfig::default()
            },
            CoopConfig {
                link: LinkConfig {
                    loss: 1.5,
                    ..LinkConfig::default()
                },
                ..CoopConfig::default()
            },
        ] {
            assert!(
                matches!(bad.validate(), Err(NetplayError::InvalidConfig(_))),
                "{bad:?}"
            );
        }
    }

    // -- Authenticated transport -------------------------------------------

    /// The shared wire of an in-process authenticated pair.
    fn secure_wire(session: &NetplaySession) -> Rc<RefCell<SecureWire>> {
        match &session.transport {
            Transport::SecureInProcess { wire, .. } => Rc::clone(wire),
            _ => panic!("not an in-process authenticated session"),
        }
    }

    /// One step of an authenticated pair.
    fn step_secure_pair(host: &mut NetplaySession, join: &mut NetplaySession, clock: &mut f64) {
        *clock += 0.05;
        host.advance(*clock).expect("host clock");
        join.advance(*clock).expect("join clock");
        host.poll(*clock).expect("host poll");
        join.poll(*clock).expect("join poll");
    }

    /// Drives an authenticated pair until both ends keyed their header auth.
    fn pump_authenticated(host: &mut NetplaySession, join: &mut NetplaySession, clock: &mut f64) {
        for _ in 0..1024 {
            step_secure_pair(host, join, clock);
            if host.is_header_authenticated() && join.is_header_authenticated() {
                return;
            }
        }
        panic!("the authenticated pair never installed its header keys");
    }

    /// The header key the join writes with (client -> server), if keyed.
    fn join_send_key(join: &NetplaySession) -> Option<[u8; ow_net::transport::HEADER_KEY_BYTES]> {
        match &join.transport {
            Transport::SecureInProcess { transport, .. } => transport.session().local_header_key(),
            _ => None,
        }
    }

    /// The channel counters of an in-process authenticated session.
    fn secure_stats(session: &NetplaySession) -> ow_net::TransportStats {
        match &session.transport {
            Transport::SecureInProcess { transport, .. } => transport.channel().stats(),
            _ => panic!("not an in-process authenticated session"),
        }
    }

    /// The authenticated pair completes a real handshake, installs the header
    /// keys on both ends and replicates state.
    #[test]
    fn the_authenticated_pair_establishes_and_replicates() {
        let (mut host, mut join) = NetplaySession::pair_authenticated(30.0, 8).unwrap();
        assert!(host.is_authenticated());
        assert!(join.is_authenticated());
        assert_eq!(
            host.header_auth_state(),
            Some(HeaderAuthState::Plain),
            "nothing is tagged before the handshake"
        );

        let mut clock = 0.0;
        let mut sent = false;
        for _ in 0..1024 {
            step_secure_pair(&mut host, &mut join, &mut clock);
            if !sent && host.is_header_authenticated() && join.is_header_authenticated() {
                assert!(host.snapshot(&[entity(1, 1.0)]).unwrap());
                sent = true;
            }
            if sent && join.remote_len() == 1 {
                break;
            }
        }
        assert!(sent, "the handshake never installed the header keys");
        assert!(host.session_id().is_some());
        assert_eq!(host.session_id(), join.session_id());
        assert_eq!(join.remote_len(), 1);

        let mut world = Vec::new();
        assert_eq!(join.apply_remote(&mut world), 1);
        assert_eq!(world[0], entity(1, 1.0));
    }

    /// Pin 1: a modified transport header is rejected before any netplay state
    /// moves, and the genuine datagram still applies afterwards.
    #[test]
    fn a_forged_transport_header_is_rejected_before_netplay_state_changes() {
        let (mut host, mut join) = NetplaySession::pair_authenticated(30.0, 8).unwrap();
        let mut clock = 0.0;
        pump_authenticated(&mut host, &mut join, &mut clock);

        // Author a delta and take the datagram the host produced for it.
        assert!(host.snapshot(&[entity(1, 1.0)]).unwrap());
        let genuine = {
            let Transport::SecureInProcess { transport, .. } = &mut host.transport else {
                panic!("authenticated in-process transport");
            };
            transport
                .poll(clock)
                .into_iter()
                .max_by_key(Vec::len)
                .expect("the delta leaves as one datagram")
        };
        let mut forged = genuine.clone();
        // Claim everything arrived: believed, this would retire the window.
        forged[16..20].copy_from_slice(&u32::MAX.to_le_bytes());

        let before = (
            join.remote_len(),
            join.remote_tick(),
            join.is_connected(),
            join.dropped_datagrams(),
            secure_stats(&join),
        );
        secure_wire(&join).borrow_mut().to_client.push_back(forged);
        let events = join
            .poll(clock)
            .expect("a forged header must not fail the frame");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(join.remote_len(), before.0, "no remote state may change");
        assert_eq!(join.remote_tick(), before.1);
        assert_eq!(join.is_connected(), before.2);
        assert_eq!(
            join.dropped_datagrams(),
            before.3 + 1,
            "the forgery is counted as one dropped datagram"
        );
        assert_eq!(
            secure_stats(&join),
            before.4,
            "a forged header is rejected before the channel changes any counter"
        );

        // Control leg: the genuine datagram is accepted and applied.
        secure_wire(&join).borrow_mut().to_client.push_back(genuine);
        let events = join.poll(clock).expect("the genuine datagram applies");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, NetplayEvent::Delta { added: 1, .. })),
            "{events:?}"
        );
        assert_eq!(join.remote_len(), 1);
    }

    /// Pin 2: a re-handshake rotates the header keys - an old-key datagram is
    /// rejected, a new-key one is accepted.
    #[test]
    fn a_rehandshake_rotates_the_header_keys() {
        let (mut host, mut join) = NetplaySession::pair_authenticated(30.0, 8).unwrap();
        let mut clock = 0.0;
        pump_authenticated(&mut host, &mut join, &mut clock);
        let old_key = join_send_key(&join).expect("old join key");

        host.rehandshake(clock).expect("host re-handshake");
        join.rehandshake(clock).expect("join re-handshake");
        assert_eq!(
            join.header_auth_state(),
            Some(HeaderAuthState::Plain),
            "a re-handshake starts from the Plain framing"
        );
        assert_eq!(
            host.header_auth_state(),
            Some(HeaderAuthState::Plain),
            "both ends drop the old keys"
        );

        pump_authenticated(&mut host, &mut join, &mut clock);
        let new_key = join_send_key(&join).expect("new join key");
        assert_ne!(new_key, old_key, "a fresh handshake derives a fresh key");

        // Let any old-session datagram still in flight be delivered and counted
        // before measuring, so the assertion below is about the stale datagram.
        for _ in 0..40 {
            step_secure_pair(&mut host, &mut join, &mut clock);
        }
        host.poll(clock).expect("host poll");
        let before = (
            host.dropped_datagrams(),
            secure_stats(&host),
            host.remote_len(),
            host.is_connected(),
        );

        // A datagram framed exactly as the old session would have sent it.
        let mut stale = ReliableChannel::new(ReliableChannelConfig::default());
        assert!(stale.set_header_auth(&old_key, &old_key));
        stale.queue(b"stale".to_vec()).expect("stale queue");
        let stale_wire = stale.poll_outgoing(clock).pop().expect("stale datagram");
        secure_wire(&host).borrow_mut().to_server.push_back(stale_wire);
        let events = host
            .poll(clock)
            .expect("an old-key datagram must not fail the frame");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(
            host.dropped_datagrams(),
            before.0 + 1,
            "the old-key datagram is one dropped datagram"
        );
        assert_eq!(
            secure_stats(&host),
            before.1,
            "it is rejected before the channel changes state"
        );
        assert_eq!(host.remote_len(), before.2);
        assert_eq!(host.is_connected(), before.3);

        // The new key is live: co-op input from the join reaches the host.
        let packet = InputPacket::new(vec![InputFrame::new(1, 0, Vec3::ZERO, 0.0, false)]).unwrap();
        assert!(join
            .send_coop(&CoopMessage::Input(packet.clone()))
            .unwrap());
        let mut received = Vec::new();
        for _ in 0..256 {
            step_secure_pair(&mut host, &mut join, &mut clock);
            received.extend(host.take_coop_messages());
            if !received.is_empty() {
                break;
            }
        }
        assert_eq!(received, vec![CoopMessage::Input(packet)]);
    }

    /// Pin 3: the co-op join still converges over the authenticated path under
    /// the seeded lossy link.
    #[test]
    fn the_join_converges_over_the_authenticated_path_under_a_lossy_link() {
        let config = CoopConfig {
            authenticated: true,
            link: LinkConfig {
                latency: 0.03,
                jitter: 0.01,
                loss: 0.2,
                duplicate: 0.1,
                reorder: 0.02,
            },
            seed: 0x0c0f_ffee,
            ..CoopConfig::default()
        };
        let (mut host, mut join) = CoopHost::pair(&config).unwrap();
        assert!(host.session().is_authenticated());
        assert!(join.session().is_authenticated());
        let world = host_world();
        let dt = coop_dt();
        for step in 0..180u32 {
            host.step(dt, &world).expect("host step");
            join.step(
                dt,
                Some(CoopInput::new(
                    Vec3::new(1.0, 0.0, 0.25),
                    step as f32 * 0.1,
                    false,
                )),
            )
            .expect("join step");
        }
        for _ in 0..600 {
            host.step(dt, &world).expect("host settle");
            join.step(dt, None).expect("join settle");
        }

        assert!(
            join.reconciliations() > 0,
            "no authority ever arrived over the authenticated path"
        );
        let authority = host.remote_pose();
        let predicted = join.predicted_player().pose();
        assert!(
            (authority.position - predicted.position).length() < 1e-4,
            "prediction {:?} did not converge to authority {:?}",
            predicted.position,
            authority.position
        );
        assert_eq!(authority.yaw, predicted.yaw);
    }

    /// The authenticated UDP path (the production socket composition) also
    /// establishes and replicates over real loopback sockets.
    #[test]
    fn the_authenticated_udp_pair_establishes_and_replicates() {
        let host_endpoint = UdpEndpoint::bind("127.0.0.1:0").expect("host socket");
        let join_endpoint = UdpEndpoint::bind("127.0.0.1:0").expect("join socket");
        let host_addr = host_endpoint.local_addr().expect("host address");
        let join_addr = join_endpoint.local_addr().expect("join address");

        let host_identity = Ed25519Identity::from_seed([0x51; 32]);
        let pin = host_identity.verifying_key();
        let host_config = NetplayConfig {
            mode: NetplayMode::Host,
            bind: host_addr.to_string(),
            peer: Some(join_addr),
            tick_rate: 30.0,
            max_entities: 8,
        };
        let join_config = NetplayConfig {
            mode: NetplayMode::Join,
            bind: join_addr.to_string(),
            peer: Some(host_addr),
            tick_rate: 30.0,
            max_entities: 8,
        };
        let mut host = NetplaySession::with_endpoint_authenticated(
            &host_config,
            host_endpoint,
            host_identity,
            None,
        )
        .expect("host session");
        let mut join = NetplaySession::with_endpoint_authenticated(
            &join_config,
            join_endpoint,
            Ed25519Identity::from_seed([0x52; 32]),
            Some(AuthenticatedTrust::Pinned(pin)),
        )
        .expect("join session");

        let started = std::time::Instant::now();
        let mut clock = 0.0;
        let mut converged = false;
        for _ in 0..4000 {
            clock += 0.01;
            host.advance(clock).expect("host clock");
            join.advance(clock).expect("join clock");
            host.poll(clock).expect("host poll");
            join.poll(clock).expect("join poll");
            host.snapshot(&[entity(1, 1.0)]).expect("host snapshot");
            if join.is_connected()
                && join.remote_len() == 1
                && host.is_header_authenticated()
                && join.is_header_authenticated()
            {
                converged = true;
                break;
            }
            if started.elapsed() > std::time::Duration::from_secs(5) {
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            converged,
            "the authenticated UDP pair never converged (host {host:?}, join {join:?})"
        );
        assert!(host.is_header_authenticated());
        assert!(join.is_header_authenticated());

        let mut world = Vec::new();
        join.apply_remote(&mut world);
        assert_eq!(world, vec![entity(1, 1.0)]);
    }
}
