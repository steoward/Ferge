//! Ambient life for the Prologue: pedestrians and traffic.
//!
//! This module is the game-side owner of the population graph
//! (`ow_world::population`, wave-24 W24-03): it converts the district's
//! authored road/sidewalk [`NavGraph`]s (W24-07) into a [`RoadNetwork`],
//! drives a [`PopulationManager`] around the player, and adds the pieces the
//! mission needs:
//!
//! - **Sidewalks and crossings.** Sidewalk edges become [`SidewalkZone`]s on
//!   their nearest lane, and opposite zones that overlap author a
//!   [`Crossing`]. Pedestrians periodically retarget across one, which is the
//!   whole crossing behaviour: the population's wander steering walks them
//!   over while the sidewalk hint only pulls weakly sideways.
//! - **Road-following vehicles** are the population's own [`AmbientVehicle`]
//!   simulation (lane keeping, car following, intersection reservations).
//! - **Despawning behind the player**: bodies farther than
//!   [`AmbientConfig::behind_despawn`] behind the player are removed on the
//!   same step, in addition to the population's radial despawn.
//! - **Reactions**: [`AmbientLife::on_gunshot`] panics pedestrians and slams
//!   vehicle brakes inside the gunshot radius; vehicles that collide with a
//!   pedestrian, another vehicle or the player brake as well.
//!
//! # Hostile input policy
//!
//! One policy, documented here and pinned by the module's tests:
//!
//! - **Non-finite player position or forward** is replaced by the last finite
//!   value (initially the origin and +Z). A zero forward keeps the last
//!   heading. One poisoned frame can neither relocate nor poison the street.
//! - **Non-finite `dt`** is zero; `dt` is clamped to `[0, MAX_AMBIENT_DT]`.
//! - **Radii** are repaired by [`AmbientConfig::sanitized`]: non-finite values
//!   fall back to their defaults, negatives become zero, the spawn annulus is
//!   ordered (`outer >= inner + 1 m`) and the despawn radius covers it.
//! - **An empty road graph** spawns nothing: with no lane there is nowhere for
//!   traffic, and pedestrian capacity is zeroed too so a graph-less level
//!   stays quiet instead of populating a void.
//! - **Duplicate ids**: a `NavGraph` addresses nodes by index, so two nodes
//!   with the same name stay two distinct nodes (the manifest loader rejects
//!   that case before it reaches here), and every edge becomes its own lane.
//! - **Absurd lane lengths**: an authored street span is split every
//!   `MAX_AUTHORED_LANE` metres, but never into more than
//!   `MAX_AUTHORED_LANE_STEPS` segments, so a huge finite span is clamped
//!   instead of driving the authoring loop to `usize::MAX` points. The clamp
//!   is reported on stderr. A non-finite or degenerate span is skipped.
//! - **Bodies never end a step inside a collider**: each body is resolved out
//!   of the level's solids after the step, and one that cannot be resolved is
//!   removed in the same step.
//! - **Saved state**: [`AmbientLife::restore`] adopts a snapshot only when its
//!   simulation time is finite and non-negative; a corrupt one re-seeds
//!   nothing and the street keeps its RNG state and clock.
//!
//! Everything is deterministic: the only randomness comes from
//! [`AmbientRng`], seeded from [`AmbientConfig::seed`], and entity iteration
//! follows the population's `Vec` order.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use ow_gameplay::save::AmbientSnapshot;
use ow_math::{Vec3, Vec4};
use ow_world::population::{
    AmbientEntity, AmbientPedestrian, AmbientPopulationObserver, AmbientSpawn, AmbientVehicle,
    AuthoredRoadGraph, AuthoredRoadLane, AuthoredRoadNode, PopulationConfig, PopulationManager,
    RoadNetwork, SidewalkSide, SidewalkZone,
};

use crate::collision;
use crate::geom::{self, MeshBuf};
use crate::level::{District, Level, NavGraph};

// ---------------------------------------------------------------------------
// Tuning
// ---------------------------------------------------------------------------

/// Largest frame delta the ambient scheduler accepts (s), mirroring the
/// population manager's own frame clamp.
pub const MAX_AMBIENT_DT: f32 = 0.25;

/// Smallest spawn annulus width after sanitising (m).
const MIN_SPAWN_RING: f32 = 1.0;

/// Longest lane authored by [`street_authored`] (m): long pursuit spans are
/// subdivided so a vehicle follows a bend instead of cutting it.
const MAX_AUTHORED_LANE: f32 = 60.0;

/// Hard ceiling on the segments one authored span is split into.
///
/// [`MAX_AUTHORED_LANE`] alone does not bound the count: a huge finite span
/// (1e30 m from a hostile or corrupt manifest) requests ~1.7e28 segments, the
/// `usize` cast saturates and the loop pushes points until the process dies.
/// The shipped district is under a kilometre end to end, so even one span
/// across all of it needs fewer than 20 segments; 64 segments (about 3.8 km of
/// lane) leaves headroom for future districts while keeping one span's
/// contribution to 64 nodes, 128 lanes and 256 sidewalk zones. Anything longer
/// is clamped and reported.
const MAX_AUTHORED_LANE_STEPS: usize = 64;

/// Fallback speed limit for converted lanes without one (km/h).
const DEFAULT_SPEED_LIMIT_KMH: f32 = 35.0;

/// Fallback sidewalk width for an edge without one (m).
const DEFAULT_SIDEWALK_WIDTH: f32 = 1.5;

/// Default cap on live pedestrians ([`AmbientConfig::default`]).
///
/// The population evicts the farthest pedestrian above it, so a live count can
/// never exceed this; consumers that document a count range can use it.
pub const DEFAULT_MAX_PEDESTRIANS: usize = 12;

/// Default cap on live vehicles ([`AmbientConfig::default`]).
///
/// See [`DEFAULT_MAX_PEDESTRIANS`] for why this is the documented ceiling.
pub const DEFAULT_MAX_VEHICLES: usize = 6;

/// Lane width of the synthesised street: the whole road strip, so a
/// vehicle's right-hand offset and a pedestrian's kerb hint land on the real
/// road instead of its middle.
const STREET_LANE_WIDTH: f32 = crate::level::ROAD_HALF_WIDTH * 2.0;

/// Width of a synthesised sidewalk zone (m).
const STREET_SIDEWALK_WIDTH: f32 = 2.0;

/// Minimum overlap of two opposite sidewalk spans for a crossing (m).
const MIN_CROSSING_SPAN: f32 = 1.0;

// ---------------------------------------------------------------------------
// Deterministic RNG
// ---------------------------------------------------------------------------

/// Deterministic SplitMix64 generator.
///
/// The ambient module never uses a platform RNG: every random decision
/// (crossing choice, pedestrian stagger) goes through this, so two runs with
/// the same seed and the same inputs are identical.
#[derive(Debug, Clone)]
pub struct AmbientRng {
    state: u64,
}

impl AmbientRng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The current generator state: the seed the next output derives from.
    pub fn state(&self) -> u64 {
        self.state
    }

    /// Uniform in `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        // 24 high bits are exactly the f32 mantissa, so the result is < 1.
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in `[min, max)`; a non-finite or empty range returns `min`.
    pub fn range(&mut self, min: f32, max: f32) -> f32 {
        if min.is_finite() && max.is_finite() && max > min {
            min + self.next_f32() * (max - min)
        } else {
            min
        }
    }
}

impl Default for AmbientRng {
    fn default() -> Self {
        Self::new(0)
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Tunables for ambient life. See [`AmbientConfig::sanitized`] for how hostile
/// values are repaired.
#[derive(Debug, Clone, PartialEq)]
pub struct AmbientConfig {
    /// Seed of the module's deterministic RNG.
    pub seed: u64,
    /// Cap on live pedestrians.
    pub max_pedestrians: usize,
    /// Cap on live vehicles.
    pub max_vehicles: usize,
    /// Spawn annulus inner radius around the player (m).
    pub spawn_inner_radius: f32,
    /// Spawn annulus outer radius around the player (m).
    pub spawn_outer_radius: f32,
    /// Distance at which any body despawns (m).
    pub despawn_radius: f32,
    /// Distance *behind* the player at which a body despawns (m).
    pub behind_despawn: f32,
    /// Radius in which a gunshot panics pedestrians and brakes vehicles (m).
    pub gunshot_radius: f32,
    /// Centre distance that counts as a collision (m).
    pub collision_radius: f32,
    /// Distance vehicles keep from the player (m).
    pub player_clearance: f32,
    /// How long a vehicle stays braked after a scare or collision (s).
    pub brake_seconds: f32,
    /// How often a pedestrian considers a crossing (s).
    pub crossing_period: f32,
    /// Speed limit assigned to converted lanes (km/h).
    pub default_speed_limit_kmh: f32,
}

impl Default for AmbientConfig {
    fn default() -> Self {
        Self {
            seed: 0x5EED_A3B1_4C0F_2D77,
            max_pedestrians: DEFAULT_MAX_PEDESTRIANS,
            max_vehicles: DEFAULT_MAX_VEHICLES,
            spawn_inner_radius: 25.0,
            spawn_outer_radius: 70.0,
            despawn_radius: 110.0,
            behind_despawn: 70.0,
            gunshot_radius: 30.0,
            collision_radius: 2.2,
            player_clearance: 1.0,
            brake_seconds: 1.5,
            crossing_period: 8.0,
            default_speed_limit_kmh: DEFAULT_SPEED_LIMIT_KMH,
        }
    }
}

impl AmbientConfig {
    /// The config with hostile values repaired to one documented shape.
    ///
    /// - A non-finite radius falls back to its default; a negative one becomes
    ///   zero.
    /// - The annulus is ordered (`outer >= inner + 1 m`) and the despawn
    ///   radius covers it, so a zero or inverted spawn radius still produces a
    ///   usable ring instead of an empty or inverted one.
    /// - `behind_despawn` is clamped to the despawn radius; timers and the
    ///   default speed limit are non-negative and finite.
    pub fn sanitized(&self) -> Self {
        let defaults = Self::default();
        let mut out = self.clone();
        out.spawn_inner_radius = non_negative(self.spawn_inner_radius, defaults.spawn_inner_radius);
        out.spawn_outer_radius = non_negative(self.spawn_outer_radius, defaults.spawn_outer_radius)
            .max(out.spawn_inner_radius + MIN_SPAWN_RING);
        out.despawn_radius =
            non_negative(self.despawn_radius, defaults.despawn_radius).max(out.spawn_outer_radius);
        out.behind_despawn =
            non_negative(self.behind_despawn, defaults.behind_despawn).min(out.despawn_radius);
        out.gunshot_radius = non_negative(self.gunshot_radius, defaults.gunshot_radius);
        out.collision_radius = non_negative(self.collision_radius, defaults.collision_radius);
        out.player_clearance = non_negative(self.player_clearance, defaults.player_clearance);
        out.brake_seconds = non_negative(self.brake_seconds, defaults.brake_seconds);
        out.crossing_period = non_negative(self.crossing_period, defaults.crossing_period);
        out.default_speed_limit_kmh = non_negative(
            self.default_speed_limit_kmh,
            defaults.default_speed_limit_kmh,
        );
        out
    }
}

/// A finite non-negative value, or `fallback` for a non-finite one.
fn non_negative(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        fallback
    }
}

/// Every component finite (the engine's `Vec3` has no predicate).
fn vec3_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

/// Horizontal right of a travel direction, matching the population's own
/// convention in `crates/world/src/population.rs`.
fn right_of(direction: Vec3) -> Vec3 {
    Vec3::new(direction.z, 0.0, -direction.x)
}

/// Sanitised frame delta for the ambient scheduler.
fn step_dt(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.clamp(0.0, MAX_AMBIENT_DT)
    } else {
        0.0
    }
}

/// Closest point on the segment `start..end` to `point`.
fn closest_on_segment(point: Vec3, start: Vec3, end: Vec3) -> Vec3 {
    let segment = end - start;
    let length_sq = segment.length_squared();
    if !length_sq.is_finite() || length_sq <= f32::EPSILON {
        return start;
    }
    let t = (point - start).dot(&segment) / length_sq;
    if !t.is_finite() {
        return start;
    }
    start + segment * t.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Authored graphs -> population graph
// ---------------------------------------------------------------------------

/// Converts a manifest road/sidewalk graph pair into the population graph.
///
/// - Node ids are `road` node indices and lane ids are edge indices, so every
///   authored edge is a distinct directed lane even between the same nodes.
/// - A node is an intersection when its outgoing lanes leave at a genuinely
///   crossing angle (45°..135°): a straight two-way street never reserves, a
///   crossroads always does, and a sharp bend is serialised like one.
/// - Duplicate node names are not merged: a [`NavGraph`] addresses nodes by
///   index, so two same-named nodes stay two nodes (the manifest loader
///   rejects that case before it reaches here).
/// - Each sidewalk edge attaches to the nearest road lane: the side comes
///   from which side of the lane the edge midpoint lies on, and the span is
///   both endpoints projected onto the lane and clamped to its length.
fn authored_from_nav(
    road: &NavGraph,
    sidewalk: &NavGraph,
    speed_limit_kmh: f32,
) -> AuthoredRoadGraph {
    let mut graph = AuthoredRoadGraph::default();

    for (index, node) in road.nodes.iter().enumerate() {
        graph.nodes.push(AuthoredRoadNode {
            id: u32::try_from(index).unwrap_or(u32::MAX),
            position: node.pos,
            is_intersection: false,
        });
    }
    for (index, edge) in road.edges.iter().enumerate() {
        graph.lanes.push(AuthoredRoadLane {
            id: u32::try_from(index).unwrap_or(u32::MAX),
            start_node: u32::try_from(edge.from).unwrap_or(u32::MAX),
            end_node: u32::try_from(edge.to).unwrap_or(u32::MAX),
            speed_limit_kmh,
            width: edge.width,
        });
    }

    // Intersection flag from the outgoing lane directions.
    let positions: BTreeMap<u32, Vec3> = graph
        .nodes
        .iter()
        .map(|node| (node.id, node.position))
        .collect();
    let mut outgoing: BTreeMap<u32, Vec<Vec3>> = BTreeMap::new();
    for lane in &graph.lanes {
        let (Some(start), Some(end)) = (
            positions.get(&lane.start_node),
            positions.get(&lane.end_node),
        ) else {
            continue;
        };
        let delta = *end - *start;
        let length_sq = delta.length_squared();
        if length_sq.is_finite() && length_sq > 1.0e-6 {
            outgoing
                .entry(lane.start_node)
                .or_default()
                .push(delta / length_sq.sqrt());
        }
    }
    for node in &mut graph.nodes {
        node.is_intersection = outgoing
            .get(&node.id)
            .is_some_and(|directions| crossing_directions(directions));
    }

    for (index, edge) in sidewalk.edges.iter().enumerate() {
        let (Some(a), Some(b)) = (sidewalk.nodes.get(edge.from), sidewalk.nodes.get(edge.to))
        else {
            continue;
        };
        let mid = (a.pos + b.pos) * 0.5;
        let nearest = graph
            .lanes
            .iter()
            .filter_map(|lane| {
                let start = positions.get(&lane.start_node)?;
                let end = positions.get(&lane.end_node)?;
                let delta = *end - *start;
                let length = delta.length();
                if !length.is_finite() || length <= 1.0e-3 {
                    return None;
                }
                let direction = delta / length;
                let closest = closest_on_segment(mid, *start, *end);
                let distance_sq = (closest - mid).length_squared();
                distance_sq
                    .is_finite()
                    .then_some((distance_sq, lane.id, *start, direction, length))
            })
            .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        let Some((_, lane_id, start, direction, length)) = nearest else {
            continue;
        };
        let right = right_of(direction);
        let side = if (mid - start).dot(&right) < 0.0 {
            SidewalkSide::Left
        } else {
            SidewalkSide::Right
        };
        let ta = (a.pos - start).dot(&direction);
        let tb = (b.pos - start).dot(&direction);
        let lo = ta.min(tb).clamp(0.0, length);
        let hi = ta.max(tb).clamp(0.0, length);
        if hi - lo < MIN_CROSSING_SPAN {
            continue;
        }
        graph.sidewalks.push(SidewalkZone {
            id: u32::try_from(index).unwrap_or(u32::MAX),
            lane_id,
            side,
            start: lo,
            end: hi,
            width: if edge.width.is_finite() && edge.width > 0.0 {
                edge.width
            } else {
                DEFAULT_SIDEWALK_WIDTH
            },
        });
    }

    graph
}

/// True when two outgoing directions leave at a crossing angle (45°..135°).
fn crossing_directions(directions: &[Vec3]) -> bool {
    for (index, a) in directions.iter().enumerate() {
        for b in &directions[index + 1..] {
            // cos(45°) = cos(135°) in magnitude: |dot| below it is a crossing.
            if a.dot(b).abs() < std::f32::consts::FRAC_1_SQRT_2 {
                return true;
            }
        }
    }
    false
}

/// Segments one authored span is split into, and whether the hard ceiling
/// clamped it.
///
/// A finite span is split every [`MAX_AUTHORED_LANE`] metres, at least once;
/// one longer than [`MAX_AUTHORED_LANE_STEPS`] segments is clamped to the
/// ceiling. A non-finite or sub-millimetre span returns zero segments: the
/// same skip the authoring loop always applied to it.
fn subdivision_steps(length: f32) -> (usize, bool) {
    if !length.is_finite() || length <= 1.0e-3 {
        return (0, false);
    }
    let requested = (length / MAX_AUTHORED_LANE).ceil();
    if requested > MAX_AUTHORED_LANE_STEPS as f32 {
        (MAX_AUTHORED_LANE_STEPS, true)
    } else {
        ((requested as usize).max(1), false)
    }
}

/// Authors a two-way street along the level's pursuit route (or the street
/// axis when the level has none), with sidewalks on both sides of every lane.
///
/// Long spans are subdivided to [`MAX_AUTHORED_LANE`] (at most
/// [`MAX_AUTHORED_LANE_STEPS`] segments) so a bend is followed segment by
/// segment. The lane width is the whole road strip, so vehicles keep to their
/// own side and pedestrian hints land on the kerb.
fn street_authored(level: &Level, speed_limit_kmh: f32) -> AuthoredRoadGraph {
    let path = if level.getaway_path.len() >= 2 {
        level.getaway_path.clone()
    } else {
        vec![
            Vec3::new(0.0, 0.0, crate::level::ROAD_START_Z),
            Vec3::new(0.0, 0.0, crate::level::ROAD_END_Z),
        ]
    };

    let mut points = vec![path[0]];
    let mut clamped_spans = 0u64;
    for pair in path.windows(2) {
        let span = pair[1] - pair[0];
        let (steps, clamped) = subdivision_steps(span.length());
        if steps == 0 {
            continue;
        }
        if clamped {
            clamped_spans += 1;
        }
        for step in 1..=steps {
            points.push(pair[0] + span * (step as f32 / steps as f32));
        }
    }
    if clamped_spans > 0 {
        eprintln!(
            "[AMBIENT] {clamped_spans} street span(s) clamped to {MAX_AUTHORED_LANE_STEPS} \
             segments (hostile level geometry)"
        );
    }

    let mut graph = AuthoredRoadGraph::default();
    for (index, point) in points.iter().enumerate() {
        graph.nodes.push(AuthoredRoadNode {
            id: index as u32,
            position: *point,
            is_intersection: false,
        });
    }

    let mut zone_id = 0u32;
    for index in 0..points.len().saturating_sub(1) {
        let from = index as u32;
        let to = from + 1;
        let length = (points[index + 1] - points[index]).length();
        for (lane_id, (start, end)) in [(from * 2, (from, to)), (from * 2 + 1, (to, from))] {
            graph.lanes.push(AuthoredRoadLane {
                id: lane_id,
                start_node: start,
                end_node: end,
                speed_limit_kmh,
                width: STREET_LANE_WIDTH,
            });
            // Both sides of both directions: the pedestrian hint matches by
            // nearest lane id, so a zone must exist on whichever direction is
            // closest.
            for side in [SidewalkSide::Left, SidewalkSide::Right] {
                graph.sidewalks.push(SidewalkZone {
                    id: zone_id,
                    lane_id,
                    side,
                    start: 0.0,
                    end: length,
                    width: STREET_SIDEWALK_WIDTH,
                });
                zone_id = zone_id.saturating_add(1);
            }
        }
    }

    graph
}

// ---------------------------------------------------------------------------
// Crossings
// ---------------------------------------------------------------------------

/// One pedestrian crossing: two points on opposite sidewalks of a lane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing {
    /// Lane the crossing spans.
    pub lane_id: u32,
    /// Sidewalk point on one side.
    pub from: Vec3,
    /// Sidewalk point on the other side.
    pub to: Vec3,
}

/// Every crossing authored by opposite sidewalk zones that overlap along one
/// lane, in deterministic lane/zone order with exact duplicates removed.
fn crossings_from(network: &RoadNetwork, zones: &[SidewalkZone]) -> Vec<Crossing> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(u32, [u32; 3], [u32; 3])> = BTreeSet::new();
    let mut lane_ids: Vec<u32> = network.lanes.keys().copied().collect();
    lane_ids.sort_unstable();

    for lane_id in lane_ids {
        let Some(lane) = network.lanes.get(&lane_id) else {
            continue;
        };
        let (Some(start), Some(end)) = (
            network.nodes.get(&lane.start_node_id),
            network.nodes.get(&lane.end_node_id),
        ) else {
            continue;
        };
        let delta = end.position - start.position;
        let length = delta.length();
        if !length.is_finite() || length <= 1.0e-3 {
            continue;
        }
        let direction = delta / length;
        let right = right_of(direction);
        let lane_zones: Vec<&SidewalkZone> = zones
            .iter()
            .filter(|zone| zone.lane_id == lane_id)
            .collect();

        for (index, a) in lane_zones.iter().enumerate() {
            for b in &lane_zones[index + 1..] {
                if a.side == b.side {
                    continue;
                }
                let lo = a.start.max(b.start);
                let hi = a.end.min(b.end);
                if hi - lo < MIN_CROSSING_SPAN {
                    continue;
                }
                let centre = start.position + direction * ((lo + hi) * 0.5);
                let point = |zone: &SidewalkZone| {
                    let sign = match zone.side {
                        SidewalkSide::Left => -1.0,
                        SidewalkSide::Right => 1.0,
                    };
                    centre
                        + right * (sign * (lane.width.max(0.0) * 0.5 + zone.width.max(0.5) * 0.5))
                };
                let (from, to) = (point(a), point(b));
                if !vec3_finite(from) || !vec3_finite(to) {
                    continue;
                }
                let key = (
                    lane_id,
                    [from.x.to_bits(), from.y.to_bits(), from.z.to_bits()],
                    [to.x.to_bits(), to.y.to_bits(), to.z.to_bits()],
                );
                if seen.insert(key) {
                    out.push(Crossing { lane_id, from, to });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Callback accounting
// ---------------------------------------------------------------------------

/// Counters the population's observer reports, drained into [`AmbientStats`]
/// after every step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AmbientTally {
    spawned_vehicles: u64,
    spawned_pedestrians: u64,
    despawned_vehicles: u64,
    despawned_pedestrians: u64,
    refused_spawns: u64,
}

/// Observer installed on the population.
///
/// It tallies spawn/despawn callbacks and refuses the only candidate that must
/// never enter the world: a non-finite position. Refusing more would stall the
/// manager's deterministic spawn cursor (a refused id is proposed again next
/// second from the same bearing), so collider and radius safety is enforced
/// after the step instead - see [`AmbientLife::update`].
struct TallyObserver {
    tally: Rc<RefCell<AmbientTally>>,
}

impl AmbientPopulationObserver for TallyObserver {
    fn on_spawn(&mut self, spawn: AmbientSpawn<'_>) -> bool {
        if !vec3_finite(spawn.position()) {
            self.tally.borrow_mut().refused_spawns += 1;
            return false;
        }
        let mut tally = self.tally.borrow_mut();
        match spawn {
            AmbientSpawn::Vehicle(_) => tally.spawned_vehicles += 1,
            AmbientSpawn::Pedestrian(_) => tally.spawned_pedestrians += 1,
        }
        true
    }

    fn on_despawn(&mut self, entity: AmbientEntity) {
        let mut tally = self.tally.borrow_mut();
        match entity {
            AmbientEntity::Vehicle(_) => tally.despawned_vehicles += 1,
            AmbientEntity::Pedestrian(_) => tally.despawned_pedestrians += 1,
        }
    }
}

/// Cumulative counts of what ambient life did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AmbientStats {
    /// Vehicles accepted by the observer.
    pub spawned_vehicles: u64,
    /// Pedestrians accepted by the observer.
    pub spawned_pedestrians: u64,
    /// Vehicles removed by the population (radius, capacity, dead end).
    pub despawned_vehicles: u64,
    /// Pedestrians removed by the population (radius, capacity).
    pub despawned_pedestrians: u64,
    /// Candidate spawns refused for a non-finite position.
    pub refused_spawns: u64,
    /// Bodies removed for being behind the player.
    pub despawned_behind: u64,
    /// Bodies removed for being beyond the despawn radius (defensive; the
    /// population already does this).
    pub despawned_far: u64,
    /// Bodies removed because they could not be resolved out of a collider.
    pub removed_inside_colliders: u64,
    /// Bodies that a step had to move out of a collider.
    pub resolved_out_of_colliders: u64,
    /// `on_gunshot` calls with a finite position.
    pub gunshots: u64,
    /// Pedestrians panicked by gunfire or collisions.
    pub panicked_pedestrians: u64,
    /// Vehicle brake events from gunfire or collisions.
    pub braked_vehicles: u64,
    /// Pedestrian crossing intents started.
    pub crossings_started: u64,
}

/// Per-entity pedestrian crossing state.
#[derive(Debug, Clone, Copy, Default)]
struct PedIntent {
    /// Seconds until the pedestrian considers a crossing.
    cooldown: f32,
    /// Crossing currently walked, if any.
    crossing: Option<usize>,
}

/// What distance bookkeeping decided about one body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RangeVerdict {
    Keep,
    Behind,
    Far,
}

/// The distance rules shared by vehicles and pedestrians.
#[derive(Clone, Copy)]
struct RangeFilter {
    player: Vec3,
    forward: Vec3,
    radius_sq: f32,
    behind_sq: f32,
}

impl RangeFilter {
    fn new(player: Vec3, forward: Vec3, radius: f32, behind: f32) -> Self {
        Self {
            player,
            forward,
            radius_sq: radius * radius,
            behind_sq: behind * behind,
        }
    }

    fn classify(&self, position: Vec3) -> RangeVerdict {
        let offset = position - self.player;
        let distance_sq = offset.length_squared();
        if !distance_sq.is_finite() || distance_sq > self.radius_sq {
            return RangeVerdict::Far;
        }
        if offset.dot(&self.forward) < 0.0 && distance_sq > self.behind_sq {
            return RangeVerdict::Behind;
        }
        RangeVerdict::Keep
    }

    /// Retains bodies in range, counting why each removal happened.
    fn retain<T>(
        &self,
        items: &mut Vec<T>,
        position: impl Fn(&T) -> Vec3,
        removed_behind: &mut u64,
        removed_far: &mut u64,
    ) {
        items.retain(|item| match self.classify(position(item)) {
            RangeVerdict::Keep => true,
            RangeVerdict::Behind => {
                *removed_behind += 1;
                false
            }
            RangeVerdict::Far => {
                *removed_far += 1;
                false
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Drawables
// ---------------------------------------------------------------------------

/// What kind of ambient body a drawable is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientKind {
    Pedestrian,
    Vehicle,
}

/// One ambient body ready to draw or to build a shadow caster from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmbientBody {
    pub kind: AmbientKind,
    pub id: u64,
    pub position: Vec3,
    pub yaw: f32,
    /// A panicked pedestrian (drawn with a frightened tint).
    pub panicked: bool,
}

// ---------------------------------------------------------------------------
// Ambient life
// ---------------------------------------------------------------------------

/// Why [`AmbientLife::restore`] rejected a snapshot.
///
/// A rejected snapshot is a typed no-op: the street keeps its RNG state and
/// clock exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientRestoreError {
    /// The saved simulation time is non-finite or negative.
    SimTimeOutOfRange,
}

impl std::fmt::Display for AmbientRestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SimTimeOutOfRange => {
                f.write_str("the ambient simulation time is not finite and non-negative")
            }
        }
    }
}

impl std::error::Error for AmbientRestoreError {}

/// The Prologue's ambient crowd and traffic.
///
/// Construction bakes the district's road/sidewalk graphs and a
/// collision-only snapshot of the level; [`update`](Self::update) is then
/// pure simulation and [`draw`](Self::draw) appends geometry to the frame's
/// dynamic actor mesh.
pub struct AmbientLife {
    config: AmbientConfig,
    population: PopulationManager,
    rng: AmbientRng,
    /// Collision-only copy of the level (colliders, terrain, bounds): the
    /// meshes are not cloned.
    collision_world: Level,
    crossings: Vec<Crossing>,
    ped_intents: BTreeMap<u64, PedIntent>,
    /// Vehicle id -> remaining brake seconds.
    vehicle_brakes: BTreeMap<u64, f32>,
    tally: Rc<RefCell<AmbientTally>>,
    stats: AmbientStats,
    sim_time: f32,
    last_player: Vec3,
    last_forward: Vec3,
    ped_template: MeshBuf,
    vehicle_template: MeshBuf,
}

impl AmbientLife {
    /// Ambient life for a procedural level: a two-way street is authored along
    /// the level's pursuit route (or street axis) with sidewalks on both sides.
    pub fn from_level(level: &Level, config: AmbientConfig) -> Self {
        let config = config.sanitized();
        let authored = street_authored(level, config.default_speed_limit_kmh);
        Self::from_authored(level, &authored, config)
    }

    /// Ambient life for a district manifest: the district's road and sidewalk
    /// graphs are used exactly as authored (an empty graph spawns nothing).
    pub fn from_district(district: &District, config: AmbientConfig) -> Self {
        let config = config.sanitized();
        let authored = authored_from_nav(
            &district.road_graph,
            &district.sidewalk_graph,
            config.default_speed_limit_kmh,
        );
        Self::from_authored(&district.level, &authored, config)
    }

    /// Ambient life from explicit road/sidewalk graphs.
    pub fn from_graphs(
        level: &Level,
        road: &NavGraph,
        sidewalk: &NavGraph,
        config: AmbientConfig,
    ) -> Self {
        let config = config.sanitized();
        let authored = authored_from_nav(road, sidewalk, config.default_speed_limit_kmh);
        Self::from_authored(level, &authored, config)
    }

    fn from_authored(level: &Level, authored: &AuthoredRoadGraph, config: AmbientConfig) -> Self {
        let converted = authored.convert();
        // An empty graph spawns nothing: no lane for traffic, and pedestrians
        // are disabled too so the street stays quiet instead of populating a
        // graph-less void.
        let graph_is_empty = converted.network.lanes.is_empty();
        let population_config = PopulationConfig {
            spawn_inner_radius: config.spawn_inner_radius,
            spawn_outer_radius: config.spawn_outer_radius,
            despawn_radius: config.despawn_radius,
            max_vehicles: if graph_is_empty {
                0
            } else {
                config.max_vehicles
            },
            max_pedestrians: if graph_is_empty {
                0
            } else {
                config.max_pedestrians
            },
        };
        let mut population = PopulationManager::new(population_config, converted.network);
        population.set_sidewalks(converted.sidewalks.clone());
        let crossings = crossings_from(&population.road_network, &converted.sidewalks);

        let tally = Rc::new(RefCell::new(AmbientTally::default()));
        population.set_observer(Some(Box::new(TallyObserver {
            tally: Rc::clone(&tally),
        })));

        Self {
            rng: AmbientRng::new(config.seed),
            config,
            population,
            collision_world: collision_snapshot(level),
            crossings,
            ped_intents: BTreeMap::new(),
            vehicle_brakes: BTreeMap::new(),
            tally,
            stats: AmbientStats::default(),
            sim_time: 0.0,
            last_player: Vec3::ZERO,
            last_forward: Vec3::FORWARD,
            ped_template: geom::build_fallback_humanoid([
                Vec4::new(0.45, 0.36, 0.28, 1.0),
                Vec4::new(0.22, 0.22, 0.26, 1.0),
                Vec4::new(0.76, 0.60, 0.48, 1.0),
                Vec4::new(0.18, 0.14, 0.11, 1.0),
            ]),
            vehicle_template: geom::build_fallback_suv(Vec4::new(0.55, 0.52, 0.48, 1.0)),
        }
    }

    // -- accessors ----------------------------------------------------------

    /// The sanitised configuration in use.
    pub fn config(&self) -> &AmbientConfig {
        &self.config
    }

    /// Cumulative statistics.
    pub fn stats(&self) -> &AmbientStats {
        &self.stats
    }

    /// The traffic network built from the authored graph.
    pub fn road_network(&self) -> &RoadNetwork {
        &self.population.road_network
    }

    /// Sidewalk zones handed to the population.
    pub fn sidewalks(&self) -> &[SidewalkZone] {
        self.population.sidewalks()
    }

    /// Authored crossings between opposite sidewalks.
    pub fn crossings(&self) -> &[Crossing] {
        &self.crossings
    }

    /// Live vehicles, in the population's deterministic list order.
    pub fn vehicles(&self) -> &[AmbientVehicle] {
        &self.population.vehicles
    }

    /// Live pedestrians, in the population's deterministic list order.
    pub fn pedestrians(&self) -> &[AmbientPedestrian] {
        &self.population.pedestrians
    }

    pub fn vehicle_count(&self) -> usize {
        self.population.vehicle_count()
    }

    pub fn pedestrian_count(&self) -> usize {
        self.population.pedestrian_count()
    }

    /// Simulated seconds since construction.
    pub fn sim_time(&self) -> f32 {
        self.sim_time
    }

    /// The live deterministic seed (the generator state a restore adopts).
    pub fn rng_seed(&self) -> u64 {
        self.rng.state()
    }

    /// The last finite player position the street was updated around.
    pub fn player_origin(&self) -> Vec3 {
        self.last_player
    }

    // -- restore ------------------------------------------------------------

    /// Adopts a saved ambient state: re-seeds the deterministic RNG and the
    /// simulation clock.
    ///
    /// The save payload keeps only what makes the street deterministic again,
    /// not the individual bodies: the generator seed and the elapsed time.
    /// Re-seeding restarts [`AmbientRng`] from the saved value, so two loads of
    /// the same save replay identically. Live bodies are untouched; a fresh
    /// world respawns them around the player.
    ///
    /// A snapshot whose simulation time is non-finite or negative is rejected
    /// as a typed no-op ([`AmbientRestoreError::SimTimeOutOfRange`]): the RNG
    /// and the clock keep their current state.
    pub fn restore(&mut self, snapshot: AmbientSnapshot) -> Result<(), AmbientRestoreError> {
        if !snapshot.sim_time.is_finite() || snapshot.sim_time < 0.0 {
            return Err(AmbientRestoreError::SimTimeOutOfRange);
        }
        self.rng = AmbientRng::new(snapshot.seed);
        self.sim_time = snapshot.sim_time;
        Ok(())
    }

    // -- simulation ---------------------------------------------------------

    /// Advances ambient life by `dt` around `player`, facing `forward`.
    ///
    /// Hostile input follows the module's documented policy: non-finite
    /// player/forward values fall back to the last finite ones, `dt` is
    /// clamped, and every body ends the step outside the level's colliders
    /// (one that cannot be resolved is removed).
    pub fn update(&mut self, dt: f32, player: Vec3, forward: Vec3) {
        let dt = step_dt(dt);
        if vec3_finite(player) {
            self.last_player = player;
        }
        if vec3_finite(forward) && forward.length_squared() > 1.0e-6 {
            self.last_forward = forward.normalize();
        }
        let player = self.last_player;
        let forward = self.last_forward;

        self.population.update(dt, player, forward);
        self.sim_time += dt;
        self.drain_tally();
        self.update_crossings(dt);
        self.apply_brakes(dt);
        self.react_to_collisions(player);
        RangeFilter::new(
            player,
            forward,
            self.config.despawn_radius,
            self.config.behind_despawn,
        )
        .retain(
            &mut self.population.vehicles,
            |vehicle| vehicle.position,
            &mut self.stats.despawned_behind,
            &mut self.stats.despawned_far,
        );
        RangeFilter::new(
            player,
            forward,
            self.config.despawn_radius,
            self.config.behind_despawn,
        )
        .retain(
            &mut self.population.pedestrians,
            |pedestrian| pedestrian.position,
            &mut self.stats.despawned_behind,
            &mut self.stats.despawned_far,
        );
        self.resolve_collisions();
        self.prune_bookkeeping();
    }

    /// Reacts to a gunshot at `position`: pedestrians inside the gunshot
    /// radius flee it and vehicles slam their brakes. A non-finite position is
    /// ignored (nothing can be measured from it).
    pub fn on_gunshot(&mut self, position: Vec3) {
        if !vec3_finite(position) {
            return;
        }
        self.stats.gunshots = self.stats.gunshots.saturating_add(1);
        let radius_sq = self.config.gunshot_radius * self.config.gunshot_radius;

        let mut panicked = 0u64;
        for pedestrian in &mut self.population.pedestrians {
            if (pedestrian.position - position).length_squared() <= radius_sq {
                pedestrian.trigger_panic(position);
                panicked += 1;
            }
        }

        let mut braked: Vec<u64> = Vec::new();
        for vehicle in &self.population.vehicles {
            if (vehicle.position - position).length_squared() <= radius_sq {
                braked.push(vehicle.id);
            }
        }
        for vehicle in &mut self.population.vehicles {
            if braked.contains(&vehicle.id) {
                vehicle.speed = 0.0;
                vehicle.velocity = Vec3::ZERO;
            }
        }
        for id in &braked {
            self.vehicle_brakes.insert(*id, self.config.brake_seconds);
        }

        self.stats.panicked_pedestrians = self.stats.panicked_pedestrians.saturating_add(panicked);
        self.stats.braked_vehicles = self
            .stats
            .braked_vehicles
            .saturating_add(braked.len() as u64);
    }

    /// Adds the observer's callbacks to the cumulative statistics.
    fn drain_tally(&mut self) {
        let tally = std::mem::take(&mut *self.tally.borrow_mut());
        let stats = &mut self.stats;
        stats.spawned_vehicles = stats
            .spawned_vehicles
            .saturating_add(tally.spawned_vehicles);
        stats.spawned_pedestrians = stats
            .spawned_pedestrians
            .saturating_add(tally.spawned_pedestrians);
        stats.despawned_vehicles = stats
            .despawned_vehicles
            .saturating_add(tally.despawned_vehicles);
        stats.despawned_pedestrians = stats
            .despawned_pedestrians
            .saturating_add(tally.despawned_pedestrians);
        stats.refused_spawns = stats.refused_spawns.saturating_add(tally.refused_spawns);
    }

    /// Steers pedestrians across authored crossings every
    /// [`AmbientConfig::crossing_period`] seconds.
    fn update_crossings(&mut self, dt: f32) {
        if self.crossings.is_empty() {
            self.ped_intents.clear();
            return;
        }
        let live: BTreeSet<u64> = self.population.pedestrians.iter().map(|p| p.id).collect();
        self.ped_intents.retain(|id, _| live.contains(id));

        let crossings = &self.crossings;
        let period = self.config.crossing_period;
        let rng = &mut self.rng;
        let mut started = 0u64;
        for pedestrian in &mut self.population.pedestrians {
            let intent = self
                .ped_intents
                .entry(pedestrian.id)
                .or_insert_with(|| PedIntent {
                    cooldown: initial_crossing_delay(pedestrian.id, period),
                    crossing: None,
                });
            if pedestrian.is_panicked {
                intent.crossing = None;
                continue;
            }
            if intent.cooldown > 0.0 {
                intent.cooldown -= dt;
                continue;
            }
            let index = (rng.next_u64() % crossings.len() as u64) as usize;
            let crossing = crossings[index];
            // Walk to the far side: the endpoint the pedestrian is not on.
            let near_from = (pedestrian.position - crossing.from).length_squared()
                <= (pedestrian.position - crossing.to).length_squared();
            pedestrian.wander_target = if near_from {
                crossing.to
            } else {
                crossing.from
            };
            intent.crossing = Some(index);
            intent.cooldown = period;
            started += 1;
        }
        self.stats.crossings_started = self.stats.crossings_started.saturating_add(started);
    }

    /// Counts down brake timers and holds braked vehicles still.
    fn apply_brakes(&mut self, dt: f32) {
        if self.vehicle_brakes.is_empty() {
            return;
        }
        self.vehicle_brakes.retain(|_, remaining| {
            *remaining -= dt;
            *remaining > 0.0
        });
        for vehicle in &mut self.population.vehicles {
            if self.vehicle_brakes.contains_key(&vehicle.id) {
                vehicle.speed = 0.0;
                vehicle.velocity = Vec3::ZERO;
            }
        }
    }

    /// Brakes vehicles that collide with a pedestrian, another vehicle or the
    /// player, and panics the pedestrian.
    fn react_to_collisions(&mut self, player: Vec3) {
        let radius = self.config.collision_radius;
        let radius_sq = radius * radius;
        let clearance = self.config.player_clearance.max(0.5) + radius;
        let clearance_sq = clearance * clearance;

        let vehicles: Vec<(u64, Vec3)> = self
            .population
            .vehicles
            .iter()
            .map(|vehicle| (vehicle.id, vehicle.position))
            .collect();
        let mut braked: BTreeSet<u64> = BTreeSet::new();
        let mut panicked = 0u64;

        for pedestrian in &mut self.population.pedestrians {
            let hit = vehicles
                .iter()
                .find(|(_, position)| {
                    (pedestrian.position - *position).length_squared() <= radius_sq
                })
                .copied();
            if let Some((id, position)) = hit {
                pedestrian.trigger_panic(position);
                braked.insert(id);
                panicked += 1;
            }
        }

        for (index, (id, position)) in vehicles.iter().enumerate() {
            for (other_id, other) in &vehicles[index + 1..] {
                if (*position - *other).length_squared() <= radius_sq {
                    braked.insert(*id);
                    braked.insert(*other_id);
                }
            }
            if (*position - player).length_squared() <= clearance_sq {
                braked.insert(*id);
            }
        }

        if !braked.is_empty() {
            for vehicle in &mut self.population.vehicles {
                if braked.contains(&vehicle.id) {
                    vehicle.speed = 0.0;
                    vehicle.velocity = Vec3::ZERO;
                }
            }
        }
        self.stats.panicked_pedestrians = self.stats.panicked_pedestrians.saturating_add(panicked);
        self.stats.braked_vehicles = self
            .stats
            .braked_vehicles
            .saturating_add(braked.len() as u64);
        for id in braked {
            self.vehicle_brakes.insert(id, self.config.brake_seconds);
        }
    }

    /// Pushes every body out of the level's solids and removes any that cannot
    /// be resolved.
    fn resolve_collisions(&mut self) {
        let world = &self.collision_world;
        let mut removed: BTreeSet<AmbientEntity> = BTreeSet::new();
        let mut resolved = 0u64;

        for vehicle in &mut self.population.vehicles {
            let before = vehicle.position;
            let after = collision::resolve_spawn(world, before);
            if after != before {
                resolved += 1;
            }
            vehicle.position = after;
            if collision::point_in_solid(world, after) {
                removed.insert(AmbientEntity::Vehicle(vehicle.id));
            }
        }
        for pedestrian in &mut self.population.pedestrians {
            let before = pedestrian.position;
            let after = collision::resolve_spawn(world, before);
            if after != before {
                resolved += 1;
            }
            pedestrian.position = after;
            if collision::point_in_solid(world, after) {
                removed.insert(AmbientEntity::Pedestrian(pedestrian.id));
            }
        }

        if !removed.is_empty() {
            self.population
                .vehicles
                .retain(|vehicle| !removed.contains(&AmbientEntity::Vehicle(vehicle.id)));
            self.population
                .pedestrians
                .retain(|pedestrian| !removed.contains(&AmbientEntity::Pedestrian(pedestrian.id)));
        }
        self.stats.resolved_out_of_colliders = self
            .stats
            .resolved_out_of_colliders
            .saturating_add(resolved);
        self.stats.removed_inside_colliders = self
            .stats
            .removed_inside_colliders
            .saturating_add(removed.len() as u64);
    }

    /// Drops intents and brake timers of bodies that no longer exist.
    fn prune_bookkeeping(&mut self) {
        let vehicle_ids: BTreeSet<u64> = self.population.vehicles.iter().map(|v| v.id).collect();
        self.vehicle_brakes.retain(|id, _| vehicle_ids.contains(id));
        if self.crossings.is_empty() {
            self.ped_intents.clear();
        } else {
            let ped_ids: BTreeSet<u64> = self.population.pedestrians.iter().map(|p| p.id).collect();
            self.ped_intents.retain(|id, _| ped_ids.contains(id));
        }
    }

    // -- presentation -------------------------------------------------------

    /// Every live body as drawable data, vehicles first then pedestrians in
    /// the population's deterministic order.
    pub fn bodies(&self) -> Vec<AmbientBody> {
        let mut out =
            Vec::with_capacity(self.population.vehicles.len() + self.population.pedestrians.len());
        for vehicle in &self.population.vehicles {
            out.push(AmbientBody {
                kind: AmbientKind::Vehicle,
                id: vehicle.id,
                position: vehicle.position,
                yaw: self.vehicle_yaw(vehicle),
                panicked: false,
            });
        }
        for pedestrian in &self.population.pedestrians {
            out.push(AmbientBody {
                kind: AmbientKind::Pedestrian,
                id: pedestrian.id,
                position: pedestrian.position,
                yaw: pedestrian_yaw(pedestrian),
                panicked: pedestrian.is_panicked,
            });
        }
        out
    }

    /// Appends one fallback humanoid per pedestrian and one SUV per vehicle to
    /// `mesh`, ready for the frame's dynamic actor buffer.
    pub fn draw(&self, mesh: &mut MeshBuf) {
        for body in self.bodies() {
            let transform = geom::trs(body.position, body.yaw, Vec3::ONE);
            match body.kind {
                AmbientKind::Pedestrian => {
                    let tint = if body.panicked {
                        Vec4::new(1.0, 0.45, 0.40, 1.0)
                    } else {
                        Vec4::ONE
                    };
                    mesh.append_transformed(&self.ped_template, &transform, tint);
                }
                AmbientKind::Vehicle => {
                    mesh.append_transformed(&self.vehicle_template, &transform, Vec4::ONE);
                }
            }
        }
    }

    /// Heading of a vehicle: motion, then its lane, then +Z.
    fn vehicle_yaw(&self, vehicle: &AmbientVehicle) -> f32 {
        if vehicle.velocity.length_squared() > 1.0e-4 {
            return vehicle.velocity.x.atan2(vehicle.velocity.z);
        }
        if let Some(lane) = self
            .population
            .road_network
            .lanes
            .get(&vehicle.current_lane_id)
        {
            if let (Some(start), Some(end)) = (
                self.population.road_network.nodes.get(&lane.start_node_id),
                self.population.road_network.nodes.get(&lane.end_node_id),
            ) {
                let delta = end.position - start.position;
                if delta.length_squared() > 1.0e-6 {
                    return delta.x.atan2(delta.z);
                }
            }
        }
        0.0
    }
}

/// Heading of a pedestrian: motion, then a deterministic per-id facing.
fn pedestrian_yaw(pedestrian: &AmbientPedestrian) -> f32 {
    if pedestrian.velocity.length_squared() > 1.0e-4 {
        pedestrian.velocity.x.atan2(pedestrian.velocity.z)
    } else {
        ((pedestrian.id as f32) * 0.618).sin() * std::f32::consts::TAU
    }
}

/// Staggered first crossing per pedestrian id, so a crowd does not cross in
/// lockstep.
fn initial_crossing_delay(id: u64, period: f32) -> f32 {
    let fraction = (id % 100) as f32 / 100.0;
    fraction * period.max(0.5)
}

/// A collision-only copy of the level: colliders, terrain and bounds, no
/// geometry. Ambient life resolves against it without cloning the meshes.
fn collision_snapshot(level: &Level) -> Level {
    let mut world = Level::empty();
    world.colliders = level.colliders.clone();
    world.terrain = level.terrain.clone();
    world.bounds_min = level.bounds_min;
    world.bounds_max = level.bounds_max;
    world
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{NavEdge, NavNode};

    const DT: f32 = crate::FIXED_DT;

    fn player() -> Vec3 {
        Vec3::new(0.0, 0.0, -100.0)
    }

    fn forward() -> Vec3 {
        Vec3::new(0.0, 0.0, -1.0)
    }

    fn street_life(level: &Level, config: AmbientConfig) -> AmbientLife {
        AmbientLife::from_level(level, config)
    }

    fn run(life: &mut AmbientLife, steps: usize) {
        for _ in 0..steps {
            life.update(DT, player(), forward());
        }
    }

    fn finite(v: Vec3) -> bool {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
    }

    fn staged_vehicle(id: u64, position: Vec3, lane_id: u32, end_node: u32) -> AmbientVehicle {
        AmbientVehicle {
            id,
            position,
            velocity: Vec3::ZERO,
            speed: 0.0,
            target_speed: 0.0,
            current_lane_id: lane_id,
            target_node_id: end_node,
            model_id: 0,
        }
    }

    fn staged_pedestrian(id: u64, position: Vec3) -> AmbientPedestrian {
        AmbientPedestrian {
            id,
            position,
            velocity: Vec3::ZERO,
            wander_target: position + Vec3::new(5.0, 0.0, 0.0),
            walk_speed: 1.4,
            is_panicked: false,
        }
    }

    #[test]
    fn a_minute_of_headless_simulation_keeps_the_crowd_alive_and_clean() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        for step in 0..3600 {
            life.update(DT, player(), forward());
            for body in life.bodies() {
                assert!(finite(body.position), "step {step}: non-finite {body:?}");
                let distance = (body.position - player()).length();
                assert!(
                    distance <= life.config().despawn_radius + 1.0e-3,
                    "step {step}: {distance} m beyond the despawn radius"
                );
                assert!(
                    !collision::point_in_solid(&level, body.position),
                    "step {step}: {body:?} inside a collider"
                );
            }
        }
        assert!(
            life.pedestrian_count() >= 2,
            "peds alive after a minute: {}",
            life.pedestrian_count()
        );
        assert!(
            life.vehicle_count() >= 2,
            "vehicles alive after a minute: {}",
            life.vehicle_count()
        );

        // Every spawn is either live or accounted for as one despawn.
        let stats = *life.stats();
        let live = (life.pedestrian_count() + life.vehicle_count()) as u64;
        assert_eq!(
            stats.spawned_vehicles + stats.spawned_pedestrians,
            live + stats.despawned_vehicles
                + stats.despawned_pedestrians
                + stats.despawned_behind
                + stats.despawned_far
                + stats.removed_inside_colliders,
            "spawn/despawn accounting: {stats:?}"
        );
    }

    #[test]
    fn vehicles_follow_the_road_graph() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 900);
        assert!(!life.vehicles().is_empty(), "traffic spawned");
        for vehicle in life.vehicles() {
            let lane = life
                .road_network()
                .lanes
                .get(&vehicle.current_lane_id)
                .expect("a live vehicle sits on a known lane");
            let start = life
                .road_network()
                .nodes
                .get(&lane.start_node_id)
                .expect("lane start")
                .position;
            let end = life
                .road_network()
                .nodes
                .get(&lane.end_node_id)
                .expect("lane end")
                .position;
            let segment = end - start;
            let direction = segment.normalize();
            let progress = (vehicle.position - start)
                .dot(&direction)
                .clamp(0.0, segment.length());
            let closest = start + direction * progress;
            let lateral = (vehicle.position - closest).length();
            assert!(
                lateral <= lane.width * 0.5 + 1.5,
                "vehicle {} is {lateral} m off lane {}",
                vehicle.id,
                lane.id
            );
        }
    }

    #[test]
    fn everything_despawns_beyond_the_radius() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 1800);
        let before: Vec<u64> = life.bodies().iter().map(|body| body.id).collect();
        assert!(!before.is_empty(), "there was a crowd");

        let away = player() + Vec3::new(0.0, 0.0, 10_000.0);
        life.update(DT, away, forward());
        // Every body of the old area is gone; the population may already be
        // spawning around the new position, but nothing is beyond the radius.
        for body in life.bodies() {
            assert!(
                !before.contains(&body.id),
                "body {} survived the move",
                body.id
            );
            assert!(
                (body.position - away).length() <= life.config().despawn_radius + 1.0e-3,
                "{body:?} is beyond the despawn radius of the new position"
            );
        }
        let stats = *life.stats();
        assert!(stats.despawned_vehicles + stats.despawned_pedestrians > 0);
    }

    #[test]
    fn behind_despawn_only_applies_beyond_its_radius() {
        let level = Level::procedural();
        let origin = player();

        // Two vehicles staged on one lane, 10 m either side of the player.
        // With a tight behind radius the trailing one is removed; with a wide
        // one both survive.
        let run_case = |behind_despawn: f32| -> Vec<u64> {
            let mut life = street_life(
                &level,
                AmbientConfig {
                    behind_despawn,
                    ..Default::default()
                },
            );
            let lane_id = life
                .road_network()
                .find_nearest_lane(origin)
                .map(|lane| lane.id)
                .expect("a street lane");
            let lane = life
                .road_network()
                .lanes
                .get(&lane_id)
                .expect("lane")
                .clone();
            let start = life
                .road_network()
                .nodes
                .get(&lane.start_node_id)
                .expect("start")
                .position;
            let end = life
                .road_network()
                .nodes
                .get(&lane.end_node_id)
                .expect("end")
                .position;
            let direction = (end - start).normalize();
            let centre = start + direction * ((end - start).length() * 0.5);
            life.population.vehicles.push(staged_vehicle(
                8001,
                centre - direction * 10.0,
                lane_id,
                lane.end_node_id,
            ));
            life.population.vehicles.push(staged_vehicle(
                8002,
                centre + direction * 10.0,
                lane_id,
                lane.end_node_id,
            ));
            life.update(0.0, centre, direction);
            life.vehicles().iter().map(|vehicle| vehicle.id).collect()
        };

        assert_eq!(run_case(5.0), vec![8002], "the trailing vehicle despawns");
        assert_eq!(
            run_case(50.0),
            vec![8001, 8002],
            "nothing despawns inside the behind radius"
        );

        // The classifier itself, pinned at the boundaries.
        let filter = RangeFilter::new(player(), forward(), 100.0, 50.0);
        let behind = player() - forward() * 60.0;
        assert_eq!(filter.classify(behind), RangeVerdict::Behind);
        let just_in_front = player() + forward() * 60.0;
        assert_eq!(filter.classify(just_in_front), RangeVerdict::Keep);
        // Behind but inside the behind radius: kept.
        let near_behind = player() - forward() * 40.0;
        assert_eq!(filter.classify(near_behind), RangeVerdict::Keep);
        // Beyond the despawn radius wins over behind.
        let far_behind = player() - forward() * 120.0;
        assert_eq!(filter.classify(far_behind), RangeVerdict::Far);
    }

    #[test]
    fn a_smoke_run_draws_pedestrians_and_traffic() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 600);

        let bodies = life.bodies();
        assert!(bodies.iter().any(|b| b.kind == AmbientKind::Pedestrian));
        assert!(bodies.iter().any(|b| b.kind == AmbientKind::Vehicle));

        let mut mesh = MeshBuf::new();
        life.draw(&mut mesh);
        assert!(!mesh.is_empty(), "the smoke run rendered nothing");
        assert!(mesh.tri_count() > 0);
        assert!(
            mesh.verts.iter().all(|v| finite(v.position)),
            "rendered geometry must stay finite"
        );
    }

    #[test]
    fn the_same_seed_replays_the_same_street() {
        let level = Level::procedural();
        let mut a = street_life(&level, AmbientConfig::default());
        let mut b = street_life(&level, AmbientConfig::default());
        for step in 0..900 {
            a.update(DT, player(), forward());
            b.update(DT, player(), forward());
            assert_eq!(a.bodies(), b.bodies(), "diverged at step {step}");
        }
    }

    #[test]
    fn hostile_player_input_falls_back_to_the_last_finite_value() {
        let level = Level::procedural();
        let mut a = street_life(&level, AmbientConfig::default());
        let mut b = street_life(&level, AmbientConfig::default());
        run(&mut a, 120);
        run(&mut b, 120);

        // One poisoned frame behaves exactly like a normal one.
        a.update(
            DT,
            Vec3::new(f32::NAN, 0.0, f32::INFINITY),
            Vec3::new(f32::NAN, f32::NAN, f32::NAN),
        );
        b.update(DT, player(), forward());
        assert_eq!(a.bodies(), b.bodies());
        assert_eq!(a.player_origin(), player());

        // A zero forward keeps the last heading instead of normalising to NaN.
        a.update(DT, player(), Vec3::ZERO);
        b.update(DT, player(), forward());
        assert_eq!(a.bodies(), b.bodies());

        // A hostile dt is zero, not a teleport.
        a.update(f32::NAN, player(), forward());
        b.update(0.0, player(), forward());
        assert_eq!(a.bodies(), b.bodies());
    }

    #[test]
    fn a_zero_spawn_radius_is_repaired_to_a_usable_annulus() {
        let level = Level::procedural();
        let config = AmbientConfig {
            spawn_inner_radius: 0.0,
            spawn_outer_radius: 0.0,
            despawn_radius: 0.0,
            ..Default::default()
        };
        let mut life = street_life(&level, config);
        assert_eq!(life.config().spawn_inner_radius, 0.0);
        assert_eq!(life.config().spawn_outer_radius, MIN_SPAWN_RING);
        assert_eq!(life.config().despawn_radius, MIN_SPAWN_RING);
        run(&mut life, 300);
        for body in life.bodies() {
            assert!(
                (body.position - player()).length() <= MIN_SPAWN_RING + 1.0e-3,
                "{body:?} outside the repaired radius"
            );
        }

        // Non-finite radii fall back to the defaults; a negative despawn
        // radius is lifted to cover the annulus.
        let hostile = AmbientConfig {
            spawn_inner_radius: f32::NAN,
            spawn_outer_radius: f32::INFINITY,
            despawn_radius: -5.0,
            ..Default::default()
        };
        let life = street_life(&level, hostile);
        let defaults = AmbientConfig::default();
        assert_eq!(
            life.config().spawn_inner_radius,
            defaults.spawn_inner_radius
        );
        assert_eq!(
            life.config().spawn_outer_radius,
            defaults.spawn_outer_radius
        );
        assert_eq!(life.config().despawn_radius, defaults.spawn_outer_radius);
    }

    #[test]
    fn an_empty_graph_stays_empty() {
        let level = Level::procedural();
        let mut life = AmbientLife::from_graphs(
            &level,
            &NavGraph::default(),
            &NavGraph::default(),
            AmbientConfig::default(),
        );
        run(&mut life, 600);
        assert_eq!(life.vehicle_count(), 0);
        assert_eq!(life.pedestrian_count(), 0);
        assert_eq!(
            life.stats().spawned_vehicles + life.stats().spawned_pedestrians,
            0
        );

        // A district manifest that authors no graphs is equally quiet.
        let district = District::single_sector(level, "street");
        let mut life = AmbientLife::from_district(&district, AmbientConfig::default());
        run(&mut life, 600);
        assert_eq!(life.vehicle_count() + life.pedestrian_count(), 0);
    }

    #[test]
    fn duplicate_graph_ids_follow_the_index_policy() {
        let level = Level::procedural();
        let mut road = NavGraph::default();
        road.nodes.push(NavNode {
            name: "dup".into(),
            pos: Vec3::new(0.0, 0.0, -120.0),
        });
        road.nodes.push(NavNode {
            name: "dup".into(),
            pos: Vec3::new(0.0, 0.0, -80.0),
        });
        road.nodes.push(NavNode {
            name: "end".into(),
            pos: Vec3::new(0.0, 0.0, -200.0),
        });
        // Two edges between the same nodes: two distinct lanes, not one.
        road.edges.push(NavEdge {
            from: 0,
            to: 2,
            width: 8.0,
        });
        road.edges.push(NavEdge {
            from: 0,
            to: 2,
            width: 8.0,
        });

        let life = AmbientLife::from_graphs(
            &level,
            &road,
            &NavGraph::default(),
            AmbientConfig::default(),
        );
        let network = life.road_network();
        assert_eq!(network.lanes.len(), 2, "one lane per edge");
        let lane = network.lanes.get(&0).expect("first lane");
        assert_eq!(lane.start_node_id, 0);
        // The duplicate name did not merge the nodes: index 0 is the first.
        assert_eq!(
            network.nodes.get(&0).expect("node 0").position,
            Vec3::new(0.0, 0.0, -120.0)
        );
        assert_eq!(
            network.nodes.get(&1).expect("node 1").position,
            Vec3::new(0.0, 0.0, -80.0)
        );
    }

    #[test]
    fn gunfire_panics_pedestrians_and_stops_traffic() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 900);
        let ped = life.pedestrians().first().expect("a pedestrian").clone();
        let vehicle = life.vehicles().first().expect("a vehicle").clone();

        life.on_gunshot(ped.position);
        assert!(
            life.pedestrians().iter().any(|p| p.is_panicked),
            "gunfire next to a pedestrian must panic someone"
        );
        assert!(life.stats().panicked_pedestrians >= 1);

        life.on_gunshot(vehicle.position);
        assert!(
            life.stats().braked_vehicles >= 1,
            "gunfire next to a vehicle must brake it"
        );
        life.update(DT, player(), forward());
        if let Some(braked) = life.vehicles().iter().find(|v| v.id == vehicle.id) {
            assert_eq!(braked.speed, 0.0, "a scared vehicle stays stopped");
        }

        // A non-finite shot position is ignored, not measured.
        let shots = life.stats().gunshots;
        life.on_gunshot(Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(life.stats().gunshots, shots);
    }

    #[test]
    fn a_vehicle_over_a_pedestrian_brakes_and_panics() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        let lane_id = life
            .road_network()
            .find_nearest_lane(player())
            .map(|lane| lane.id)
            .expect("a street lane");
        let lane = life
            .road_network()
            .lanes
            .get(&lane_id)
            .expect("lane")
            .clone();
        let start = life
            .road_network()
            .nodes
            .get(&lane.start_node_id)
            .expect("start")
            .position;
        let end = life
            .road_network()
            .nodes
            .get(&lane.end_node_id)
            .expect("end")
            .position;
        let spot = start + (end - start) * 0.5;

        life.population
            .vehicles
            .push(staged_vehicle(7001, spot, lane_id, lane.end_node_id));
        life.population
            .pedestrians
            .push(staged_pedestrian(7002, spot + Vec3::new(0.2, 0.0, 0.0)));

        life.update(0.0, player(), forward());

        let pedestrian = life
            .pedestrians()
            .iter()
            .find(|p| p.id == 7002)
            .expect("the staged pedestrian survives");
        assert!(
            pedestrian.is_panicked,
            "a vehicle on top of a ped panics it"
        );
        assert!(
            life.vehicle_brakes.contains_key(&7001),
            "the colliding vehicle brakes"
        );
    }

    #[test]
    fn pedestrians_use_crossings_between_sidewalks() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        assert!(!life.sidewalks().is_empty(), "the street has sidewalks");
        assert!(
            !life.crossings().is_empty(),
            "opposite sidewalks author crossings"
        );
        run(&mut life, 3600);
        assert!(
            life.stats().crossings_started > 0,
            "pedestrians never considered a crossing: {:?}",
            life.stats()
        );
    }

    #[test]
    fn a_huge_authored_span_is_capped_instead_of_looping_forever() {
        // Pre-fix, 1e30 m requested ~1.7e28 segments: the float-to-usize cast
        // saturates to usize::MAX and the authoring loop never returned.
        assert_eq!(subdivision_steps(1.0e30), (MAX_AUTHORED_LANE_STEPS, true));

        let mut level = Level::empty();
        level.getaway_path = vec![Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0e30)];
        let life = street_life(&level, AmbientConfig::default());
        assert_eq!(
            life.road_network().nodes.len(),
            MAX_AUTHORED_LANE_STEPS + 1,
            "the start node plus one node per capped segment"
        );
        assert_eq!(life.road_network().lanes.len(), MAX_AUTHORED_LANE_STEPS * 2);
        assert_eq!(life.sidewalks().len(), MAX_AUTHORED_LANE_STEPS * 4);
    }

    #[test]
    fn a_normal_authored_span_keeps_its_subdivision() {
        // 150 m at 60 m per lane is three segments, far below the ceiling.
        assert_eq!(subdivision_steps(150.0), (3, false));
        assert_eq!(subdivision_steps(1.0), (1, false));
        // The ceiling itself is not a clamp; one metre past it is.
        let ceiling = MAX_AUTHORED_LANE * MAX_AUTHORED_LANE_STEPS as f32;
        assert_eq!(
            subdivision_steps(ceiling),
            (MAX_AUTHORED_LANE_STEPS, false)
        );
        assert_eq!(
            subdivision_steps(ceiling + 1.0),
            (MAX_AUTHORED_LANE_STEPS, true)
        );

        let mut level = Level::empty();
        level.getaway_path = vec![Vec3::ZERO, Vec3::new(0.0, 0.0, -150.0)];
        let life = street_life(&level, AmbientConfig::default());
        assert_eq!(life.road_network().nodes.len(), 4);
        assert_eq!(life.road_network().lanes.len(), 6);
    }

    #[test]
    fn a_non_finite_authored_span_is_rejected() {
        assert_eq!(subdivision_steps(f32::NAN), (0, false));
        assert_eq!(subdivision_steps(f32::INFINITY), (0, false));

        let mut level = Level::empty();
        level.getaway_path = vec![
            Vec3::ZERO,
            Vec3::new(f32::NAN, 0.0, -100.0),
            Vec3::new(0.0, 0.0, f32::INFINITY),
        ];
        let life = street_life(&level, AmbientConfig::default());
        assert_eq!(life.road_network().nodes.len(), 1, "only the finite start");
        assert_eq!(life.road_network().lanes.len(), 0);
        assert_eq!(life.sidewalks().len(), 0);
    }

    // -- Save restore ------------------------------------------------------

    #[test]
    fn a_snapshot_restores_the_seed_and_clock_bit_exactly() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 600);
        let seed = life.rng_seed();
        let time = life.sim_time();
        assert!(time > 0.0);
        assert_ne!(seed, AmbientConfig::default().seed, "the stream advanced");

        let mut restored = street_life(
            &level,
            AmbientConfig {
                seed: 7,
                ..AmbientConfig::default()
            },
        );
        restored
            .restore(AmbientSnapshot { seed, sim_time: time })
            .expect("a live snapshot restores");

        assert_eq!(restored.rng_seed(), seed);
        assert_eq!(restored.sim_time().to_bits(), time.to_bits());
    }

    #[test]
    fn restoring_the_same_snapshot_replays_the_same_street() {
        let level = Level::procedural();
        let mut source = street_life(&level, AmbientConfig::default());
        run(&mut source, 300);
        let snapshot = AmbientSnapshot {
            seed: source.rng_seed(),
            sim_time: source.sim_time(),
        };

        let mut a = street_life(&level, AmbientConfig::default());
        let mut b = street_life(&level, AmbientConfig::default());
        a.restore(snapshot).expect("a live snapshot restores");
        b.restore(snapshot).expect("a live snapshot restores");
        for step in 0..300 {
            a.update(DT, player(), forward());
            b.update(DT, player(), forward());
            assert_eq!(a.bodies(), b.bodies(), "diverged at step {step}");
        }
    }

    #[test]
    fn a_corrupt_snapshot_changes_nothing() {
        let level = Level::procedural();
        let mut life = street_life(&level, AmbientConfig::default());
        run(&mut life, 120);
        let seed = life.rng_seed();
        let time = life.sim_time();

        for sim_time in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            assert_eq!(
                life.restore(AmbientSnapshot { seed: 99, sim_time }),
                Err(AmbientRestoreError::SimTimeOutOfRange),
                "for sim_time {sim_time}"
            );
            assert_eq!(life.rng_seed(), seed, "a rejection keeps the RNG state");
            assert_eq!(
                life.sim_time().to_bits(),
                time.to_bits(),
                "a rejection keeps the clock"
            );
        }
    }
}
