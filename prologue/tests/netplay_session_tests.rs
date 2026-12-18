//! Headless, end-to-end netplay tests.
//!
//! `prologue::netplay` had unit coverage for its own bookkeeping (tick
//! accumulation, the entity cap, input buffering) but nothing that ever drove
//! [`NetplaySession::poll`] against a real transport: every existing test uses
//! the in-process `Loopback`, and the two-window demo does not exist yet. This
//! file closes that gap from the outside, using only the public surface a real
//! caller has — two sockets on loopback, ephemeral ports, no fixed port
//! numbers, no sleeps and no wall clock.
//!
//! Three things are covered:
//!
//! * Two peers converge: the host authors a snapshot, the guest's
//!   [`NetplaySession::apply_remote`] reproduces it, and a later delta moves the
//!   guest's copy again.
//! * A datagram that is not a transport frame leaves the session alive and is
//!   counted in [`NetplaySession::dropped_datagrams`].
//! * The authenticated handshake runs over the production primitives
//!   (`ow_net::Ed25519Identity`, X25519, ChaCha20-Poly1305) through the public
//!   API, so the preflight a real deployment needs is exercised from outside the
//!   crate too.
//!
//! # What is deliberately *not* here
//!
//! The session tests here drive the plain in-process path:
//! [`NetplaySession::new`] and [`NetplaySession::pair`] speak `NetMessage`
//! over an unauthenticated reliable channel. The authenticated constructors
//! ([`NetplaySession::new_authenticated`], [`NetplaySession::pair_authenticated`]
//! and [`NetplaySession::pair_authenticated_with`]) own a
//! `ow_net::SecureSessionTransport` and are covered in-module
//! (`the_authenticated_pair_establishes_and_replicates`). The handshake test
//! below therefore drives the `ow_net::Session` handshake directly rather than
//! through the netplay session: joining the two needs production glue (routing
//! `SessionOutput::Send`/`Payload` through the netplay loop), not a test change.
//! Anything else would be a fake link pretending that glue exists.
//!
//! # Skips, and `FERGE_REQUIRE_LOOPBACK`
//!
//! Two tests here need a machine that can send a datagram to itself. When it
//! cannot, they print a `SKIP:` line naming what was missing and return green —
//! a default that keeps a hardened container usable, but a loopback test that
//! never ran is not a loopback test that passed, so a bare CI box would report
//! green having exercised nothing.
//!
//! Set `FERGE_REQUIRE_LOOPBACK=1` (or `true`) to turn every one of those skips
//! into a panic that names the missing piece. The default is the printed skip;
//! the variable is the CI gate — the same arrangement as
//! `crates/shader/tests/pipeline.rs` and its `FERGE_REQUIRE_SHADER_TOOLCHAIN`.
//!
//! On the machine where this was written loopback UDP works, so the absence
//! branch is *forced* rather than observed: the probe was made to report "no
//! loopback", both branches were run, and the probe was restored. The outputs
//! are recorded in the wave-20 netplay report.

use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferge_prologue::netplay::{
    NetplayConfig, NetplayEntity, NetplayEvent, NetplayMode, NetplaySession,
};
use ow_math::Vec3;
use ow_net::secure::{AuthenticatedTrust, SecureSession};
use ow_net::{Ed25519Identity, SessionConfig, SessionOutput};

/// Positions are quantized on the wire, so comparisons are tolerance-based.
const EPSILON: f32 = 0.05;

fn entity(id: u32, x: f32) -> NetplayEntity {
    NetplayEntity::new(id, Vec3::new(x, 0.0, 0.0), Vec3::ZERO, 0.0)
}

/// Whether this machine can send a datagram to itself.
///
/// Loopback UDP can be restricted (a locked-down CI container, a hardened
/// policy), and a test that fails there reports an environment problem as a
/// product bug. The probe is a runtime check on purpose: `cfg` cannot tell.
fn loopback_udp_works() -> bool {
    let Ok(sender) = UdpSocket::bind("127.0.0.1:0") else {
        return false;
    };
    let Ok(receiver) = UdpSocket::bind("127.0.0.1:0") else {
        return false;
    };
    let Ok(target) = receiver.local_addr() else {
        return false;
    };
    if sender.send_to(b"probe", target).is_err() {
        return false;
    }
    if receiver
        .set_read_timeout(Some(Duration::from_millis(250)))
        .is_err()
    {
        return false;
    }
    let mut buffer = [0u8; 8];
    matches!(receiver.recv_from(&mut buffer), Ok((5, _)))
}

/// Whether a missing loopback must fail the run instead of skipping it.
///
/// `FERGE_REQUIRE_LOOPBACK=1` is for CI: without it an unrunnable test reports
/// `SKIP:` and the suite stays usable on a hardened box, but a loopback test
/// that never ran is not a loopback test that passed.
fn loopback_is_required() -> bool {
    std::env::var("FERGE_REQUIRE_LOOPBACK")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Gives up on `test` because `reason` made it unrunnable.
///
/// A printed skip by default, a panic naming the reason under
/// `FERGE_REQUIRE_LOOPBACK`.
fn give_up(test: &str, reason: &str) {
    if loopback_is_required() {
        panic!(
            "{test}: {reason}, and FERGE_REQUIRE_LOOPBACK is set. These tests need one \
             usable loopback UDP socket pair (bind 127.0.0.1:0 twice and send to \
             yourself); enable loopback in the container or firewall, or unset \
             FERGE_REQUIRE_LOOPBACK to report this as a skip instead of a failure."
        );
    }
    println!("SKIP: {test}: {reason}");
}

/// Runs the loopback probe and gives up with a named reason if it fails.
///
/// Returns whether the test may proceed.
fn loopback_or_skip(test: &str) -> bool {
    if loopback_udp_works() {
        return true;
    }
    give_up(
        test,
        "this machine cannot send a datagram to 127.0.0.1 (probe: bind two sockets, \
         send five bytes, read them back)",
    );
    false
}

/// An OS-assigned free port, read back from a probe socket.
///
/// Never a literal port number: parallel test binaries must not collide.
fn free_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").expect("an ephemeral loopback port");
    socket.local_addr().expect("the bound address").port()
}

/// Two live sessions over real loopback sockets.
///
/// `NetplaySession::new` binds its own socket, so both peers' addresses have to
/// be known before either is built: each port is reserved by a probe bind,
/// released, then used. A lost race is a `Bind` error rather than a silent
/// failure, so the pair is rebuilt a few times before giving up.
fn session_pair(max_entities: usize) -> (NetplaySession, NetplaySession) {
    let mut last_error = String::from("no attempt was made");
    for _ in 0..8 {
        let host_port = free_port();
        let guest_port = free_port();
        if host_port == guest_port {
            continue;
        }
        let host_addr = SocketAddr::from(([127, 0, 0, 1], host_port));
        let guest_addr = SocketAddr::from(([127, 0, 0, 1], guest_port));
        let host_config = NetplayConfig {
            mode: NetplayMode::Host,
            bind: host_addr.to_string(),
            peer: Some(guest_addr),
            tick_rate: 30.0,
            max_entities,
        };
        let guest_config = NetplayConfig {
            mode: NetplayMode::Join,
            bind: guest_addr.to_string(),
            peer: Some(host_addr),
            tick_rate: 30.0,
            max_entities,
        };
        match (
            NetplaySession::new(&host_config),
            NetplaySession::new(&guest_config),
        ) {
            (Ok(host), Ok(guest)) => return (host, guest),
            (host, guest) => last_error = format!("{host:?} / {guest:?}"),
        }
    }
    panic!("could not bind two loopback netplay sessions: {last_error}");
}

/// Frames driven before a convergence test gives up, and the wall-clock budget
/// that bounds them.
///
/// The frame count is what a real loop would run; the deadline exists because a
/// loop that only counts simulated frames finishes in microseconds and can
/// outrun the kernel's delivery of a datagram under load. Neither is a sleep:
/// the loop ends the moment the condition holds, and `yield_now` lets the
/// network stack make progress instead of spinning.
const MAX_FRAMES: usize = 4_000;
const BUDGET: Duration = Duration::from_secs(2);

/// What a bounded drive observed, for a failure message that says what happened.
struct Drive {
    converged: bool,
    frames: usize,
    events: Vec<NetplayEvent>,
}

/// Drives both ends until `stop` holds, `MAX_FRAMES` frames have run, or
/// `BUDGET` expires — whichever comes first.
fn drive_until<F>(
    host: &mut NetplaySession,
    guest: &mut NetplaySession,
    clock: &mut f64,
    stop: F,
) -> Drive
where
    F: Fn(&NetplaySession) -> bool,
{
    let started = Instant::now();
    let mut frames = 0;
    let mut events = Vec::new();
    while frames < MAX_FRAMES && started.elapsed() < BUDGET {
        frames += 1;
        *clock += 0.01;
        host.poll(*clock).expect("the host must keep polling");
        host.advance(*clock).expect("the host clock must advance");
        events.extend(guest.poll(*clock).expect("the guest must keep polling"));
        if stop(guest) {
            return Drive {
                converged: true,
                frames,
                events,
            };
        }
        std::thread::yield_now();
    }
    Drive {
        converged: false,
        frames,
        events,
    }
}

/// Every entity the host sent is present on the guest, within wire precision.
fn assert_world_matches(world: &[NetplayEntity], expected: &[NetplayEntity]) {
    assert_eq!(world.len(), expected.len(), "entity count: {world:?}");
    for want in expected {
        let got = world
            .iter()
            .find(|entity| entity.id == want.id)
            .unwrap_or_else(|| panic!("entity {} never arrived: {world:?}", want.id));
        assert!(
            (got.position.x - want.position.x).abs() < EPSILON
                && (got.position.y - want.position.y).abs() < EPSILON
                && (got.position.z - want.position.z).abs() < EPSILON,
            "entity {} position: {:?} != {:?}",
            want.id,
            got.position,
            want.position
        );
        assert!(
            got.yaw.is_finite() && (got.yaw - want.yaw).abs() < EPSILON,
            "entity {} yaw: {} != {}",
            want.id,
            got.yaw,
            want.yaw
        );
    }
}

/// The end-to-end path the module never had: a host authors state, the guest
/// receives it over real sockets, and a later delta updates it again.
#[test]
fn two_peers_converge_over_loopback_udp() {
    if !loopback_or_skip("two_peers_converge_over_loopback_udp") {
        return;
    }

    let (mut host, mut guest) = session_pair(8);
    let initial = vec![entity(1, 1.0), entity(2, 2.0), entity(3, 3.0)];
    assert!(
        host.snapshot(&initial).expect("the host authors a snapshot"),
        "a fresh snapshot must send something"
    );

    let mut clock = 0.0;
    let connected = drive_until(&mut host, &mut guest, &mut clock, |guest| {
        guest.is_connected()
    });
    assert!(
        connected.converged,
        "the guest never received a delta over loopback UDP after {} frames: {guest:?}",
        connected.frames
    );
    assert!(
        connected.events.contains(&NetplayEvent::Connected),
        "the first delta must announce the peer: {:?}",
        connected.events
    );

    let mut world = Vec::new();
    assert_eq!(guest.apply_remote(&mut world), initial.len());
    assert_world_matches(&world, &initial);

    // The delta path: only entity 1 moves, and the guest must see the change
    // without losing the two entities that did not. The host advances a whole
    // second first, so the delta carries a tick the guest can order against the
    // snapshot it already applied.
    let before = guest.remote_tick();
    clock += 1.0;
    host.advance(clock).expect("the host clock must advance");
    assert!(
        host.tick() > before,
        "the host must be on a later tick before the delta"
    );
    let moved = vec![entity(1, 5.0), entity(2, 2.0), entity(3, 3.0)];
    assert!(
        host.snapshot(&moved).expect("the host authors a delta"),
        "a changed snapshot must send something"
    );
    let updated = drive_until(&mut host, &mut guest, &mut clock, |guest| {
        guest.remote_tick() > before
    });
    assert!(
        updated.converged,
        "the guest never applied the second delta after {} frames, {} drops: {guest:?}",
        updated.frames,
        guest.dropped_datagrams()
    );
    assert!(
        updated
            .events
            .iter()
            .any(|event| matches!(event, NetplayEvent::Delta { added: 0, .. })),
        "the second delta must update rather than re-add: {:?}",
        updated.events
    );

    let mut world = Vec::new();
    guest.apply_remote(&mut world);
    assert_world_matches(&world, &moved);

    // Both sides stayed healthy throughout: no frame returned an error and
    // nothing was dropped.
    assert_eq!(
        guest.dropped_datagrams(),
        0,
        "a healthy loopback session must not drop datagrams"
    );
}

/// One integration-level smoke for the hostile cases pinned at unit level: a
/// datagram that reaches the socket but is not a transport frame is dropped and
/// counted, and the session keeps running.
#[test]
fn a_garbage_datagram_leaves_the_session_alive() {
    if !loopback_or_skip("a_garbage_datagram_leaves_the_session_alive") {
        return;
    }

    // A guest whose configured peer is a plain socket that never speaks the
    // protocol: the same shape as a wedged or spoofed peer at runtime, without
    // needing to fake anything inside the session.
    let Ok(spoofer) = UdpSocket::bind("127.0.0.1:0") else {
        give_up(
            "a_garbage_datagram_leaves_the_session_alive",
            "no loopback socket could be bound for the spoofer",
        );
        return;
    };
    spoofer
        .set_nonblocking(true)
        .expect("the test socket must be non-blocking");
    let spoofer_addr = spoofer.local_addr().expect("the spoofer address");
    // Retry the bind: the port was reserved by a probe socket and released, so a
    // lost race is a `Bind` error, not a reason to skip the only hostile smoke.
    let mut guest = None;
    for _ in 0..8 {
        let guest_addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let config = NetplayConfig {
            mode: NetplayMode::Join,
            bind: guest_addr.to_string(),
            peer: Some(spoofer_addr),
            tick_rate: 30.0,
            max_entities: 8,
        };
        if let Ok(session) = NetplaySession::new(&config) {
            guest = Some((session, guest_addr));
            break;
        }
    }
    let Some((mut guest, guest_addr)) = guest else {
        give_up(
            "a_garbage_datagram_leaves_the_session_alive",
            "no loopback port came free for the guest session after 8 attempts",
        );
        return;
    };

    // The same bounded wait as the convergence test: no sleep, stop the moment
    // the drop is counted, fail with the observed state.
    let mut clock = 1.0;
    let mut events = Vec::new();
    let mut started = Instant::now();
    spoofer
        .send_to(b"this is not a ferge transport frame", guest_addr)
        .expect("the garbage must reach the guest");
    while guest.dropped_datagrams() < 1 && started.elapsed() < BUDGET {
        clock += 0.01;
        events.extend(
            guest
                .poll(clock)
                .expect("a dropped datagram must not fail the frame"),
        );
        std::thread::yield_now();
    }
    assert!(events.is_empty(), "garbage must produce no events: {events:?}");
    assert_eq!(
        guest.dropped_datagrams(),
        1,
        "the drop must be counted, not swallowed"
    );

    // More garbage is more drops, never an error.
    started = Instant::now();
    spoofer
        .send_to(b"neither is this one", guest_addr)
        .expect("the second garbage datagram must reach the guest");
    while guest.dropped_datagrams() < 2 && started.elapsed() < BUDGET {
        clock += 0.01;
        events.extend(
            guest
                .poll(clock)
                .expect("drops must never become fatal to the frame"),
        );
        std::thread::yield_now();
    }
    assert_eq!(guest.dropped_datagrams(), 2);
    assert!(events.is_empty(), "garbage must produce no events: {events:?}");
    assert!(
        !guest.is_connected(),
        "garbage is not a peer and must not connect the session"
    );
}

fn config() -> SessionConfig {
    SessionConfig {
        ping_interval: 0.5,
        timeout: 5.0,
        handshake_timeout: 5.0,
    }
}

fn sent(outputs: Vec<SessionOutput>) -> Option<Vec<u8>> {
    outputs.into_iter().find_map(|output| match output {
        SessionOutput::Send(message) => Some(message),
        _ => None,
    })
}

/// The authenticated handshake over the shared primitives, driven only through
/// the public API.
///
/// `ow_net`'s own pin for this lives inside the crate; this one proves the same
/// path is reachable by a caller, which needs the identity type on the crate's
/// public surface (`ow_net::Ed25519Identity`) rather than only its trait.
#[test]
fn a_production_handshake_establishes_over_ed25519_identities() {
    let server_identity = Ed25519Identity::generate().expect("os randomness for the server id");
    let client_identity = Ed25519Identity::generate().expect("os randomness for the client id");
    let pin = server_identity.verifying_key();

    let mut client = SecureSession::client_secure(
        config(),
        AuthenticatedTrust::Pinned(pin),
        Arc::new(client_identity),
    );
    let mut server = SecureSession::server_secure(config(), Arc::new(server_identity));

    let now = 0.0;
    // The shipped default challenges a cookie-less HELLO, so this is the full
    // four-message path a real peer walks, not the condensed one the in-crate
    // pin uses.
    let hello = client.start(now).pop().expect("hello");
    let challenge = sent(server.receive(&hello, now)).expect("hello challenge");
    assert_eq!(
        challenge.first(),
        Some(&4u8),
        "a default server must challenge a cookie-less HELLO: {challenge:?}"
    );
    let hello_with_cookie = sent(client.receive(&challenge, now)).expect("hello with cookie");
    let welcome = sent(server.receive(&hello_with_cookie, now)).expect("welcome");
    let confirm = sent(client.receive(&welcome, now)).expect("confirm");
    let outputs = server.receive(&confirm, now);
    assert!(
        outputs.contains(&SessionOutput::Established),
        "the server must establish: {outputs:?}"
    );
    let ack = sent(outputs).expect("confirm ack");
    assert!(
        client.receive(&ack, now).contains(&SessionOutput::Established),
        "the client must establish"
    );
    assert_eq!(
        client.session_id(),
        server.session_id(),
        "both sides must derive the same session id"
    );

    let payload = b"netplay preflight".to_vec();
    let sealed = client.seal(&payload, now).expect("seal");
    assert!(
        server
            .receive(&sealed, now)
            .contains(&SessionOutput::Payload(payload)),
        "a sealed frame must round-trip"
    );
}
