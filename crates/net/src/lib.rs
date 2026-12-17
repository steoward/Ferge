//! Network state replication core.
//!
//! Mirrors the architecture RAGE uses for its networked world state
//! (`CPacket*` families): entities are identified by `u32` ids, their state is
//! quantized, and updates travel as field-level deltas against an acknowledged
//! baseline. Interest management decides which entities are relevant, and the
//! packet planner splits large deltas into bounded, ordered packets.
//!
//! This crate is transport-agnostic: it produces and consumes byte packets.
//! Socket I/O, reliability and encryption belong to the transport layer.

pub mod interest;
pub mod auth;
pub mod crypto;
pub mod messages;
pub mod replication;
pub mod rustcrypto;
pub mod secure;
pub mod serialize;
pub mod session;
pub mod session_transport;
pub mod snapshot;
pub mod state;
pub mod transport;

pub use interest::{filter_snapshot, InterestConfig};
pub use auth::{HandshakeError, TofuStore, TofuStoreError, TrustPolicy};
pub use crypto::{Aead, Identity, KeyExchange, HANDSHAKE_NONCE_LEN, NONCE_LEN};
pub use messages::NetMessage;
pub use rustcrypto::{ChaCha20Poly1305Aead, Ed25519Identity, X25519KeyExchange};
pub use secure::{SecureSession, SecureSessionTable, SecureSessionTransport};
pub use replication::{plan_packets, PacketPlan, ReplicationConfig};
pub use serialize::{NetError, Reader, Writer};
pub use session::{
    ReplayWindow, Session, SessionConfig, SessionFault, SessionOutput, SessionRole, SessionTable,
    PROTOCOL_VERSION,
};
pub use session_transport::{SessionTransport, SessionTransportError};
pub use snapshot::{
    tick_is_newer, BaselineHistory, Delta, EntityDelta, RecordOutcome, Snapshot,
    MAX_DELTA_ENTRIES,
};
pub use transport::{
    Direction, LinkConfig, LinkStats, Loopback, PacketHeader, ReliableChannel,
    ReliableChannelConfig, SimulatedLink, TransportError, TransportStats, UdpEndpoint, UdpLink,
};
pub use state::{
    dequantize_heading, dequantize_position, dequantize_velocity, quantize_heading,
    quantize_position, quantize_velocity, EntityFlags, EntityKind, EntityState, FIELD_ALL,
    FIELD_FLAGS, FIELD_HEADING, FIELD_HEALTH, FIELD_KIND, FIELD_MODEL, FIELD_POSITION,
    FIELD_VELOCITY, POSITION_SCALE, VELOCITY_SCALE,
};
