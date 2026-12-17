//! Composition of an encrypted [`Session`] over a [`ReliableChannel`].
//!
//! Neither layer knows about the other: the session produces and consumes
//! opaque frame bytes, and the channel carries opaque payloads. This module is
//! the one place that wires them together, and it owns the lifecycle that spans
//! both - in particular the transport header authentication (`security-net` #4)
//! that only makes sense while both layers agree a key exists.
//!
//! # Moving bytes
//!
//! [`SessionTransport`] owns one [`Session`] and one [`ReliableChannel`].
//! [`SessionTransport::start`] begins the handshake, [`SessionTransport::send`]
//! seals an application payload and queues it, [`SessionTransport::receive`]
//! feeds one received datagram in, and [`SessionTransport::poll`] drives
//! heartbeats and returns the datagrams to put on the wire. The caller owns the
//! link: send each returned datagram to the peer (a UDP socket, or a
//! [`crate::transport::SimulatedLink`] in tests) and pass everything received
//! back to [`SessionTransport::receive`].
//!
//! # The header-key lifecycle
//!
//! The transport header is outside the session AEAD, so it is authenticated
//! with its own keys derived from the established session key
//! ([`crate::transport::derive_header_key`]) and installed with
//! [`ReliableChannel::set_header_auth`]. This composition is what ties that
//! installation to the session's state:
//!
//! - **Nothing is tagged during the handshake.** HELLO, HELLO_CHALLENGE,
//!   WELCOME, CONFIRM and CONFIRM_ACK travel under the named Plain framing:
//!   there is no shared key when they are written, and the handshake is
//!   protected end to end by the transcript instead (see
//!   `docs/design/net-transport-auth.md` §2.4).
//! - **The server installs only after its CONFIRM_ACK was acknowledged.** The
//!   server establishes first, when it accepts CONFIRM, but the client cannot
//!   read a tagged datagram until it has processed the CONFIRM_ACK. Tagging a
//!   retransmission of that frame would deadlock the handshake, so the keys go
//!   in only once the channel reports the frame retired.
//! - **The client installs only when a tagged datagram from the server
//!   verifies.** It tries the peer's keys on exactly that datagram; if the tag
//!   does not verify the keys are removed again before anything is sent, so a
//!   forged datagram cannot leave the channel keyed.
//! - **The server nudges the client over.** Right after installing, it seals
//!   one empty data frame: the client can verify it once it tries the keys, and
//!   empty payloads are never surfaced as application data.
//! - **Re-handshakes replace the keys, and terminal states drop them.**
//!   [`SessionTransport::rehandshake`] returns the channel to Plain before the
//!   new handshake and installs the new keys at the new `Established`;
//!   [`SessionTransport::close`], a peer close, a fault, a timeout or a failed
//!   handshake all clear them.
//!
//! The guarantee is the one the design states: after establishment a datagram
//! whose header was modified is rejected before it can retire, retransmit or
//! reorder anything. Before establishment the handshake is protected end to
//! end, not per frame, and an attacker can only make it fail.
//!
//! # Legacy peers
//!
//! A version-2 session exposes no header keys ([`Session::local_header_key`] is
//! `None` for any session not established at the current protocol version), so
//! this composition never tags its channel: the legacy path keeps the Plain
//! framing it has always had.

use std::fmt;

use crate::crypto::{Aead, KeyExchange};
use crate::session::{Session, SessionOutput, SessionRole};
use crate::transport::{
    HeaderAuthState, ReliableChannel, ReliableChannelConfig, TransportError, HEADER_KEY_BYTES,
};

/// The direction-separated header keys an established session exposes, as
/// `(send, receive)`.
type HeaderKeys = ([u8; HEADER_KEY_BYTES], [u8; HEADER_KEY_BYTES]);

/// Why [`SessionTransport`] could not seal a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTransportError {
    /// The session produced no sealed frame: it is not established, or its
    /// sequence space is exhausted.
    SessionUnavailable,
    /// The reliable channel refused the sealed frame (queue pressure, or a
    /// channel that has already failed).
    Transport(TransportError),
}

impl fmt::Display for SessionTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SessionUnavailable => f.write_str(
                "the session cannot seal: it is not established or its sequence space is exhausted",
            ),
            Self::Transport(error) => write!(f, "the transport refused the frame: {error}"),
        }
    }
}

impl std::error::Error for SessionTransportError {}

impl From<TransportError> for SessionTransportError {
    fn from(error: TransportError) -> Self {
        Self::Transport(error)
    }
}

/// A [`Session`] carried by a [`ReliableChannel`].
///
/// The session's frames are the channel's payloads; the channel's delivered
/// payloads are the session's frames. Header authentication follows the
/// session that owns the channel: see the [module documentation](self) for the
/// exact lifecycle.
pub struct SessionTransport<A: Aead, K: KeyExchange> {
    session: Session<A, K>,
    channel: ReliableChannel,
    /// Server only: the CONFIRM_ACK just sealed must be acknowledged before
    /// this endpoint may start tagging, because the peer cannot read a tagged
    /// datagram until it has processed that frame.
    awaiting_confirm_ack: bool,
    /// Whether that CONFIRM_ACK has been observed in flight at least once, so
    /// `pending_count() == 0` really means it was retired rather than never
    /// sent (pacing can leave it queued for a poll).
    confirm_ack_in_flight: bool,
    /// First error raised while moving frames between the layers, drained by
    /// [`Self::take_error`].
    error: Option<TransportError>,
}

impl<A: Aead, K: KeyExchange> SessionTransport<A, K> {
    /// Wraps an existing session and channel.
    pub fn new(session: Session<A, K>, channel: ReliableChannel) -> Self {
        Self {
            session,
            channel,
            awaiting_confirm_ack: false,
            confirm_ack_in_flight: false,
            error: None,
        }
    }

    /// Wraps a session and a freshly configured channel.
    pub fn with_channel_config(session: Session<A, K>, config: ReliableChannelConfig) -> Self {
        Self::new(session, ReliableChannel::new(config))
    }

    /// The session this transport carries.
    pub fn session(&self) -> &Session<A, K> {
        &self.session
    }

    /// The channel the session's frames travel on.
    pub fn channel(&self) -> &ReliableChannel {
        &self.channel
    }

    /// Whether the channel currently writes and accepts tagged datagrams
    /// ([`HeaderAuthState::Keyed`]).
    ///
    /// False during the handshake, after a re-handshake replaced the session,
    /// and after any terminal session state.
    pub fn is_header_authenticated(&self) -> bool {
        self.channel.header_auth_state() == HeaderAuthState::Keyed
    }

    /// Last pressure, disconnect or framing condition, if any.
    ///
    /// Covers both the channel's own errors and frames the composition could
    /// not queue. Taking it clears it.
    pub fn take_error(&mut self) -> Option<TransportError> {
        self.channel.take_error().or_else(|| self.error.take())
    }

    /// Client: starts the handshake. Server: nothing.
    ///
    /// Returns the datagrams to put on the wire (the HELLO for a client).
    pub fn start(&mut self, now: f64) -> Vec<Vec<u8>> {
        for frame in self.session.start(now) {
            if let Err(error) = self.channel.queue(frame) {
                self.error = Some(error);
            }
        }
        self.poll(now)
    }

    /// Seals an application payload and queues it on the channel.
    ///
    /// The datagram leaves on the next [`Self::poll`]. Fails before
    /// establishment (or once the session's sequence space is exhausted), and
    /// when the channel refuses the frame.
    pub fn send(&mut self, payload: &[u8], now: f64) -> Result<(), SessionTransportError> {
        let frame = self
            .session
            .seal(payload, now)
            .ok_or(SessionTransportError::SessionUnavailable)?;
        self.channel
            .queue(frame)
            .map_err(SessionTransportError::Transport)
    }

    /// Feeds one received datagram in and returns the session outputs it
    /// produced.
    ///
    /// `Send` outputs are consumed (queued on the channel) and empty payloads
    /// are consumed (they are the composition's key-readiness signal), so the
    /// returned vector holds only what a caller needs: `Payload`,
    /// `Established`, `Closed`, `Fault`, `TimedOut` and `Failed`.
    ///
    /// A datagram the channel refuses is returned as an error and changes no
    /// channel state: a forged or modified header is rejected before it can
    /// retire, retransmit or reorder anything.
    pub fn receive(
        &mut self,
        datagram: &[u8],
        now: f64,
    ) -> Result<Vec<SessionOutput>, TransportError> {
        let mut result = self.channel.receive(datagram, now);
        // A tagged datagram offered to a still-Plain channel is refused as
        // `ProtocolMismatch`. The peer may have keyed already, so try it once
        // under this session's keys - and keep them only if it verifies.
        // Nothing is sent between the tentative install and the rollback, so a
        // forged datagram can never leave the channel keyed.
        if matches!(result, Err(TransportError::ProtocolMismatch))
            && !self.is_header_authenticated()
            && self.session.is_established()
        {
            if let Some((send, recv)) = self.header_keys() {
                if self.channel.set_header_auth(&send, &recv) {
                    match self.channel.receive(datagram, now) {
                        Err(TransportError::UnauthenticatedHeader)
                        | Err(TransportError::ProtocolMismatch)
                        | Err(TransportError::Malformed) => {
                            self.channel.clear_header_auth();
                        }
                        other => result = other,
                    }
                }
            }
        }
        result?;
        Ok(self.drain_delivered(now))
    }

    /// Drives heartbeats and deadlines, then returns the datagrams to put on
    /// the wire now.
    ///
    /// This is also the only place the server installs its header keys: after
    /// the poll that flushes the CONFIRM_ACK, and only once the channel reports
    /// it acknowledged. A terminal heartbeat (timeout, exhausted sequence
    /// space) is reflected in the session state and clears the header keys; the
    /// caller observes it through [`Self::session`] and [`Self::take_error`].
    pub fn poll(&mut self, now: f64) -> Vec<Vec<u8>> {
        let mut events = Vec::new();
        for output in self.session.tick(now) {
            self.apply(output, now, &mut events);
        }
        let mut out = self.channel.poll_outgoing(now);
        if self.awaiting_confirm_ack {
            if self.channel.pending_count() > 0 {
                self.confirm_ack_in_flight = true;
            } else if self.confirm_ack_in_flight {
                self.awaiting_confirm_ack = false;
            }
        }
        if self.try_install_keys(now) {
            // Whatever the install queued (the readiness frame) leaves under
            // the keys that were just installed.
            out.extend(self.channel.poll_outgoing(now));
        }
        out
    }

    /// Announces a clean close and returns the datagrams to send.
    ///
    /// The CLOSE frame gets one poll under the keys the peer still holds, then
    /// the header keys are dropped: a closed session must not keep
    /// authenticating anything. On a busy channel the CLOSE can stay queued -
    /// the peer then times out instead of being told, which is the same
    /// outcome a lost CLOSE has.
    pub fn close(&mut self, now: f64) -> Vec<Vec<u8>> {
        if let Some(frame) = self.session.close(now) {
            if let Err(error) = self.channel.queue(frame) {
                self.error = Some(error);
            }
        }
        let out = self.channel.poll_outgoing(now);
        self.channel.clear_header_auth();
        self.awaiting_confirm_ack = false;
        self.confirm_ack_in_flight = false;
        out
    }

    /// Replaces the session without starting it, returning the channel to the
    /// Plain framing first.
    ///
    /// The channel itself is kept: a re-handshake rotates the session keys
    /// over the same transport sequences. Drive the new session with
    /// [`Self::start`] (or use [`Self::rehandshake`]).
    pub fn replace_session(&mut self, session: Session<A, K>) {
        self.channel.clear_header_auth();
        self.session = session;
        self.awaiting_confirm_ack = false;
        self.confirm_ack_in_flight = false;
    }

    /// Replaces the session and starts the new handshake in one step.
    ///
    /// This is the caller-driven re-handshake the design names as key
    /// rotation: the old header keys are dropped before the first new
    /// handshake datagram, and the new ones are installed at the new
    /// `Established`. In-flight data sealed under the old session key cannot
    /// be delivered and is left to the channel's own lifetime bound; drive a
    /// re-handshake on an idle channel.
    pub fn rehandshake(&mut self, session: Session<A, K>, now: f64) -> Vec<Vec<u8>> {
        self.replace_session(session);
        self.start(now)
    }

    /// The session's two header keys, only once both exist.
    fn header_keys(&self) -> Option<HeaderKeys> {
        Some((
            self.session.local_header_key()?,
            self.session.peer_header_key()?,
        ))
    }

    /// Installs the header keys when the peer is known to be able to read
    /// them, and tells the peer it may key by sealing one empty frame.
    ///
    /// The server is the only side that installs here: the client installs in
    /// [`Self::receive`] when it verifies a tagged datagram from the server,
    /// which is the only evidence it can have that the server keyed.
    fn try_install_keys(&mut self, now: f64) -> bool {
        if self.is_header_authenticated()
            || self.channel.is_failed()
            || !self.session.is_established()
            || self.session.role() != SessionRole::Server
            || self.awaiting_confirm_ack
        {
            return false;
        }
        let Some((send, recv)) = self.header_keys() else {
            return false;
        };
        if !self.channel.set_header_auth(&send, &recv) {
            return false;
        }
        // The peer can now verify tagged datagrams: give it one to verify.
        // An empty application payload is reserved for exactly this signal and
        // is never surfaced by `receive`.
        if let Some(frame) = self.session.seal(&[], now) {
            if let Err(error) = self.channel.queue(frame) {
                self.error = Some(error);
            }
        }
        true
    }

    /// Moves every payload the channel delivered into the session and collects
    /// the outputs a caller should see.
    fn drain_delivered(&mut self, now: f64) -> Vec<SessionOutput> {
        let mut out = Vec::new();
        for frame in self.channel.take_delivered() {
            for output in self.session.receive(&frame, now) {
                self.apply(output, now, &mut out);
            }
        }
        out
    }

    /// Routes one session output: frames go to the channel, payloads and state
    /// changes go to `out`, and terminal states drop the header keys.
    fn apply(&mut self, output: SessionOutput, _now: f64, out: &mut Vec<SessionOutput>) {
        match output {
            SessionOutput::Send(frame) => {
                if let Err(error) = self.channel.queue(frame) {
                    self.error = Some(error);
                }
            }
            SessionOutput::Payload(payload) => {
                if !payload.is_empty() {
                    out.push(SessionOutput::Payload(payload));
                }
            }
            SessionOutput::Established => {
                if self.session.role() == SessionRole::Server && !self.is_header_authenticated() {
                    self.awaiting_confirm_ack = true;
                    self.confirm_ack_in_flight = false;
                }
                out.push(SessionOutput::Established);
            }
            terminal @ (SessionOutput::Closed
            | SessionOutput::Fault(_)
            | SessionOutput::TimedOut
            | SessionOutput::Failed(_)) => {
                self.channel.clear_header_auth();
                self.awaiting_confirm_ack = false;
                self.confirm_ack_in_flight = false;
                out.push(terminal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::auth::test_identity::TestIdentity;
    use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};
    use crate::secure::{SecureSession, SecureSessionTransport};
    use crate::session::SessionConfig;
    use crate::transport::{Direction, LinkConfig, SimulatedLink};

    const DT: f64 = 1.0 / 120.0;
    const MAX_STEPS: usize = 4000;

    type PairTransport = SessionTransport<ChaCha20Poly1305Aead, X25519KeyExchange>;

    fn config() -> SessionConfig {
        SessionConfig {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }

    fn link_config() -> LinkConfig {
        LinkConfig {
            latency: 0.01,
            jitter: 0.0,
            loss: 0.0,
            duplicate: 0.0,
            reorder: 0.0,
        }
    }

    /// Two composed endpoints over the deterministic in-process link.
    struct Pair {
        link: SimulatedLink,
        client: PairTransport,
        server: PairTransport,
        now: f64,
        client_events: Vec<SessionOutput>,
        server_events: Vec<SessionOutput>,
        errors: Vec<(Direction, TransportError)>,
        /// Tagged datagrams handed to a receiver that had not even finished
        /// its handshake: the peer tagged before it could have keyed.
        early_tagged: usize,
    }

    impl Pair {
        fn new(client_seed: u8, server_seed: u8) -> Self {
            Self::with_link(client_seed, server_seed, link_config())
        }

        fn with_link(client_seed: u8, server_seed: u8, link: LinkConfig) -> Self {
            let client = SecureSession::client_unauthenticated(
                config(),
                Arc::new(TestIdentity::new(client_seed)),
            );
            let server =
                SecureSession::server_secure(config(), Arc::new(TestIdentity::new(server_seed)))
                    .without_hello_cookie();
            Self {
                link: SimulatedLink::new(link, 0xC0FFEE),
                client: SecureSessionTransport::with_channel_config(
                    client,
                    ReliableChannelConfig::default(),
                ),
                server: SecureSessionTransport::with_channel_config(
                    server,
                    ReliableChannelConfig::default(),
                ),
                now: 0.0,
                client_events: Vec::new(),
                server_events: Vec::new(),
                errors: Vec::new(),
                early_tagged: 0,
            }
        }

        fn start(&mut self) {
            let datagrams = self.client.start(self.now);
            for datagram in datagrams {
                self.link.send(Direction::AtoB, datagram);
            }
        }

        /// One round: time advances, both endpoints poll, then everything due
        /// is delivered to its receiver.
        fn step(&mut self) {
            self.now += DT;
            self.link.advance(DT);
            for datagram in self.client.poll(self.now) {
                self.link.send(Direction::AtoB, datagram);
            }
            for datagram in self.server.poll(self.now) {
                self.link.send(Direction::BtoA, datagram);
            }
            let mut errors = Vec::new();
            for (direction, bytes) in self.link.deliver() {
                // A tagged datagram is only readable by a peer that has an
                // established session and can install its keys. Delivering
                // one to a peer still handshaking would mean the sender
                // tagged early.
                let early = {
                    let receiver = match direction {
                        Direction::AtoB => &self.server,
                        Direction::BtoA => &self.client,
                    };
                    is_tagged(&bytes)
                        && !receiver.session().is_established()
                        && !receiver.is_header_authenticated()
                };
                if early {
                    self.early_tagged += 1;
                }
                let result = match direction {
                    Direction::AtoB => self.server.receive(&bytes, self.now),
                    Direction::BtoA => self.client.receive(&bytes, self.now),
                };
                match result {
                    Ok(outputs) => match direction {
                        Direction::AtoB => self.server_events.extend(outputs),
                        Direction::BtoA => self.client_events.extend(outputs),
                    },
                    Err(error) => errors.push((direction, error)),
                }
            }
            self.errors.extend(errors);
        }

        fn pump_handshake(&mut self) {
            for _ in 0..MAX_STEPS {
                self.step();
                if self.client.session().is_established()
                    && self.server.session().is_established()
                    && self.client.is_header_authenticated()
                    && self.server.is_header_authenticated()
                {
                    assert_eq!(
                        self.early_tagged, 0,
                        "a tagged datagram reached a peer that had not finished its handshake"
                    );
                    return;
                }
            }
            panic!(
                "handshake did not complete: client established={} keyed={}, server established={} keyed={}, early tagged={}, errors={:?}",
                self.client.session().is_established(),
                self.client.is_header_authenticated(),
                self.server.session().is_established(),
                self.server.is_header_authenticated(),
                self.early_tagged,
                self.errors,
            );
        }

        fn handshake(&mut self) {
            self.start();
            self.pump_handshake();
        }
    }

    /// Whether a datagram carries the tagged (`FGT2`) framing. The magic is a
    /// private constant of `transport`; the value is the documented wire
    /// identifier from `docs/design/net-transport-auth.md` §4.1.
    fn is_tagged(datagram: &[u8]) -> bool {
        datagram.len() >= 4 && datagram[..4] == 0x4647_5432u32.to_le_bytes()
    }

    fn payloads(events: &[SessionOutput]) -> Vec<Vec<u8>> {
        events
            .iter()
            .filter_map(|event| match event {
                SessionOutput::Payload(payload) => Some(payload.clone()),
                _ => None,
            })
            .collect()
    }

    /// Pin 1: the whole handshake runs through the composition, and once it is
    /// keyed both directions deliver a payload exactly once - even with the link
    /// duplicating datagrams.
    #[test]
    fn handshake_completes_through_the_composition_and_both_directions_deliver_once() {
        // Duplication is on for the whole run: both layers must absorb it.
        let mut pair = Pair::with_link(
            11,
            12,
            LinkConfig {
                duplicate: 0.5,
                ..link_config()
            },
        );
        pair.handshake();
        assert_eq!(
            pair.client.session().session_id(),
            pair.server.session().session_id()
        );
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Keyed
        );
        assert_eq!(
            pair.server.channel().header_auth_state(),
            HeaderAuthState::Keyed
        );

        pair.client_events.clear();
        pair.server_events.clear();

        pair.client
            .send(b"client to server", pair.now)
            .expect("client send");
        pair.server
            .send(b"server to client", pair.now)
            .expect("server send");
        for _ in 0..MAX_STEPS {
            pair.step();
            if !payloads(&pair.server_events).is_empty()
                && !payloads(&pair.client_events).is_empty()
            {
                break;
            }
        }
        // Keep the link running: nothing may be delivered a second time.
        for _ in 0..300 {
            pair.step();
        }
        assert_eq!(
            payloads(&pair.server_events),
            vec![b"client to server".to_vec()],
            "each direction delivers exactly once"
        );
        assert_eq!(
            payloads(&pair.client_events),
            vec![b"server to client".to_vec()],
            "each direction delivers exactly once"
        );
    }

    /// The key choreography converges under loss: the server keeps its
    /// handshake frame plain until acknowledged, the client keeps re-acking
    /// plain until it verifies the server's first tagged datagram.
    #[test]
    fn handshake_and_key_install_converge_over_a_lossy_link() {
        let mut pair = Pair::with_link(
            31,
            32,
            LinkConfig {
                latency: 0.02,
                jitter: 0.005,
                loss: 0.2,
                duplicate: 0.1,
                reorder: 0.02,
            },
        );
        pair.handshake();

        pair.client_events.clear();
        pair.server_events.clear();
        pair.client
            .send(b"lossy client payload", pair.now)
            .expect("client send");
        pair.server
            .send(b"lossy server payload", pair.now)
            .expect("server send");
        for _ in 0..MAX_STEPS {
            pair.step();
            if !payloads(&pair.server_events).is_empty()
                && !payloads(&pair.client_events).is_empty()
            {
                break;
            }
        }
        assert_eq!(
            payloads(&pair.server_events),
            vec![b"lossy client payload".to_vec()]
        );
        assert_eq!(
            payloads(&pair.client_events),
            vec![b"lossy server payload".to_vec()]
        );
    }

    /// Pin 2: a modified transport header is rejected before it can retire
    /// in-flight data or change any counter.
    #[test]
    fn a_forged_transport_header_is_rejected_before_it_retires_anything() {
        let mut pair = Pair::new(11, 12);
        pair.handshake();

        // Something in flight at the receiver of the forgery, so a believed
        // ack would actually retire it. It is deliberately not delivered.
        let baseline = pair.server.channel().pending_count();
        pair.server
            .send(b"server in flight", pair.now)
            .expect("server send");
        let held = pair.server.poll(pair.now);
        assert!(!held.is_empty());
        assert_eq!(pair.server.channel().pending_count(), baseline + 1);

        pair.client
            .send(b"forge me", pair.now)
            .expect("client send");
        let datagrams = pair.client.poll(pair.now);
        let mut wire = datagrams
            .into_iter()
            .max_by_key(Vec::len)
            .expect("one payload datagram");
        let genuine = wire.clone();

        // Claim everything arrived: believed, this retires the whole window.
        wire[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        let before_stats = pair.server.channel().stats();
        assert_eq!(
            pair.server.receive(&wire, pair.now),
            Err(TransportError::UnauthenticatedHeader)
        );
        assert_eq!(
            pair.server.channel().pending_count(),
            baseline + 1,
            "a rejected header must not retire in-flight data"
        );
        assert_eq!(
            pair.server.channel().stats(),
            before_stats,
            "a rejected header changes no counters"
        );
        assert!(payloads(&pair.server_events).is_empty());

        // Control leg: the same datagram unmodified is accepted and delivered.
        let outputs = pair
            .server
            .receive(&genuine, pair.now)
            .expect("genuine datagram");
        assert!(outputs.contains(&SessionOutput::Payload(b"forge me".to_vec())));
    }

    /// Pin 3: a caller-driven re-handshake replaces the header keys. A datagram
    /// framed under the old keys no longer verifies; one under the new keys does.
    #[test]
    fn a_rehandshake_installs_the_new_keys_and_retires_the_old_ones() {
        let mut pair = Pair::new(11, 12);
        pair.handshake();
        let old_send = pair
            .client
            .session()
            .local_header_key()
            .expect("old send key");
        let old_recv = pair
            .client
            .session()
            .peer_header_key()
            .expect("old recv key");

        // A datagram framed exactly as the old session would have sent it.
        let mut stale = ReliableChannel::new(ReliableChannelConfig::default());
        assert!(stale.set_header_auth(&old_send, &old_send));
        stale.queue(b"stale".to_vec()).expect("stale queue");
        let stale_wire = stale.poll_outgoing(pair.now).pop().expect("stale datagram");

        let new_client =
            SecureSession::client_unauthenticated(config(), Arc::new(TestIdentity::new(21)));
        let new_server = SecureSession::server_secure(config(), Arc::new(TestIdentity::new(22)))
            .without_hello_cookie();
        for datagram in pair.client.rehandshake(new_client, pair.now) {
            pair.link.send(Direction::AtoB, datagram);
        }
        pair.server.replace_session(new_server);
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Plain,
            "a re-handshake starts from the Plain framing"
        );
        assert_eq!(
            pair.server.channel().header_auth_state(),
            HeaderAuthState::Plain
        );
        pair.pump_handshake();

        let new_send = pair
            .client
            .session()
            .local_header_key()
            .expect("new send key");
        let new_recv = pair
            .client
            .session()
            .peer_header_key()
            .expect("new recv key");
        assert_ne!(new_send, old_send, "a fresh handshake derives a fresh key");
        assert_ne!(new_recv, old_recv);

        let before = pair.server.channel().next_expected();
        assert_eq!(
            pair.server.receive(&stale_wire, pair.now),
            Err(TransportError::UnauthenticatedHeader),
            "an old-key datagram must no longer verify"
        );
        assert_eq!(
            pair.server.channel().next_expected(),
            before,
            "authentication happens before any sequence state moves"
        );

        pair.server_events.clear();
        pair.client
            .send(b"after rotation", pair.now)
            .expect("send after rotation");
        for _ in 0..MAX_STEPS {
            pair.step();
            if payloads(&pair.server_events).contains(&b"after rotation".to_vec()) {
                break;
            }
        }
        assert_eq!(
            payloads(&pair.server_events),
            vec![b"after rotation".to_vec()],
            "a new-key datagram verifies and is delivered"
        );
    }

    /// Pin 4: closing the session returns the channel to the named Plain
    /// framing, on both ends.
    #[test]
    fn closing_the_session_clears_header_auth() {
        let mut pair = Pair::new(11, 12);
        pair.handshake();
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Keyed
        );

        let close = pair.client.close(pair.now);
        assert!(!close.is_empty(), "the CLOSE frame must reach the wire");
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Plain,
            "a closed session must not keep authenticating datagrams"
        );

        pair.server_events.clear();
        for datagram in close {
            let outputs = pair
                .server
                .receive(&datagram, pair.now)
                .expect("CLOSE is tagged under the keys the peer still holds");
            pair.server_events.extend(outputs);
        }
        assert!(pair.server_events.contains(&SessionOutput::Closed));
        assert_eq!(
            pair.server.channel().header_auth_state(),
            HeaderAuthState::Plain,
            "the peer's close clears its keys too"
        );
    }

    /// Pin 5: a session that exposes no header keys never keys the channel.
    ///
    /// A legacy version-2 session is the named case, but `Session::version` is
    /// private to `session.rs` and only its own tests can build one. What is
    /// pinned here is the invariant the composition relies on: `header_key`
    /// returns `None` unless the session is established at the current
    /// protocol version (`session.rs:504-506`), so a v2 session - whose version
    /// is not the current one - can never install keys either.
    #[test]
    fn a_session_without_header_keys_never_keys_the_channel() {
        let mut pair = Pair::new(11, 12);
        assert!(pair.client.session().local_header_key().is_none());
        assert!(pair.client.session().peer_header_key().is_none());

        pair.start();
        for _ in 0..5 {
            pair.step();
        }
        assert!(
            !pair.client.session().is_established(),
            "the handshake is still running"
        );
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Plain,
            "handshake datagrams are never tagged"
        );
        assert_eq!(
            pair.server.channel().header_auth_state(),
            HeaderAuthState::Plain
        );

        pair.client.close(pair.now);
        assert!(pair.client.session().local_header_key().is_none());
        assert_eq!(
            pair.client.channel().header_auth_state(),
            HeaderAuthState::Plain
        );
    }
}
