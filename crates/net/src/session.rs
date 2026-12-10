//! Session management and authenticated packet protection.
//!
//! A [`Session`] runs a small handshake over a reliable channel, then wraps
//! application payloads with an [`Aead`]:
//!
//! ```text
//! client                                   server
//!   HELLO  { version, nonce, public key } ->
//!                                           <- WELCOME { session id, nonce, public key }
//!   key = AEAD(shared(secret), salt, label)
//!   SEALED { CONFIRM }                    ->
//!                                           <- SEALED { CONFIRM_ACK }
//!   SEALED { DATA | PING | PONG | CLOSE } <-> SEALED { ... }
//! ```
//!
//! Every sealed frame carries the session id and a per-direction sequence
//! number. The nonce is derived from (sender role, sequence) and the header is
//! authenticated as associated data, so tampering, cross-session injection and
//! replays are rejected by a 64-bit sliding [`ReplayWindow`].
//!
//! Production callers should build sessions through the secure constructors
//! in [`crate::secure`] (`Session::client_secure`, `Session::server_secure`,
//! `SessionTable::secure`), which plug in the vetted RustCrypto primitives from
//! [`crate::rustcrypto`]. The AEAD/key-exchange pair in the tests below is
//! intentionally insecure and remains **test-only**: it exercises the state
//! machine, heartbeats and replay protection over a lossy loopback link and
//! must never be used outside `#[cfg(test)]`.

use crate::crypto::{Aead, KeyExchange, NONCE_LEN};
use crate::serialize::{Reader, Writer};

pub const PROTOCOL_VERSION: u16 = 1;
const KEY_LABEL: &[u8] = b"ferge-net-session-v1";

const KIND_HELLO: u8 = 1;
const KIND_WELCOME: u8 = 2;
const KIND_SEALED: u8 = 3;

const TAG_CONFIRM: u8 = 1;
const TAG_CONFIRM_ACK: u8 = 2;
const TAG_DATA: u8 = 3;
const TAG_PING: u8 = 4;
const TAG_PONG: u8 = 5;
const TAG_CLOSE: u8 = 6;
const TAG_REKEY: u8 = 7;
/// Domain label for epoch key derivation.
const REKEY_LABEL: &[u8] = b"ferge-net-rekey-v1";
/// Sequence at which an established session proactively rotates its key,
/// leaving room for the REKEY frame and in-flight frames before `u32::MAX`.
pub const REKEY_HIGH_WATER: u32 = u32::MAX - 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    Client,
    Server,
}

impl SessionRole {
    fn peer(self) -> Self {
        match self {
            SessionRole::Client => SessionRole::Server,
            SessionRole::Server => SessionRole::Client,
        }
    }

    fn tag(self) -> u8 {
        match self {
            SessionRole::Client => 0xC1,
            SessionRole::Server => 0x5E,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionConfig {
    /// Seconds of silence before a heartbeat is sent.
    pub ping_interval: f64,
    /// Seconds of silence before the session is declared dead.
    pub timeout: f64,
    /// Seconds before an unfinished handshake is abandoned.
    pub handshake_timeout: f64,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOutput {
    /// Queue this message on the reliable channel.
    Send(Vec<u8>),
    /// Authenticated application payload.
    Payload(Vec<u8>),
    /// The handshake completed.
    Established,
    /// The peer closed the session.
    Closed,
    /// Heartbeat or handshake deadline expired.
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    HelloSent,
    Handshaking,
    WelcomeSent,
    Established,
    Closed,
}

/// 64-bit sliding replay window (bit `d` set means `highest - d` was seen).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplayWindow {
    highest: u64,
    bitmap: u64,
    initialized: bool,
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn highest(&self) -> Option<u64> {
        self.initialized.then_some(self.highest)
    }

    /// Whether `sequence` is fresh (not too old, not already seen).
    pub fn would_accept(&self, sequence: u64) -> bool {
        if !self.initialized {
            return true;
        }
        if sequence > self.highest {
            return true;
        }
        let distance = self.highest - sequence;
        distance < 64 && (self.bitmap & (1 << distance)) == 0
    }

    /// Records a sequence number that was accepted.
    pub fn mark(&mut self, sequence: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest = sequence;
            self.bitmap = 1;
            return;
        }
        if sequence > self.highest {
            let shift = sequence - self.highest;
            self.bitmap = if shift >= 64 { 0 } else { self.bitmap << shift };
            self.bitmap |= 1;
            self.highest = sequence;
        } else {
            let distance = self.highest - sequence;
            if distance < 64 {
                self.bitmap |= 1 << distance;
            }
        }
    }
}

/// One endpoint of an encrypted session.
pub struct Session<A: Aead, K: KeyExchange> {
    role: SessionRole,
    config: SessionConfig,
    aead: A,
    key_exchange: K,
    state: State,
    session_id: u32,
    key: Vec<u8>,
    /// Current key epoch; every sealed frame carries it.
    epoch: u16,
    /// Key and replay window of the previous epoch, for late frames.
    previous_key: Vec<u8>,
    previous_epoch: u16,
    previous_window: ReplayWindow,
    send_sequence: u32,
    receive_window: ReplayWindow,
    local_nonce: [u8; 16],
    remote_nonce: [u8; 16],
    local_public: Vec<u8>,
    peer_public: Vec<u8>,
    started_at: f64,
    /// Whether `started_at` is meaningful (a start/HELLO was processed).
    started: bool,
    last_received: f64,
    last_sent: f64,
}

impl<A: Aead, K: KeyExchange> Session<A, K> {
    pub fn client(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::new(SessionRole::Client, config, aead, key_exchange)
    }

    pub fn server(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::new(SessionRole::Server, config, aead, key_exchange)
    }

    fn new(role: SessionRole, config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self {
            role,
            config,
            aead,
            key_exchange,
            state: State::Idle,
            session_id: 0,
            key: Vec::new(),
            epoch: 0,
            previous_key: Vec::new(),
            previous_epoch: 0,
            previous_window: ReplayWindow::new(),
            send_sequence: 0,
            receive_window: ReplayWindow::new(),
            local_nonce: [0; 16],
            remote_nonce: [0; 16],
            local_public: Vec::new(),
            peer_public: Vec::new(),
            started_at: 0.0,
            started: false,
            last_received: 0.0,
            last_sent: 0.0,
        }
    }

    pub fn role(&self) -> SessionRole {
        self.role
    }

    pub fn is_established(&self) -> bool {
        self.state == State::Established
    }

    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    pub fn session_id(&self) -> Option<u32> {
        (self.session_id != 0).then_some(self.session_id)
    }

    /// Client: generates the key pair and returns the HELLO message.
    /// Server: returns nothing (it answers a HELLO).
    pub fn start(&mut self, now: f64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if self.role == SessionRole::Client && self.state == State::Idle {
            self.local_public = self.key_exchange.generate();
            self.local_nonce = nonce_from_public(&self.local_public);
            self.started_at = now;
            self.started = true;
            self.last_sent = now;
            self.state = State::HelloSent;
            out.push(self.build_hello());
        }
        out
    }

    fn build_hello(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_raw(&self.local_nonce);
        w.write_varint(self.local_public.len() as u32);
        w.write_raw(&self.local_public);
        w.into_inner()
    }

    fn build_welcome(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.write_u8(KIND_WELCOME);
        w.write_u32(self.session_id);
        w.write_raw(&self.local_nonce);
        w.write_varint(self.local_public.len() as u32);
        w.write_raw(&self.local_public);
        w.into_inner()
    }

    fn salt(&self) -> Vec<u8> {
        let mut salt = Vec::with_capacity(32);
        match self.role {
            SessionRole::Client => {
                salt.extend_from_slice(&self.local_nonce);
                salt.extend_from_slice(&self.remote_nonce);
            }
            SessionRole::Server => {
                salt.extend_from_slice(&self.remote_nonce);
                salt.extend_from_slice(&self.local_nonce);
            }
        }
        salt
    }

    /// Derives and installs the session key, or reports failure.
    ///
    /// A key is installed only when the peer key produced a non-empty shared
    /// secret and the AEAD could derive a key from it. Callers must abort the
    /// handshake on `false` and never proceed with an empty key.
    fn derive_key(&mut self) -> bool {
        let Some(shared) = self.key_exchange.shared_secret(&self.peer_public) else {
            return false;
        };
        let Some(key) = self.aead.derive_key(&shared, &self.salt(), KEY_LABEL) else {
            return false;
        };
        if key.is_empty() {
            return false;
        }
        self.key = key;
        true
    }

    /// Whether `public` is acceptable for the configured key exchange.
    fn valid_peer_public(&self, public: &[u8]) -> bool {
        if public.is_empty() {
            return false;
        }
        match self.key_exchange.public_key_len() {
            Some(expected) => public.len() == expected,
            None => true,
        }
    }

    fn seal_frame(&mut self, tag: u8, body: &[u8]) -> Option<Vec<u8>> {
        if self.key.is_empty() {
            return None;
        }
        // Never reuse a (key, nonce) pair: stop at the sequence limit instead
        // of wrapping. A rekey installs a fresh key and resets the counter.
        if self.send_sequence == u32::MAX {
            return None;
        }
        let sequence = self.send_sequence;
        self.send_sequence += 1;
        let epoch = self.epoch;
        let nonce = nonce_for(self.role, epoch, sequence);
        let aad = aad_for(self.session_id, epoch, sequence);
        let mut plaintext = Vec::with_capacity(1 + body.len());
        plaintext.push(tag);
        plaintext.extend_from_slice(body);
        let ciphertext = self.aead.seal(&self.key, &nonce, &aad, &plaintext);

        let mut w = Writer::new();
        w.write_u8(KIND_SEALED);
        w.write_u32(self.session_id);
        w.write_u16(epoch);
        w.write_u32(sequence);
        w.write_raw(&ciphertext);
        Some(w.into_inner())
    }

    /// Handles one message from the peer.
    pub fn receive(&mut self, message: &[u8], now: f64) -> Vec<SessionOutput> {
        let mut out = Vec::new();
        if self.state == State::Closed {
            return out;
        }
        let mut reader = Reader::new(message);
        let Ok(kind) = reader.read_u8() else {
            return out;
        };
        match kind {
            KIND_HELLO => {
                if self.role != SessionRole::Server || self.state != State::Idle {
                    return out;
                }
                let Ok(version) = reader.read_u16() else {
                    return out;
                };
                if version != PROTOCOL_VERSION {
                    return out;
                }
                let Ok(nonce) = reader.read_raw(16) else {
                    return out;
                };
                let Ok(length) = reader.read_varint() else {
                    return out;
                };
                let Ok(public) = reader.read_raw(length as usize) else {
                    return out;
                };
                if !self.valid_peer_public(public) || !reader.is_empty() {
                    return out;
                }
                self.remote_nonce.copy_from_slice(nonce);
                self.peer_public = public.to_vec();
                self.local_public = self.key_exchange.generate();
                self.local_nonce = nonce_from_public(&self.local_public);
                self.started_at = now;
                self.started = true;
                self.last_received = now;
                self.last_sent = now;
                // Abort before WELCOME if the peer key yields no usable secret.
                // No session id is assigned on failure, so a forged HELLO can
                // never occupy a slot in a SessionTable.
                if !self.derive_key() {
                    self.peer_public.clear();
                    self.local_public.clear();
                    self.remote_nonce = [0; 16];
                    self.local_nonce = [0; 16];
                    return out;
                }
                self.session_id = derive_session_id(&self.local_nonce, &self.remote_nonce);
                self.state = State::WelcomeSent;
                out.push(SessionOutput::Send(self.build_welcome()));
            }
            KIND_WELCOME => {
                if self.role != SessionRole::Client || self.state != State::HelloSent {
                    return out;
                }
                let Ok(session_id) = reader.read_u32() else {
                    return out;
                };
                let Ok(nonce) = reader.read_raw(16) else {
                    return out;
                };
                let Ok(length) = reader.read_varint() else {
                    return out;
                };
                let Ok(public) = reader.read_raw(length as usize) else {
                    return out;
                };
                if !self.valid_peer_public(public) || !reader.is_empty() {
                    return out;
                }
                self.remote_nonce.copy_from_slice(nonce);
                self.peer_public = public.to_vec();
                self.session_id = session_id;
                self.last_received = now;
                // Abort before CONFIRM if the WELCOME key yields no usable secret.
                if !self.derive_key() {
                    self.peer_public.clear();
                    self.session_id = 0;
                    return out;
                }
                self.state = State::Handshaking;
                if let Some(confirm) = self.seal_frame(TAG_CONFIRM, &[]) {
                    self.last_sent = now;
                    out.push(SessionOutput::Send(confirm));
                }
            }
            KIND_SEALED => {
                let Ok(session_id) = reader.read_u32() else {
                    return out;
                };
                if session_id != self.session_id || self.key.is_empty() {
                    return out;
                }
                let Ok(epoch) = reader.read_u16() else {
                    return out;
                };
                let Ok(sequence) = reader.read_u32() else {
                    return out;
                };
                let (key, window) = if epoch == self.epoch {
                    (&self.key, &mut self.receive_window)
                } else if epoch == self.previous_epoch && !self.previous_key.is_empty() {
                    (&self.previous_key, &mut self.previous_window)
                } else {
                    return out;
                };
                if !window.would_accept(sequence as u64) {
                    return out;
                }
                let Ok(ciphertext) = reader.read_raw(reader.remaining()) else {
                    return out;
                };
                let nonce = nonce_for(self.role.peer(), epoch, sequence);
                let aad = aad_for(session_id, epoch, sequence);
                let Some(plaintext) = self.aead.open(key, &nonce, &aad, ciphertext) else {
                    return out;
                };
                window.mark(sequence as u64);
                let Some((&tag, body)) = plaintext.split_first() else {
                    return out;
                };
                // Only a frame that is meaningful in the current state keeps
                // the session alive; gated frames still consume their sequence.
                let meaningful = match tag {
                    TAG_CONFIRM => {
                        self.role == SessionRole::Server && self.state == State::WelcomeSent
                    }
                    TAG_CONFIRM_ACK => {
                        self.role == SessionRole::Client && self.state == State::Handshaking
                    }
                    TAG_DATA | TAG_PING | TAG_PONG | TAG_CLOSE => {
                        self.state == State::Established
                    }
                    TAG_REKEY => self.state == State::Established && epoch == self.epoch,
                    _ => false,
                };
                if meaningful {
                    self.last_received = now;
                }
                match tag {
                    TAG_CONFIRM => {
                        if self.role == SessionRole::Server && self.state == State::WelcomeSent {
                            self.state = State::Established;
                            out.push(SessionOutput::Established);
                            if let Some(ack) = self.seal_frame(TAG_CONFIRM_ACK, &[]) {
                                self.last_sent = now;
                                out.push(SessionOutput::Send(ack));
                            }
                        }
                    }
                    TAG_CONFIRM_ACK => {
                        if self.role == SessionRole::Client && self.state == State::Handshaking {
                            self.state = State::Established;
                            out.push(SessionOutput::Established);
                        }
                    }
                    TAG_DATA if self.state == State::Established => {
                        out.push(SessionOutput::Payload(body.to_vec()));
                    }
                    TAG_PING if self.state == State::Established => {
                        // PONGs must not consume the sequences reserved for the
                        // REKEY announcement; above the mark, tick() rotates.
                        let pong = if self.send_sequence < REKEY_HIGH_WATER {
                            self.seal_frame(TAG_PONG, &[])
                        } else {
                            None
                        };
                        if let Some(pong) = pong {
                            self.last_sent = now;
                            out.push(SessionOutput::Send(pong));
                        }
                    }
                    TAG_PONG => {}
                    TAG_REKEY => {
                        // Ignore duplicates and delayed REKEYs from an older
                        // epoch; only the current epoch may rotate the key.
                        if self.state == State::Established && epoch == self.epoch {
                            self.rotate();
                        }
                    }
                    TAG_CLOSE if self.state == State::Established => {
                        self.state = State::Closed;
                        out.push(SessionOutput::Closed);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        out
    }

    /// Encrypts an application payload, or `None` before establishment or once
    /// the sequence is at [`REKEY_HIGH_WATER`].
    ///
    /// The last sequences before `u32::MAX` are reserved for the REKEY
    /// announcement: at the high-water mark this refuses so the caller's
    /// [`Self::tick`] can rotate the key first. A burst of seals therefore
    /// cannot burn the announcement window.
    pub fn seal(&mut self, payload: &[u8], now: f64) -> Option<Vec<u8>> {
        if self.state != State::Established || self.send_sequence >= REKEY_HIGH_WATER {
            return None;
        }
        let message = self.seal_frame(TAG_DATA, payload)?;
        self.last_sent = now;
        Some(message)
    }

    /// Announces a clean close and moves to the closed state from any state.
    ///
    /// A CLOSE frame is only produced from `Established` (and only when one can
    /// be sealed); every other state closes locally so a caller treating
    /// `close()` as terminal never leaves a half-open session behind.
    pub fn close(&mut self, now: f64) -> Option<Vec<u8>> {
        if self.state == State::Closed {
            return None;
        }
        let message = if self.state == State::Established {
            self.seal_frame(TAG_CLOSE, &[])
        } else {
            None
        };
        self.last_sent = now;
        self.state = State::Closed;
        message
    }

    /// Current key epoch.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// Derives the next epoch key from the current one (both sides can do it,
    /// so no key material travels on the wire).
    fn next_key(&self) -> Option<Vec<u8>> {
        self.aead
            .derive_key(&self.key, &self.epoch.to_le_bytes(), REKEY_LABEL)
    }

    /// Installs an already-derived epoch key, keeping the previous key for
    /// frames that were already in flight, and resets the current replay window.
    fn install_next_epoch(&mut self, next: Vec<u8>) {
        debug_assert!(self.epoch < u16::MAX, "the epoch must not wrap");
        self.previous_key = std::mem::take(&mut self.key);
        self.previous_epoch = self.epoch;
        self.previous_window = std::mem::take(&mut self.receive_window);
        self.key = next;
        self.epoch = self.epoch.wrapping_add(1);
        self.send_sequence = 0;
        self.receive_window = ReplayWindow::new();
    }

    /// Switches to the next key epoch if one can be derived.
    fn rotate(&mut self) -> bool {
        // Never wrap the epoch: a repeated epoch would reuse the nonce domain.
        if self.epoch == u16::MAX {
            return false;
        }
        match self.next_key() {
            Some(next) => {
                self.install_next_epoch(next);
                true
            }
            None => false,
        }
    }

    /// Announces a key rotation inside the sealed channel, then switches the
    /// sender to the new epoch. Because the channel is ordered, the peer sees
    /// the REKEY frame before any frame sealed with the new key.
    ///
    /// At the epoch limit the session closes instead of wrapping.
    pub fn rekey(&mut self, now: f64) -> Option<Vec<u8>> {
        if self.state != State::Established {
            return None;
        }
        if self.epoch == u16::MAX {
            self.state = State::Closed;
            return None;
        }
        // Derive before announcing: if no next key exists both sides must stay
        // on the current epoch.
        let next = self.next_key()?;
        let message = match self.seal_frame(TAG_REKEY, &[]) {
            Some(message) => message,
            None => {
                // Sequence space exhausted: nothing can be announced, so the
                // session is terminal rather than silently mute.
                self.state = State::Closed;
                return None;
            }
        };
        self.last_sent = now;
        self.install_next_epoch(next);
        Some(message)
    }

    /// Drives heartbeats and deadlines.
    pub fn tick(&mut self, now: f64) -> Vec<SessionOutput> {
        let mut out = Vec::new();
        match self.state {
            State::Established => {
                // Timeout takes precedence: a silent peer is reported as
                // TimedOut even when the sequence space is also exhausted.
                if now - self.last_received > self.config.timeout {
                    self.state = State::Closed;
                    out.push(SessionOutput::TimedOut);
                } else if self.send_sequence >= REKEY_HIGH_WATER {
                    // Rotate well before the u32 sequence space runs out; if no
                    // next key can be announced, close instead of stalling.
                    match self.rekey(now) {
                        Some(message) => out.push(SessionOutput::Send(message)),
                        None => {
                            self.state = State::Closed;
                            out.push(SessionOutput::Closed);
                        }
                    }
                } else if now - self.last_sent >= self.config.ping_interval {
                    if let Some(ping) = self.seal_frame(TAG_PING, &[]) {
                        self.last_sent = now;
                        out.push(SessionOutput::Send(ping));
                    }
                }
            }
            State::Idle => {
                // Defense in depth: a half-open session that was fed a HELLO
                // but never completed it is abandoned after the timeout.
                if self.started && now - self.started_at > self.config.handshake_timeout {
                    self.state = State::Closed;
                    out.push(SessionOutput::TimedOut);
                }
            }
            State::HelloSent | State::Handshaking | State::WelcomeSent => {
                if now - self.started_at > self.config.handshake_timeout {
                    self.state = State::Closed;
                    out.push(SessionOutput::TimedOut);
                }
            }
            _ => {}
        }
        out
    }
}

/// Server-side collection of sessions, keyed by session id.
///
/// HELLO messages create a session; sealed frames are routed by the session id
/// in their header. Closed or timed-out sessions are dropped on `tick`.
pub struct SessionTable<A: Aead + Clone, K: KeyExchange + Clone> {
    config: SessionConfig,
    aead: A,
    key_exchange: K,
    sessions: std::collections::BTreeMap<u32, Session<A, K>>,
    max_sessions: usize,
}

/// Default cap on concurrent sessions held by a [`SessionTable`].
pub const DEFAULT_MAX_SESSIONS: usize = 64;

impl<A: Aead + Clone, K: KeyExchange + Clone> SessionTable<A, K> {
    pub fn new(config: SessionConfig, aead: A, key_exchange: K) -> Self {
        Self::with_capacity(config, aead, key_exchange, DEFAULT_MAX_SESSIONS)
    }

    /// Builds a table that holds at most `max_sessions` sessions.
    pub fn with_capacity(
        config: SessionConfig,
        aead: A,
        key_exchange: K,
        max_sessions: usize,
    ) -> Self {
        Self {
            config,
            aead,
            key_exchange,
            sessions: std::collections::BTreeMap::new(),
            max_sessions,
        }
    }

    pub fn max_sessions(&self) -> usize {
        self.max_sessions
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn session_ids(&self) -> Vec<u32> {
        self.sessions.keys().copied().collect()
    }

    pub fn is_established(&self, session_id: u32) -> bool {
        self.sessions
            .get(&session_id)
            .map(Session::is_established)
            .unwrap_or(false)
    }

    /// Feeds one message from any client. Outputs are tagged with the session
    /// they belong to.
    pub fn handle(&mut self, message: &[u8], now: f64) -> Vec<(u32, SessionOutput)> {
        let mut out = Vec::new();
        let Some(&kind) = message.first() else {
            return out;
        };
        if kind == KIND_HELLO {
            let mut session = Session::server(
                self.config,
                self.aead.clone(),
                self.key_exchange.clone(),
            );
            let outputs = session.receive(message, now);
            // Only a session that actually completed the HELLO (and holds a
            // key) may occupy a table slot; forged HELLOs are never inserted.
            if session.state != State::WelcomeSent {
                return out;
            }
            let Some(session_id) = session.session_id() else {
                return out;
            };
            // A colliding id must never replace the session already using it.
            if self.sessions.contains_key(&session_id) {
                return out;
            }
            // Bound the table; make room only by evicting a closed session.
            if self.sessions.len() >= self.max_sessions {
                let closed = self
                    .sessions
                    .iter()
                    .find_map(|(&id, session)| session.is_closed().then_some(id));
                match closed {
                    Some(id) => {
                        self.sessions.remove(&id);
                    }
                    None => return out,
                }
            }
            for output in outputs {
                out.push((session_id, output));
            }
            self.sessions.insert(session_id, session);
            return out;
        }
        if kind != KIND_SEALED || message.len() < 5 {
            return out;
        }
        let session_id = u32::from_le_bytes([message[1], message[2], message[3], message[4]]);
        let mut closed = false;
        if let Some(session) = self.sessions.get_mut(&session_id) {
            for output in session.receive(message, now) {
                out.push((session_id, output));
            }
            closed = session.is_closed();
        }
        if closed {
            self.sessions.remove(&session_id);
        }
        out
    }

    /// Drives heartbeats and deadlines for every session.
    pub fn tick(&mut self, now: f64) -> Vec<(u32, SessionOutput)> {
        let mut out = Vec::new();
        let mut closed = Vec::new();
        for (&session_id, session) in self.sessions.iter_mut() {
            for output in session.tick(now) {
                out.push((session_id, output));
            }
            if session.is_closed() {
                closed.push(session_id);
            }
        }
        for session_id in closed {
            self.sessions.remove(&session_id);
        }
        out
    }

    /// Encrypts a payload for one session.
    pub fn seal(&mut self, session_id: u32, payload: &[u8], now: f64) -> Option<Vec<u8>> {
        self.sessions.get_mut(&session_id)?.seal(payload, now)
    }

    /// Announces a clean close for one session.
    pub fn close(&mut self, session_id: u32, now: f64) -> Option<Vec<u8>> {
        let (message, closed) = {
            let session = self.sessions.get_mut(&session_id)?;
            let message = session.close(now);
            (message, session.is_closed())
        };
        if closed {
            self.sessions.remove(&session_id);
        }
        message
    }
}

fn nonce_for(role: SessionRole, epoch: u16, sequence: u32) -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    nonce[0] = role.tag();
    nonce[1..5].copy_from_slice(&sequence.to_le_bytes());
    nonce[5..7].copy_from_slice(&epoch.to_le_bytes());
    nonce
}

fn aad_for(session_id: u32, epoch: u16, sequence: u32) -> [u8; 10] {
    let mut aad = [0u8; 10];
    aad[..4].copy_from_slice(&session_id.to_le_bytes());
    aad[4..6].copy_from_slice(&epoch.to_le_bytes());
    aad[6..].copy_from_slice(&sequence.to_le_bytes());
    aad
}

fn nonce_from_public(public: &[u8]) -> [u8; 16] {
    let mut nonce = [0u8; 16];
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in public {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    nonce[..8].copy_from_slice(&hash.to_le_bytes());
    nonce[8..].copy_from_slice(&hash.rotate_left(32).to_le_bytes());
    nonce
}

fn derive_session_id(local: &[u8; 16], remote: &[u8; 16]) -> u32 {
    let mut value = 0x4647_5247u32;
    for (index, byte) in local.iter().chain(remote.iter()).enumerate() {
        value ^= (*byte as u32) << ((index % 4) * 8);
        value = value.rotate_left(5);
    }
    if value == 0 {
        1
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{LinkConfig, Loopback, ReliableChannelConfig};

    /// A 32-byte low-order X25519 point (order 8): DH with it is non-contributory.
    const LOW_ORDER_POINT: [u8; 32] = [
        0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f, 0xc4,
        0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16, 0x5f, 0x49,
        0xb8, 0x00,
    ];

    // -- Intentionally insecure primitives, for state-machine tests only ----

    #[derive(Clone, Copy)]
    struct TestAead;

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
        for byte in key.iter().chain(nonce.iter()).chain(aad.iter()).chain(data.iter()) {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash.to_le_bytes()
    }

    impl Aead for TestAead {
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

        fn seal(
            &self,
            key: &[u8],
            nonce: &[u8; NONCE_LEN],
            aad: &[u8],
            plaintext: &[u8],
        ) -> Vec<u8> {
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

    #[derive(Clone)]
    struct TestKeyExchange {
        private: Vec<u8>,
    }

    impl TestKeyExchange {
        fn new(seed: u8) -> Self {
            Self {
                private: vec![seed; 32],
            }
        }
    }

    impl KeyExchange for TestKeyExchange {
        fn generate(&mut self) -> Vec<u8> {
            // Public == private: deliberately not a real key exchange.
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
    }

    fn config() -> SessionConfig {
        SessionConfig {
            ping_interval: 0.5,
            timeout: 5.0,
            handshake_timeout: 5.0,
        }
    }

    fn link() -> (Loopback, Session<TestAead, TestKeyExchange>, Session<TestAead, TestKeyExchange>) {
        let loopback = Loopback::new(
            ReliableChannelConfig::default(),
            LinkConfig {
                latency: 0.02,
                jitter: 0.01,
                loss: 0.1,
                duplicate: 0.05,
                reorder: 0.02,
            },
            0xBEEF,
        );
        let client = Session::client(config(), TestAead, TestKeyExchange::new(1));
        let server = Session::server(config(), TestAead, TestKeyExchange::new(2));
        (loopback, client, server)
    }

    /// One simulated step: deliver, process, queue replies, run heartbeats.
    #[allow(clippy::too_many_arguments)]
    fn pump(
        loopback: &mut Loopback,
        client: &mut Session<TestAead, TestKeyExchange>,
        server: &mut Session<TestAead, TestKeyExchange>,
        now: f64,
        client_payloads: &mut Vec<Vec<u8>>,
        server_payloads: &mut Vec<Vec<u8>>,
    ) {
        loopback.step(1.0 / 120.0);
        for message in loopback.server.take_delivered() {
            for output in server.receive(&message, now) {
                match output {
                    SessionOutput::Send(m) => loopback.server.queue(m).unwrap(),
                    SessionOutput::Payload(p) => server_payloads.push(p),
                    _ => {}
                }
            }
        }
        for message in loopback.client.take_delivered() {
            for output in client.receive(&message, now) {
                match output {
                    SessionOutput::Send(m) => loopback.client.queue(m).unwrap(),
                    SessionOutput::Payload(p) => client_payloads.push(p),
                    _ => {}
                }
            }
        }
        for output in client.tick(now) {
            if let SessionOutput::Send(m) = output {
                loopback.client.queue(m).unwrap();
            }
        }
        for output in server.tick(now) {
            if let SessionOutput::Send(m) = output {
                loopback.server.queue(m).unwrap();
            }
        }
    }

    fn establish() -> (
        Loopback,
        Session<TestAead, TestKeyExchange>,
        Session<TestAead, TestKeyExchange>,
        f64,
    ) {
        let (mut loopback, mut client, mut server) = link();
        let mut now = 0.0;
        for message in client.start(now) {
            loopback.client.queue(message).unwrap();
        }
        for _ in 0..3000 {
            now += 1.0 / 120.0;
            pump(&mut loopback, &mut client, &mut server, now, &mut Vec::new(), &mut Vec::new());
            if client.is_established() && server.is_established() {
                return (loopback, client, server, now);
            }
        }
        panic!("handshake did not complete");
    }

    #[test]
    fn replay_window_accepts_in_order_and_out_of_order_once() {
        let mut window = ReplayWindow::new();
        assert!(window.would_accept(0));
        window.mark(0);
        assert!(!window.would_accept(0));
        assert!(window.would_accept(1));
        window.mark(1);
        assert!(!window.would_accept(0));
        // Out of order within the window.
        assert!(window.would_accept(5));
        window.mark(5);
        assert!(!window.would_accept(5));
        assert!(window.would_accept(2));
        window.mark(2);
        assert!(!window.would_accept(2));
        // Too old.
        let mut window = ReplayWindow::new();
        window.mark(1000);
        assert!(!window.would_accept(1000 - 64));
        assert!(window.would_accept(1000 - 63));
        // Far ahead resets the bitmap.
        window.mark(5000);
        assert_eq!(window.highest(), Some(5000));
        assert!(!window.would_accept(1000));
    }

    #[test]
    fn handshake_completes_over_a_lossy_link() {
        let (_loopback, client, server, _now) = establish();
        assert!(client.is_established());
        assert!(server.is_established());
        assert_eq!(client.session_id(), server.session_id());
        assert!(client.session_id().is_some());
    }

    /// Regression: invalid or low-order peer keys must never derive a key or
    /// advance the handshake, in either direction.
    #[test]
    fn forged_handshake_keys_never_advance_the_handshake() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange, PUBLIC_KEY_LEN};

        fn hello_with_key(public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_HELLO);
            w.write_u16(PROTOCOL_VERSION);
            w.write_raw(&[0x11; 16]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.into_inner()
        }

        fn welcome_with_key(session_id: u32, public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_WELCOME);
            w.write_u32(session_id);
            w.write_raw(&[0x22; 16]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.into_inner()
        }

        let aead = ChaCha20Poly1305Aead::new();
        // The key an attacker would get by running HKDF over the empty IKM.
        assert_eq!(aead.derive_key(&[], b"salt", KEY_LABEL), None);

        let mut one = [0u8; PUBLIC_KEY_LEN];
        one[0] = 1;
        let keys: [&[u8]; 6] = [
            &[],
            &[0xAA; PUBLIC_KEY_LEN - 1],
            &[0xAA; PUBLIC_KEY_LEN + 1],
            &[0u8; PUBLIC_KEY_LEN],
            &LOW_ORDER_POINT,
            &one,
        ];

        for key in keys {
            // Server: a forged HELLO must not produce a WELCOME or a key.
            let mut server = Session::server(
                config(),
                ChaCha20Poly1305Aead::new(),
                X25519KeyExchange::new(),
            );
            let outputs = server.receive(&hello_with_key(key), 1.0);
            assert!(
                outputs.is_empty(),
                "forged HELLO with a {}-byte key produced {outputs:?}",
                key.len()
            );
            assert_eq!(server.state, State::Idle);
            assert!(server.key.is_empty());
            assert_eq!(
                server.session_id(),
                None,
                "a forged HELLO must not reserve a session id"
            );
            assert!(!server.is_established());

            // Client: a forged WELCOME must not produce a CONFIRM or a key.
            let mut client = Session::client(
                config(),
                ChaCha20Poly1305Aead::new(),
                X25519KeyExchange::new(),
            );
            assert_eq!(client.start(1.0).len(), 1);
            let outputs = client.receive(&welcome_with_key(7, key), 1.1);
            assert!(
                outputs.is_empty(),
                "forged WELCOME with a {}-byte key produced {outputs:?}",
                key.len()
            );
            assert_eq!(client.state, State::HelloSent);
            assert!(client.key.is_empty());
            assert_eq!(client.session_id(), None);
            assert!(!client.is_established());
            assert!(client.seal(b"data", 1.2).is_none());
        }
    }

    #[test]
    fn data_roundtrips_and_replays_are_rejected() {
        let (_loopback, mut client, mut server, now) = establish();
        let sealed = client.seal(b"hello ped", now).unwrap();
        let first = server.receive(&sealed, now);
        assert!(first.contains(&SessionOutput::Payload(b"hello ped".to_vec())));
        // The exact same frame is a replay.
        let second = server.receive(&sealed, now);
        assert!(second.is_empty(), "replay must be rejected: {second:?}");
    }

    #[test]
    fn tampered_or_cross_session_frames_are_rejected() {
        let (_loopback, mut client, mut server, now) = establish();
        let sealed = client.seal(b"payload", now).unwrap();

        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(server.receive(&tampered, now).is_empty());

        let mut wrong_session = sealed.clone();
        wrong_session[1] ^= 0xFF;
        assert!(server.receive(&wrong_session, now).is_empty());

        // The untouched frame still works (rejected frames do not consume it).
        let accepted = server.receive(&sealed, now);
        assert!(accepted.contains(&SessionOutput::Payload(b"payload".to_vec())));
    }

    #[test]
    fn heartbeat_keeps_the_session_alive_and_idle_times_out() {
        let (_loopback, mut client, mut server, now) = establish();
        // Advance past the ping interval but not the timeout.
        let tick_time = now + 0.6;
        let outputs = client.tick(tick_time);
        let ping = outputs
            .iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("heartbeat should produce a ping");
        let replies = server.receive(&ping, tick_time);
        let pong = replies
            .iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("peer should answer the ping with a pong");
        client.receive(&pong, tick_time);

        // Silence past the timeout kills the session.
        let dead = now + config().timeout + 1.0;
        assert!(server.tick(dead).contains(&SessionOutput::TimedOut));
        assert!(server.is_closed());
    }

    #[test]
    fn close_is_announced_and_stops_the_session() {
        let (_loopback, mut client, mut server, now) = establish();
        let close = client.close(now).unwrap();
        assert!(client.is_closed());
        let outputs = server.receive(&close, now);
        assert!(outputs.contains(&SessionOutput::Closed));
        assert!(server.is_closed());
        assert!(client.seal(b"after close", now).is_none());
    }

    #[test]
    fn sequence_exhaustion_stops_sealing_until_a_rekey() {
        let (_loopback, mut client, _server, now) = establish();

        client.send_sequence = u32::MAX;
        assert!(client.seal(b"at the limit", now).is_none());
        assert_eq!(client.send_sequence, u32::MAX, "counter must not wrap");

        // A rekey rotates the key and resets the sequence, restoring sending.
        assert!(client.rotate());
        assert_eq!(client.send_sequence, 0);
        assert!(client.seal(b"after rekey", now).is_some());

        // With one sequence left a REKEY announcement still fits.
        client.send_sequence = u32::MAX - 1;
        assert!(client.rekey(now).is_some());
        assert_eq!(client.send_sequence, 0);
        assert!(client.seal(b"after announced rekey", now).is_some());
    }

    fn first_send(outputs: Vec<(u32, SessionOutput)>) -> Option<(u32, Vec<u8>)> {
        outputs.into_iter().find_map(|(id, output)| match output {
            SessionOutput::Send(message) => Some((id, message)),
            _ => None,
        })
    }

    #[test]
    fn session_table_routes_multiple_clients() {
        let mut table = SessionTable::new(config(), TestAead, TestKeyExchange::new(7));
        let mut clients: Vec<Session<TestAead, TestKeyExchange>> = (0..2)
            .map(|i| Session::client(config(), TestAead, TestKeyExchange::new(10 + i)))
            .collect();
        let now = 0.0;
        let mut ids = Vec::new();
        for client in clients.iter_mut() {
            let hello = client.start(now).pop().unwrap();
            let (_, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
            let confirm = client
                .receive(&welcome, now)
                .into_iter()
                .find_map(|output| match output {
                    SessionOutput::Send(m) => Some(m),
                    _ => None,
                })
                .expect("confirm");
            let outputs = table.handle(&confirm, now);
            let (id, ack) = first_send(outputs.clone()).expect("ack");
            assert!(outputs
                .iter()
                .any(|(_, output)| *output == SessionOutput::Established));
            client.receive(&ack, now);
            assert!(client.is_established());
            ids.push(id);
        }
        assert_eq!(table.len(), 2);
        assert_ne!(ids[0], ids[1]);

        // Sealed data is routed by the session id in the header.
        let sealed = clients[1].seal(b"from second client", now).unwrap();
        let outputs = table.handle(&sealed, now);
        assert!(outputs.iter().any(|(id, output)| *id == ids[1]
            && *output == SessionOutput::Payload(b"from second client".to_vec())));

        // Closing one session removes it from the table.
        let close = table.close(ids[0], now).unwrap();
        assert_eq!(table.len(), 1);
        assert!(clients[0].receive(&close, now).contains(&SessionOutput::Closed));

        // The idle session times out and is evicted.
        let outputs = table.tick(now + 100.0);
        assert!(outputs
            .iter()
            .any(|(_, output)| *output == SessionOutput::TimedOut));
        assert!(table.is_empty());
    }

    #[test]
    fn session_table_never_exceeds_its_capacity() {
        let mut table =
            SessionTable::with_capacity(config(), TestAead, TestKeyExchange::new(7), 4);
        assert_eq!(table.max_sessions(), 4);
        let now = 0.0;
        for seed in 0..32u8 {
            let mut client = Session::client(config(), TestAead, TestKeyExchange::new(seed));
            let hello = client.start(now).pop().unwrap();
            table.handle(&hello, now);
            assert!(table.len() <= 4, "table grew past its cap");
        }
        assert_eq!(table.len(), 4);
    }

    #[test]
    fn duplicate_session_id_does_not_replace_the_established_session() {
        let mut table = SessionTable::new(config(), TestAead, TestKeyExchange::new(7));
        let now = 0.0;
        let mut first = Session::client(config(), TestAead, TestKeyExchange::new(10));
        let hello = first.start(now).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, now)).expect("welcome");
        let confirm = first
            .receive(&welcome, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        table.handle(&confirm, now);
        assert!(table.is_established(id));

        // Same key material derives the same session id.
        let mut second = Session::client(config(), TestAead, TestKeyExchange::new(10));
        let hello = second.start(now).pop().unwrap();
        assert!(
            table.handle(&hello, now).is_empty(),
            "colliding HELLO must be dropped"
        );
        assert_eq!(table.len(), 1);
        assert!(
            table.is_established(id),
            "established session must survive"
        );
    }

    #[test]
    fn session_handshake_over_real_udp_sockets() {
        use crate::transport::{ReliableChannelConfig, UdpEndpoint, UdpLink};

        let client_socket = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let server_socket = UdpEndpoint::bind("127.0.0.1:0").unwrap();
        let client_address = client_socket.local_addr().unwrap();
        let server_address = server_socket.local_addr().unwrap();
        let mut client_link = UdpLink::from_endpoint(
            client_socket,
            server_address,
            ReliableChannelConfig::default(),
        );
        let mut server_link = UdpLink::from_endpoint(
            server_socket,
            client_address,
            ReliableChannelConfig::default(),
        );

        let mut client = Session::client(config(), TestAead, TestKeyExchange::new(1));
        let mut server = Session::server(config(), TestAead, TestKeyExchange::new(2));
        let mut now = 0.0;
        for message in client.start(now) {
            client_link.queue(message).unwrap();
        }

        let mut server_payloads = Vec::new();
        let (mut client_up, mut server_up) = (false, false);
        for _ in 0..4000 {
            now += 1.0 / 120.0;
            client_link.poll(now).unwrap();
            server_link.poll(now).unwrap();
            server_link.receive(now).unwrap();
            client_link.receive(now).unwrap();
            for message in server_link.take_delivered() {
                for output in server.receive(&message, now) {
                    match output {
                        SessionOutput::Send(m) => server_link.queue(m).unwrap(),
                        SessionOutput::Established => server_up = true,
                        SessionOutput::Payload(p) => server_payloads.push(p),
                        _ => {}
                    }
                }
            }
            for message in client_link.take_delivered() {
                for output in client.receive(&message, now) {
                    match output {
                        SessionOutput::Send(m) => client_link.queue(m).unwrap(),
                        SessionOutput::Established => client_up = true,
                        _ => {}
                    }
                }
            }
            if client_up && server_up {
                break;
            }
        }
        assert!(
            client_up && server_up,
            "session handshake did not complete over UDP"
        );

        let sealed = client.seal(b"over real udp", now).unwrap();
        client_link.queue(sealed).unwrap();
        for _ in 0..2000 {
            now += 1.0 / 120.0;
            client_link.poll(now).unwrap();
            server_link.poll(now).unwrap();
            server_link.receive(now).unwrap();
            client_link.receive(now).unwrap();
            for message in server_link.take_delivered() {
                for output in server.receive(&message, now) {
                    if let SessionOutput::Payload(p) = output {
                        server_payloads.push(p);
                    }
                }
            }
            if !server_payloads.is_empty() {
                break;
            }
        }
        assert_eq!(server_payloads, vec![b"over real udp".to_vec()]);
    }

    #[test]
    fn rekey_rotates_both_sides_and_resets_the_replay_window() {
        let (mut loopback, mut client, mut server, mut now) = establish();
        assert_eq!(client.epoch(), 0);
        assert_eq!(server.epoch(), 0);
        // Sealed under epoch 0 before the rotation.
        let old_frame = client.seal(b"old", now).unwrap();

        let rekey = client.rekey(now).unwrap();
        loopback.client.queue(rekey).unwrap();
        for _ in 0..800 {
            now += 1.0 / 120.0;
            pump(
                &mut loopback,
                &mut client,
                &mut server,
                now,
                &mut Vec::new(),
                &mut Vec::new(),
            );
            if server.epoch() == 1 {
                break;
            }
        }
        assert_eq!(server.epoch(), 1);
        assert_eq!(client.epoch(), 1);

        // The previous epoch is still accepted once, through its own window.
        let first = server.receive(&old_frame, now);
        assert!(first.contains(&SessionOutput::Payload(b"old".to_vec())));
        assert!(server.receive(&old_frame, now).is_empty(), "replay");

        // New-epoch data flows and is replay-protected too.
        let new_frame = client.seal(b"new", now).unwrap();
        assert!(server
            .receive(&new_frame, now)
            .contains(&SessionOutput::Payload(b"new".to_vec())));
        assert!(server.receive(&new_frame, now).is_empty(), "replay");
    }

    #[test]
    fn repeated_rekeys_survive_loss() {
        let (mut loopback, mut client, mut server, mut now) = establish();
        for round in 1..=3u16 {
            let rekey = client.rekey(now).unwrap();
            loopback.client.queue(rekey).unwrap();
            for _ in 0..1200 {
                now += 1.0 / 120.0;
                pump(
                    &mut loopback,
                    &mut client,
                    &mut server,
                    now,
                    &mut Vec::new(),
                    &mut Vec::new(),
                );
                if server.epoch() == round {
                    break;
                }
            }
            assert_eq!(server.epoch(), round, "server epoch after round {round}");
            assert_eq!(client.epoch(), round, "client epoch after round {round}");
        }

        let frame = client.seal(b"after rotations", now).unwrap();
        assert!(server
            .receive(&frame, now)
            .contains(&SessionOutput::Payload(b"after rotations".to_vec())));
    }

    #[test]
    fn rekey_from_old_epoch_rotates_exactly_once() {
        let (_loopback, mut client, mut server, now) = establish();
        assert_eq!(server.epoch(), 0);

        // Two distinct REKEY frames sealed under epoch 0 before rotating.
        let first = client.seal_frame(TAG_REKEY, &[]).unwrap();
        let second = client.seal_frame(TAG_REKEY, &[]).unwrap();

        server.receive(&first, now);
        assert_eq!(server.epoch(), 1);

        // The duplicate and the delayed second REKEY are still openable
        // through the previous epoch's key/window, but must not rotate again.
        server.receive(&first, now);
        server.receive(&second, now);
        assert_eq!(server.epoch(), 1);
    }

    /// Runs the handshake up to (but not including) the final CONFIRM: both
    /// sides hold the session key but are not established yet. The pending
    /// CONFIRM frame is returned so a test can finish the handshake.
    fn partial_handshake() -> (
        Session<TestAead, TestKeyExchange>,
        Session<TestAead, TestKeyExchange>,
        Vec<u8>,
    ) {
        let mut client = Session::client(config(), TestAead, TestKeyExchange::new(1));
        let mut server = Session::server(config(), TestAead, TestKeyExchange::new(2));
        let hello = client.start(0.0).pop().unwrap();
        let welcome = server
            .receive(&hello, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("welcome");
        let confirm = client
            .receive(&welcome, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        assert_eq!(client.state, State::Handshaking);
        assert_eq!(server.state, State::WelcomeSent);
        assert!(!client.key.is_empty() && !server.key.is_empty());
        (client, server, confirm)
    }

    #[test]
    fn data_ping_and_close_are_ignored_before_establishment() {
        let (mut client, mut server, confirm) = partial_handshake();
        let now = 1.0;
        let cases: [(u8, &[u8]); 3] =
            [(TAG_DATA, b"early"), (TAG_PING, &[]), (TAG_CLOSE, &[])];

        let mut early_data = Vec::new();
        for (tag, body) in cases {
            let frame = client.seal_frame(tag, body).unwrap();
            if tag == TAG_DATA {
                early_data = frame.clone();
            }
            let outputs = server.receive(&frame, now);
            assert!(
                outputs.is_empty(),
                "server reacted to pre-establishment tag {tag}: {outputs:?}"
            );
        }
        assert!(!server.is_established());
        assert!(!server.is_closed());

        for (tag, body) in cases {
            let frame = server.seal_frame(tag, body).unwrap();
            let outputs = client.receive(&frame, now);
            assert!(
                outputs.is_empty(),
                "client reacted to pre-establishment tag {tag}: {outputs:?}"
            );
        }
        assert!(!client.is_established());
        assert!(!client.is_closed());

        // The gated frames consumed their sequences but not establishment:
        // the held CONFIRM still completes the handshake afterwards.
        let ack = server
            .receive(&confirm, now)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm ack");
        assert!(server.is_established());
        client.receive(&ack, now);
        assert!(client.is_established());

        // Established traffic flows...
        let frame = client.seal(b"after", now).unwrap();
        assert!(server
            .receive(&frame, now)
            .contains(&SessionOutput::Payload(b"after".to_vec())));
        // ...and the early DATA stays rejected: its sequence was consumed.
        assert!(server.receive(&early_data, now).is_empty());
    }

    #[test]
    fn hello_and_welcome_with_trailing_bytes_are_rejected() {
        let mut client = Session::client(config(), TestAead, TestKeyExchange::new(1));
        let mut server = Session::server(config(), TestAead, TestKeyExchange::new(2));
        let hello = client.start(0.0).pop().unwrap();

        let mut padded = hello.clone();
        padded.push(0xAA);
        assert!(server.receive(&padded, 0.0).is_empty());
        assert_eq!(server.state, State::Idle, "padded HELLO must not be accepted");
        assert_eq!(server.session_id(), None);

        let welcome = server
            .receive(&hello, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("welcome");
        assert_eq!(server.state, State::WelcomeSent);

        let mut padded = welcome;
        padded.push(0xAA);
        assert!(client.receive(&padded, 0.0).is_empty());
        assert_eq!(
            client.state,
            State::HelloSent,
            "padded WELCOME must not be accepted"
        );
        assert!(client.key.is_empty());
    }

    #[test]
    fn tick_rekeys_at_the_high_water_mark() {
        let (_loopback, mut client, mut server, now) = establish();
        client.send_sequence = REKEY_HIGH_WATER;
        let outputs = client.tick(now);
        let rekey = outputs
            .iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message.clone()),
                _ => None,
            })
            .expect("high-water tick must announce a rekey");
        assert_eq!(client.epoch(), 1);
        assert_eq!(client.send_sequence, 0, "a rekey resets the sequence");

        server.receive(&rekey, now);
        assert_eq!(server.epoch(), 1, "the peer adopts the announced epoch");
    }

    #[test]
    fn sequence_exhaustion_closes_instead_of_stalling() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        let outputs = client.tick(now);
        assert!(outputs.contains(&SessionOutput::Closed));
        assert!(client.is_closed());
        assert!(client.seal(b"never sent", now).is_none());
    }

    #[test]
    fn seal_reserves_the_high_water_window_for_rekey() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = REKEY_HIGH_WATER - 1;
        assert!(client.seal(b"last data", now).is_some());
        assert_eq!(client.send_sequence, REKEY_HIGH_WATER);

        // A seal burst cannot consume the announcement window.
        assert!(client.seal(b"past the mark", now).is_none());
        assert_eq!(
            client.send_sequence, REKEY_HIGH_WATER,
            "a refused seal must not consume a sequence"
        );

        // The reserved window still allows the REKEY announcement.
        assert!(client.rekey(now).is_some());
        assert_eq!(client.epoch(), 1);
        assert!(client.seal(b"new epoch", now).is_some());
    }

    #[test]
    fn close_at_sequence_exhaustion_still_closes() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        assert!(
            client.close(now).is_none(),
            "no CLOSE frame can be sealed at the limit"
        );
        assert!(client.is_closed(), "the local session must still close");
    }

    #[test]
    fn rekey_at_the_epoch_limit_closes_instead_of_wrapping() {
        let (_loopback, mut client, _server, now) = establish();
        client.epoch = u16::MAX;
        assert!(client.rekey(now).is_none());
        assert!(client.is_closed());
    }

    #[test]
    fn session_table_close_at_exhaustion_evicts_the_session() {
        let (_loopback, _client, server, now) = establish();
        let id = server.session_id().unwrap();
        let mut table = SessionTable::new(config(), TestAead, TestKeyExchange::new(7));
        table.sessions.insert(id, server);
        table.sessions.get_mut(&id).unwrap().send_sequence = u32::MAX;
        assert!(table.close(id, now).is_none());
        assert!(table.is_empty(), "a locally closed session must be dropped");
    }

    #[test]
    fn timeout_takes_precedence_over_sequence_exhaustion() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        let outputs = client.tick(now + config().timeout + 1.0);
        assert!(outputs.contains(&SessionOutput::TimedOut));
        assert!(client.is_closed());
    }

    #[test]
    fn forged_hello_flood_does_not_lock_out_legitimate_clients() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};

        fn hello(nonce: u8, public: &[u8]) -> Vec<u8> {
            let mut w = Writer::new();
            w.write_u8(KIND_HELLO);
            w.write_u16(PROTOCOL_VERSION);
            w.write_raw(&[nonce; 16]);
            w.write_varint(public.len() as u32);
            w.write_raw(public);
            w.into_inner()
        }

        let mut table = SessionTable::with_capacity(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
            4,
        );
        for i in 0..1000u32 {
            let outputs = table.handle(&hello((i % 251) as u8, &LOW_ORDER_POINT), 0.0);
            assert!(outputs.is_empty(), "forged HELLO {i} produced a response");
        }
        assert!(table.is_empty(), "forged HELLOs must not occupy table slots");
        assert!(table.tick(1000.0).is_empty());

        // A legitimate client still connects after the flood.
        let mut client = Session::client(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
        );
        let hello = client.start(0.0).pop().unwrap();
        let (id, welcome) = first_send(table.handle(&hello, 0.0))
            .expect("a legitimate client must still connect");
        let confirm = client
            .receive(&welcome, 0.0)
            .into_iter()
            .find_map(|output| match output {
                SessionOutput::Send(message) => Some(message),
                _ => None,
            })
            .expect("confirm");
        let (_, ack) = first_send(table.handle(&confirm, 0.0)).expect("ack");
        client.receive(&ack, 0.0);
        assert!(client.is_established());
        assert!(table.is_established(id));
    }

    #[test]
    fn idle_half_open_sessions_time_out() {
        use crate::rustcrypto::{ChaCha20Poly1305Aead, X25519KeyExchange};

        let mut server = Session::server(
            config(),
            ChaCha20Poly1305Aead::new(),
            X25519KeyExchange::new(),
        );
        let mut w = Writer::new();
        w.write_u8(KIND_HELLO);
        w.write_u16(PROTOCOL_VERSION);
        w.write_raw(&[7; 16]);
        w.write_varint(LOW_ORDER_POINT.len() as u32);
        w.write_raw(&LOW_ORDER_POINT);
        assert!(server.receive(&w.into_inner(), 0.0).is_empty());
        assert_eq!(server.state, State::Idle);

        assert!(server.tick(1.0).is_empty(), "not timed out yet");
        assert!(server
            .tick(config().handshake_timeout + 1.0)
            .contains(&SessionOutput::TimedOut));
        assert!(server.is_closed());
    }

    #[test]
    fn close_from_a_pre_established_state_closes_locally() {
        let mut idle = Session::client(config(), TestAead, TestKeyExchange::new(1));
        assert!(idle.close(0.0).is_none());
        assert!(idle.is_closed());
        assert!(idle.close(0.0).is_none(), "closing twice is a no-op");

        let (_client, mut server, _confirm) = partial_handshake();
        assert_eq!(server.state, State::WelcomeSent);
        assert!(server.close(1.0).is_none());
        assert!(server.is_closed());
    }

    #[test]
    fn session_table_close_evicts_a_half_open_session() {
        let mut table = SessionTable::new(config(), TestAead, TestKeyExchange::new(7));
        let mut client = Session::client(config(), TestAead, TestKeyExchange::new(10));
        let hello = client.start(0.0).pop().unwrap();
        let (id, _welcome) = first_send(table.handle(&hello, 0.0)).expect("welcome");
        assert_eq!(table.len(), 1);
        assert!(table.close(id, 0.0).is_none());
        assert!(table.is_empty());
    }

    #[test]
    fn pongs_cannot_consume_the_reserved_rekey_window() {
        let (_loopback, mut client, mut server, now) = establish();
        client.send_sequence = REKEY_HIGH_WATER;
        let ping = server.seal_frame(TAG_PING, &[]).unwrap();
        let outputs = client.receive(&ping, now);
        assert!(
            outputs.is_empty(),
            "the PONG must be dropped in the reserved window: {outputs:?}"
        );
        assert_eq!(client.send_sequence, REKEY_HIGH_WATER);

        // tick() can still announce the rekey.
        let outputs = client.tick(now);
        assert!(outputs
            .iter()
            .any(|output| matches!(output, SessionOutput::Send(_))));
        assert_eq!(client.epoch(), 1);
    }

    #[test]
    fn rekey_at_sequence_exhaustion_latches_closed() {
        let (_loopback, mut client, _server, now) = establish();
        client.send_sequence = u32::MAX;
        assert!(client.rekey(now).is_none());
        assert!(client.is_closed());
    }
}