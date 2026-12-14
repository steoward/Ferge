//! Two-peer netplay integration: the public API of `ferge_prologue::netplay`
//! driven from outside the crate.
//!
//! These tests use the in-process transport ([`NetplaySession::pair`]), so they
//! are deterministic, socket-free and fast. They are the "does a second peer
//! actually converge" gate; the in-module tests cover the unit contract.

use ferge_prologue::netplay::{
    NetplayConfig, NetplayEntity, NetplayError, NetplayEvent, NetplayMode, NetplaySession,
    MAX_NETPLAY_ENTITIES,
};
use ow_math::Vec3;

/// Runs both ends of `pair` for up to `seconds`, returning the host's view of
/// what the peer observed.
fn pump(host: &mut NetplaySession, join: &mut NetplaySession, clock: &mut f64, seconds: f64) -> Vec<NetplayEvent> {
    let mut events = Vec::new();
    let deadline = *clock + seconds;
    while *clock < deadline {
        *clock += 1.0 / 60.0;
        host.poll(*clock).expect("host poll");
        events.extend(join.poll(*clock).expect("join poll"));
    }
    events
}

#[test]
fn a_peer_converges_on_the_host_world_over_many_ticks() {
    let (mut host, mut join) = NetplaySession::pair(30.0, MAX_NETPLAY_ENTITIES).expect("pair");
    assert!(host.mode().is_authoritative());
    assert!(!join.mode().is_authoritative());

    let mut clock = 0.0;
    let mut world: Vec<NetplayEntity> = Vec::new();
    let mut last_sent_tick = host.tick();

    // Ten authoritative ticks, each with the entity one metre further along.
    for step in 0..10 {
        let _ = host.advance(clock);
        last_sent_tick = host.tick();
        let x = step as f32;
        assert!(host
            .snapshot(&[NetplayEntity::new(1, Vec3::new(x, 0.0, 0.0), Vec3::ZERO, 0.0)])
            .unwrap());
        let _ = pump(&mut host, &mut join, &mut clock, 0.2);
        let _ = join.advance(clock);
        join.apply_remote(&mut world);
    }

    assert!(join.is_connected(), "peer never established");
    assert_eq!(world.len(), 1);
    assert_eq!(world[0].id, 1);
    assert_eq!(world[0].position.x, 9.0);
    // The peer's own tick counter is driven by its own clock and is allowed to
    // lag; `remote_tick` is the host tick of the state it is holding, and that
    // must be the tick the host last authored.
    assert_eq!(join.remote_tick(), last_sent_tick);
}

#[test]
fn only_real_changes_are_emitted_and_applied() {
    let (mut host, mut join) = NetplaySession::pair(30.0, 8).expect("pair");
    let mut clock = 0.0;

    let still = [NetplayEntity::new(3, Vec3::new(4.0, 0.0, 0.0), Vec3::ZERO, 0.0)];
    assert!(host.snapshot(&still).unwrap(), "first snapshot is a delta");
    let events = pump(&mut host, &mut join, &mut clock, 0.5);
    assert_eq!(events.first(), Some(&NetplayEvent::Connected));

    // Same state again: nothing is queued, and the peer sees no further delta.
    assert!(!host.snapshot(&still).unwrap(), "an unchanged world sends nothing");
    let later = pump(&mut host, &mut join, &mut clock, 0.5);
    assert_eq!(later, Vec::new());

    let mut world = Vec::new();
    assert_eq!(join.apply_remote(&mut world), 1);
    assert_eq!(world[0].position.x, 4.0);
    assert_eq!(join.apply_remote(&mut world), 0, "idempotent application");
}

#[test]
fn refusals_are_typed_not_panics() {
    // A disabled session is inert rather than an error at construction.
    let mut disabled = NetplaySession::new(&NetplayConfig::disabled()).expect("disabled");
    assert_eq!(disabled.mode(), NetplayMode::Disabled);
    assert_eq!(
        disabled.snapshot(&[NetplayEntity::new(1, Vec3::ZERO, Vec3::ZERO, 0.0)]),
        Err(NetplayError::Disabled)
    );

    // A host without a peer address is rejected up front.
    let config = NetplayConfig {
        mode: NetplayMode::Host,
        ..NetplayConfig::default()
    };
    assert!(matches!(config.validate(), Err(NetplayError::InvalidConfig(_))));

    // The entity cap is a hard limit, not a truncation.
    let (mut host, _join) = NetplaySession::pair(30.0, 2).expect("pair");
    let entities: Vec<NetplayEntity> = (0..3)
        .map(|id| NetplayEntity::new(id, Vec3::ZERO, Vec3::ZERO, 0.0))
        .collect();
    assert_eq!(
        host.snapshot(&entities),
        Err(NetplayError::TooManyEntities { count: 3, cap: 2 })
    );
}
