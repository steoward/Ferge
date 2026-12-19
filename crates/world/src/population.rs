//! Ambient population and traffic simulation.
//!
//! Vehicles follow the directed road graph, keep a lateral lane offset and
//! respect each segment's speed limit. A simple car-following model keeps a
//! minimum bumper gap to the vehicle ahead, and intersection waypoints are
//! arbitrated with a deterministic right-of-way reservation (nearest to the
//! stop line first, vehicle id as tie-break) so two vehicles never occupy the
//! same intersection cell. Pedestrians wander, push away from each other and
//! from vehicles, and prefer a sidewalk when one is in reach.

use std::collections::HashMap;

use ow_math::Vec3;

// ---------------------------------------------------------------------------
// Traffic tuning
// ---------------------------------------------------------------------------

/// Fraction of the lane width a vehicle is offset to the right of the centreline.
const LANE_OFFSET_FRACTION: f32 = 0.25;
/// Lateral correction rate for lane keeping (1/s).
const LANE_KEEP_RATE: f32 = 6.0;
/// Heading interpolation rate for smooth steering (1/s).
const STEER_RATE: f32 = 5.0;
/// Bumper-to-bumper vehicle length used by the following model (m).
const VEHICLE_LENGTH: f32 = 4.4;
/// Minimum bumper gap a follower keeps to its leader (m).
const MIN_GAP: f32 = 2.0;
/// Time headway used to scale the safe following speed (s).
const HEADWAY: f32 = 1.1;
/// Maximum acceleration (m/s^2).
const MAX_ACCEL: f32 = 3.0;
/// Comfortable braking deceleration (m/s^2).
const COMFORT_DECEL: f32 = 5.0;
/// Distance from the lane end at which the next lane is considered.
const CROSS_LOOKAHEAD: f32 = 12.0;
/// Distance from the lane end at which a waypoint counts as reached.
const WAYPOINT_ARRIVE: f32 = 1.5;
/// Distance from an intersection at which right-of-way is requested.
const INTERSECTION_APPROACH: f32 = 16.0;
/// Stop-line distance in front of an intersection node (m).
const INTERSECTION_STOP_OFFSET: f32 = 6.0;
/// Distance past the intersection centre before a reservation is released.
const INTERSECTION_EXIT: f32 = 6.0;
/// Free space required in the downstream lane before entering an intersection.
const INTERSECTION_CLEARANCE: f32 = 14.0;
/// Largest simulation delta fed to one vehicle or pedestrian step (s).
const MAX_STEP_DT: f32 = 0.05;
/// Largest frame delta accepted by the simulation (s); longer frames are clamped.
const MAX_FRAME_DT: f32 = 0.25;

// ---------------------------------------------------------------------------
// Pedestrian tuning
// ---------------------------------------------------------------------------

/// Distance at which pedestrians start pushing each other apart (m).
const PED_SEPARATION_RADIUS: f32 = 2.0;
/// Weight of the pedestrian-pedestrian separation force.
const PED_SEPARATION_WEIGHT: f32 = 1.8;
/// Distance at which pedestrians start avoiding vehicles (m).
const PED_VEHICLE_RADIUS: f32 = 6.0;
/// Weight of the pedestrian-vehicle avoidance force.
const PED_VEHICLE_WEIGHT: f32 = 3.0;
/// Heading interpolation rate for pedestrians (1/s).
const PED_TURN_RATE: f32 = 4.0;
/// Sidewalk offset outside the lane edge (m).
const SIDEWALK_OFFSET: f32 = 0.9;
/// Maximum distance from a road at which a sidewalk is used (m).
const SIDEWALK_ATTRACT_RADIUS: f32 = 10.0;
/// Weight of the sidewalk direction term.
const SIDEWALK_WEIGHT: f32 = 1.2;
/// Weight of the sidewalk position correction term.
const SIDEWALK_STEER: f32 = 0.15;
/// Radius of the deterministic wander ring (m).
const PED_WANDER_RADIUS: f32 = 10.0;
/// Distance at which a wander target counts as reached (m).
const PED_ARRIVE_RADIUS: f32 = 1.5;
/// Minimum centre distance a pedestrian is pushed out to from a vehicle (m).
const PED_VEHICLE_MIN_DISTANCE: f32 = 1.2;
/// Bounded Gauss-Seidel passes over the vehicle set before the escape search.
const PED_VEHICLE_PROJECTION_PASSES: usize = 8;
/// Horizontal directions sampled by the deterministic escape search.
const PED_VEHICLE_ESCAPE_DIRECTIONS: usize = 32;
/// Tolerance for treating a minimum-distance constraint as satisfied (m).
const PED_VEHICLE_PROJECTION_EPSILON: f32 = 1.0e-4;
/// Largest step the triangle-inequality escape takes (m). A centre farther
/// than this is already clear, and the bound keeps the escape point
/// representable when coordinates approach the f32 range.
const PED_VEHICLE_ESCAPE_MAX_STEP: f64 = 1.0e6;
/// Minimum centre distance between a freshly spawned entity and any other
/// entity of the opposite kind (m).
const SPAWN_CLEARANCE: f32 = 1.5;

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

/// Closest point on the segment `start..end` to `point`.
fn closest_point_on_segment(point: Vec3, start: Vec3, end: Vec3) -> Vec3 {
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

/// True when every component of `value` is finite.
fn is_finite(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

/// Sanitises a frame delta: non-finite values become zero and long frames are
/// clamped to [`MAX_FRAME_DT`] so a hitch cannot tunnel through the graph.
fn sanitize_dt(dt: f32) -> f32 {
    if dt.is_finite() {
        dt.clamp(0.0, MAX_FRAME_DT)
    } else {
        0.0
    }
}

/// Horizontal right-hand vector of a travel direction.
fn right_of(direction: Vec3) -> Vec3 {
    Vec3::new(direction.z, 0.0, -direction.x)
}

/// Rotates `current` toward `desired` by at most `max_angle` radians.
///
/// Unlike a linear interpolation this cannot get pinned on the exact opposite
/// heading: the signed angle is wrapped to `(-pi, pi]` and always applied.
fn steer_toward(current: Vec3, desired: Vec3, max_angle: f32) -> Vec3 {
    let current_flat = Vec3::new(current.x, 0.0, current.z);
    let desired_flat = Vec3::new(desired.x, 0.0, desired.z);
    if current_flat.length_squared() < 1.0e-8 {
        return desired.normalize();
    }
    if desired_flat.length_squared() < 1.0e-8 {
        return current_flat.normalize();
    }
    let current_angle = current_flat.z.atan2(current_flat.x);
    let desired_angle = desired_flat.z.atan2(desired_flat.x);
    let delta = (desired_angle - current_angle + std::f32::consts::PI)
        .rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    let angle = current_angle + delta.clamp(-max_angle, max_angle);
    Vec3::new(angle.cos(), 0.0, angle.sin())
}

/// `(start, unit direction, length)` of a lane, or `None` for degenerate or
/// non-finite lanes.
fn lane_frame(network: &RoadNetwork, lane_id: u32) -> Option<(Vec3, Vec3, f32)> {
    let lane = network.lanes.get(&lane_id)?;
    let start = network.nodes.get(&lane.start_node_id)?.position;
    let end = network.nodes.get(&lane.end_node_id)?.position;
    if !is_finite(start) || !is_finite(end) {
        return None;
    }
    let delta = end - start;
    let length = delta.length();
    if !length.is_finite() || length <= 1.0e-3 {
        return None;
    }
    Some((start, delta / length, length))
}

/// Validates one authored sidewalk zone against the road network, following
/// the policy documented on [`AuthoredRoadGraph::convert`].
///
/// Returns the zone clamped to its lane span, or `None` when the lane is
/// missing or degenerate, the span or width is not finite, the width is not
/// positive, or the clamped span is empty. Shared by conversion and
/// [`PopulationManager::set_sidewalks`] so both entry points cannot drift.
fn sanitize_sidewalk_zone(network: &RoadNetwork, zone: &SidewalkZone) -> Option<SidewalkZone> {
    let (_, _, length) = lane_frame(network, zone.lane_id)?;
    let finite = zone.start.is_finite() && zone.end.is_finite() && zone.width.is_finite();
    let start = zone.start.max(0.0);
    let end = zone.end.min(length);
    if !finite || zone.width <= 0.0 || zone.end <= zone.start || end <= start {
        return None;
    }
    Some(SidewalkZone {
        id: zone.id,
        lane_id: zone.lane_id,
        side: zone.side,
        start,
        end,
        width: zone.width,
    })
}

/// Deterministic lane choice at a waypoint: rotate through the outgoing lanes
/// (avoiding a U-turn when possible) and skip degenerate lanes.
fn choose_next_lane(network: &RoadNetwork, current_lane_id: u32) -> Option<u32> {
    let lane = network.lanes.get(&current_lane_id)?;
    let node = network.nodes.get(&lane.end_node_id)?;

    // Trust the node registry, but also scan lanes directly so a lane added
    // before its start node is still reachable.
    let mut candidates = node.connected_lane_ids.clone();
    for other in network.lanes.values() {
        if other.start_node_id == node.id {
            candidates.push(other.id);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();

    let mut fallback = None;
    let mut forward = Vec::new();
    for id in candidates {
        if lane_frame(network, id).is_none() {
            continue;
        }
        let Some(next) = network.lanes.get(&id) else {
            continue;
        };
        // A stale registry entry (lane re-added under another start node, or
        // a direct `lanes` insertion) must never be followed from this node.
        if next.start_node_id != node.id {
            continue;
        }
        if next.end_node_id != lane.start_node_id {
            forward.push(id);
        } else {
            fallback = Some(id);
        }
    }
    if forward.is_empty() {
        fallback
    } else {
        // Rotate by lane id so different approaches pick different exits.
        Some(forward[(current_lane_id as usize) % forward.len()])
    }
}

/// Deterministic unit vector used to break exact overlaps between entities.
///
/// The `index` term exists so a caller can offset one entity's escape from
/// another's. Every current call site passes `0`: the escape direction must then
/// depend on the entity id alone, because `index` is a *position in a `Vec`* and
/// feeding it an entity's neighbour index would make the result depend on
/// iteration order rather than on the pair (QA-population F11).
fn deterministic_escape(id: u64, index: usize) -> Vec3 {
    let angle = (id as f32 * 0.618 + index as f32 * 1.37).sin() * std::f32::consts::TAU;
    Vec3::new(angle.cos(), 0.0, angle.sin())
}

/// Deterministic wander bearing that changes as the pedestrian moves.
fn wander_angle(id: u64, position: Vec3) -> f32 {
    let mut hash = id.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for component in [position.x, position.y, position.z] {
        hash ^= (component.to_bits() as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        hash = hash.rotate_left(27);
    }
    (hash % 62_832) as f32 / 10_000.0
}

/// Distance-based eviction: drops the farthest items until `max` remain and
/// returns the dropped items so callers can report them.
fn evict_farthest<T>(
    items: &mut Vec<T>,
    max: usize,
    origin: Vec3,
    position: impl Fn(&T) -> Vec3,
) -> Vec<T> {
    let mut removed = Vec::new();
    while items.len() > max {
        let mut farthest = 0;
        let mut farthest_dist = f32::NEG_INFINITY;
        for (index, item) in items.iter().enumerate() {
            let dist = (position(item) - origin).length_squared();
            if dist > farthest_dist {
                farthest_dist = dist;
                farthest = index;
            }
        }
        removed.push(items.swap_remove(farthest));
    }
    removed
}

// ---------------------------------------------------------------------------
// Road network
// ---------------------------------------------------------------------------

/// A node along a road network representing an intersection or curve waypoint.
#[derive(Debug, Clone)]
pub struct RoadNode {
    pub id: u32,
    pub position: Vec3,
    pub is_intersection: bool,
    pub connected_lane_ids: Vec<u32>,
}

/// A directed traffic lane connecting two road nodes.
#[derive(Debug, Clone)]
pub struct RoadLane {
    pub id: u32,
    pub start_node_id: u32,
    pub end_node_id: u32,
    pub speed_limit_kmh: f32,
    pub width: f32,
}

impl RoadLane {
    /// Lateral offset of a vehicle keeping right within this lane.
    pub fn lane_offset(&self) -> f32 {
        if self.width.is_finite() {
            self.width.max(0.0) * LANE_OFFSET_FRACTION
        } else {
            0.0
        }
    }

    /// Speed limit converted to metres per second.
    pub fn speed_limit_mps(&self) -> f32 {
        if self.speed_limit_kmh.is_finite() {
            self.speed_limit_kmh.max(0.0) / 3.6
        } else {
            0.0
        }
    }
}

/// Road graph network defining vehicle path topology.
#[derive(Debug, Clone, Default)]
pub struct RoadNetwork {
    pub nodes: HashMap<u32, RoadNode>,
    pub lanes: HashMap<u32, RoadLane>,
}

impl RoadNetwork {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_node(&mut self, id: u32, position: Vec3, is_intersection: bool) {
        if !is_finite(position) {
            // Never corrupt an existing node with NaN geometry.
            if let Some(node) = self.nodes.get_mut(&id) {
                node.is_intersection = is_intersection;
            }
            return;
        }
        match self.nodes.get_mut(&id) {
            // Preserve lane registrations when a node is re-added.
            Some(node) => {
                node.position = position;
                node.is_intersection = is_intersection;
            }
            None => {
                self.nodes.insert(
                    id,
                    RoadNode {
                        id,
                        position,
                        is_intersection,
                        connected_lane_ids: Vec::new(),
                    },
                );
            }
        }
    }

    pub fn add_lane(&mut self, id: u32, start_node: u32, end_node: u32, speed_limit_kmh: f32) {
        let speed_limit_kmh = if speed_limit_kmh.is_finite() {
            speed_limit_kmh.max(0.0)
        } else {
            0.0
        };
        // Re-adding an id under a different start node must not leave the old
        // node advertising a lane that no longer leaves it (a vehicle would
        // follow the registration and teleport across the map).
        let previous_start = self.lanes.get(&id).map(|lane| lane.start_node_id);
        if let Some(previous_start) = previous_start {
            if previous_start != start_node {
                if let Some(node) = self.nodes.get_mut(&previous_start) {
                    node.connected_lane_ids.retain(|lane_id| *lane_id != id);
                }
            }
        }
        self.lanes.insert(
            id,
            RoadLane {
                id,
                start_node_id: start_node,
                end_node_id: end_node,
                speed_limit_kmh,
                width: 3.5,
            },
        );
        if let Some(node) = self.nodes.get_mut(&start_node) {
            if !node.connected_lane_ids.contains(&id) {
                node.connected_lane_ids.push(id);
            }
        }
    }

    /// Finds the closest road lane to a given point in space.
    ///
    /// Ties are broken by lane id so the result does not depend on the
    /// iteration order of the internal `HashMap`. Degenerate lanes are skipped
    /// and a non-finite query returns `None`.
    pub fn find_nearest_lane(&self, point: Vec3) -> Option<&RoadLane> {
        if !is_finite(point) {
            return None;
        }
        let mut best: Option<(f32, u32)> = None;
        for lane in self.lanes.values() {
            if let (Some(start), Some(end)) = (
                self.nodes.get(&lane.start_node_id),
                self.nodes.get(&lane.end_node_id),
            ) {
                if !is_finite(start.position) || !is_finite(end.position) {
                    continue;
                }
                let segment = end.position - start.position;
                if !segment.length_squared().is_finite() || segment.length_squared() <= 1.0e-6 {
                    continue;
                }
                let closest = closest_point_on_segment(point, start.position, end.position);
                let dist_sq = (closest - point).length_squared();
                if !dist_sq.is_finite() {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((best_dist, best_id)) => {
                        dist_sq < best_dist || (dist_sq == best_dist && lane.id < best_id)
                    }
                };
                if better {
                    best = Some((dist_sq, lane.id));
                }
            }
        }
        best.and_then(|(_, id)| self.lanes.get(&id))
    }
}

// ---------------------------------------------------------------------------
// Authored road data
// ---------------------------------------------------------------------------

/// Fallback lane width when the authored width is not positive and finite (m).
const DEFAULT_LANE_WIDTH: f32 = 3.5;
/// Lanes shorter than this are rejected as zero-length (m).
const MIN_LANE_LENGTH: f32 = 1.0e-3;

/// An authored road node: an intersection, a curve waypoint or a lane endpoint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuthoredRoadNode {
    /// Stable node id, shared with lanes that reference it.
    pub id: u32,
    /// World position of the node.
    pub position: Vec3,
    /// Whether vehicles must take right-of-way to drive through this node.
    pub is_intersection: bool,
}

/// An authored directed traffic lane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AuthoredRoadLane {
    /// Stable lane id.
    pub id: u32,
    /// Node traffic enters from.
    pub start_node: u32,
    /// Node traffic leaves toward.
    pub end_node: u32,
    /// Posted limit in km/h; non-finite or negative values are clamped to 0.
    pub speed_limit_kmh: f32,
    /// Lane width in metres; non-positive or non-finite values fall back to
    /// the default 3.5 m width.
    pub width: f32,
}

/// Which side of its lane a sidewalk zone runs along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidewalkSide {
    /// Left of the direction of travel.
    Left,
    /// Right of the direction of travel.
    Right,
}

/// An authored walkable strip beside a lane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SidewalkZone {
    /// Stable zone id, used to break ties between overlapping zones.
    pub id: u32,
    /// Lane the strip follows.
    pub lane_id: u32,
    /// Side of the lane the strip sits on.
    pub side: SidewalkSide,
    /// Start distance along the lane (m).
    pub start: f32,
    /// End distance along the lane (m).
    pub end: f32,
    /// Walkable width (m).
    pub width: f32,
}

/// Authored road and sidewalk data, ready to convert into a [`RoadNetwork`].
#[derive(Debug, Clone, Default)]
pub struct AuthoredRoadGraph {
    /// Road nodes in authored order.
    pub nodes: Vec<AuthoredRoadNode>,
    /// Directed lanes in authored order.
    pub lanes: Vec<AuthoredRoadLane>,
    /// Sidewalk zones in authored order.
    pub sidewalks: Vec<SidewalkZone>,
}

/// What conversion did with the authored records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoadConversionReport {
    /// Node definitions that reused an existing id and were merged.
    pub merged_nodes: usize,
    /// Node definitions rejected because they had no finite position and no
    /// earlier node under that id.
    pub rejected_nodes: usize,
    /// Lanes rejected for a missing endpoint or zero length.
    pub rejected_lanes: usize,
    /// Lanes whose speed limit was non-finite or negative and became 0 km/h.
    pub clamped_speed_limits: usize,
    /// Sidewalk zones rejected for a missing lane, bad span or bad width.
    pub rejected_sidewalks: usize,
}

/// Conversion output: the traffic network, the accepted sidewalk zones and a
/// report of what was merged or rejected.
#[derive(Debug, Clone, Default)]
pub struct ConvertedRoadGraph {
    /// The traffic network built from the authored nodes and lanes.
    pub network: RoadNetwork,
    /// Sidewalk zones that survived validation, clamped to their lane span.
    pub sidewalks: Vec<SidewalkZone>,
    /// Counts describing how hostile or duplicate records were handled.
    pub report: RoadConversionReport,
}

/// What [`PopulationManager::set_sidewalks`] did with the supplied zones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SidewalkZoneReport {
    /// Zones stored after validation and clamping.
    pub accepted: usize,
    /// Zones rejected for a missing lane, bad span or bad width.
    pub rejected: usize,
}

impl AuthoredRoadGraph {
    /// Converts the authored graph into a [`RoadNetwork`].
    ///
    /// Hostile input follows one documented policy:
    ///
    /// - **Duplicate node ids** are merged exactly like
    ///   [`RoadNetwork::add_node`]: the last finite position wins, earlier
    ///   lane registrations are preserved, and a non-finite position only
    ///   updates the intersection flag. A node definition with no finite
    ///   position and no earlier node under that id is rejected.
    /// - **Zero-length lanes** (same endpoint node, or endpoints closer than
    ///   1 mm) are rejected, as are lanes with a missing endpoint. Rejected
    ///   lanes are never inserted.
    /// - **Non-finite or negative speed limits** become 0 km/h: the lane stays
    ///   in the graph but is closed to traffic.
    /// - **Non-positive or non-finite lane widths** fall back to the default
    ///   3.5 m width.
    /// - **Sidewalk zones** are kept only when their lane was accepted, their
    ///   span is finite and ordered, and their width is positive and finite.
    ///   Kept zones are clamped to the lane span.
    /// - **Duplicate lane ids** follow [`RoadNetwork::add_lane`]: the last
    ///   definition wins.
    pub fn convert(&self) -> ConvertedRoadGraph {
        let mut network = RoadNetwork::new();
        let mut report = RoadConversionReport::default();

        for node in &self.nodes {
            let exists = network.nodes.contains_key(&node.id);
            if !is_finite(node.position) {
                if exists {
                    // Keep the old geometry but honour the flag, exactly like
                    // `add_node` does for a non-finite re-add.
                    network.add_node(node.id, node.position, node.is_intersection);
                    report.merged_nodes += 1;
                } else {
                    report.rejected_nodes += 1;
                }
                continue;
            }
            if exists {
                report.merged_nodes += 1;
            }
            network.add_node(node.id, node.position, node.is_intersection);
        }

        for lane in &self.lanes {
            let length = match (
                network.nodes.get(&lane.start_node),
                network.nodes.get(&lane.end_node),
            ) {
                (Some(start), Some(end)) => (end.position - start.position).length(),
                _ => 0.0,
            };
            if !length.is_finite() || length < MIN_LANE_LENGTH {
                report.rejected_lanes += 1;
                continue;
            }
            let speed_limit_kmh = if lane.speed_limit_kmh.is_finite() && lane.speed_limit_kmh >= 0.0
            {
                lane.speed_limit_kmh
            } else {
                report.clamped_speed_limits += 1;
                0.0
            };
            network.add_lane(lane.id, lane.start_node, lane.end_node, speed_limit_kmh);
            if let Some(added) = network.lanes.get_mut(&lane.id) {
                added.width = if lane.width.is_finite() && lane.width > 0.0 {
                    lane.width
                } else {
                    DEFAULT_LANE_WIDTH
                };
            }
        }

        let mut sidewalks = Vec::new();
        for zone in &self.sidewalks {
            match sanitize_sidewalk_zone(&network, zone) {
                Some(zone) => sidewalks.push(zone),
                None => report.rejected_sidewalks += 1,
            }
        }

        ConvertedRoadGraph {
            network,
            sidewalks,
            report,
        }
    }
}

// ---------------------------------------------------------------------------
// Vehicles
// ---------------------------------------------------------------------------

/// Following information about the nearest vehicle ahead.
#[derive(Debug, Clone, Copy)]
struct LeaderInfo {
    /// Bumper-to-bumper gap in metres (may be negative when overlapping).
    gap: f32,
    /// Speed of the leader in m/s.
    speed: f32,
}

/// Traffic ahead of a vehicle: the nearest leader overall plus the nearest
/// vehicle in the lane just past the waypoint.
#[derive(Debug, Clone, Copy, Default)]
struct TrafficAhead {
    leader: Option<LeaderInfo>,
    next_lane: Option<LeaderInfo>,
}

impl TrafficAhead {
    fn consider(&mut self, gap: f32, speed: f32, next_lane: bool) {
        let info = LeaderInfo { gap, speed };
        self.leader = Some(match self.leader {
            Some(current) if current.gap <= gap => current,
            _ => info,
        });
        if next_lane {
            self.next_lane = Some(match self.next_lane {
                Some(current) if current.gap <= gap => current,
                _ => info,
            });
        }
    }
}

/// An ambient AI vehicle driving in traffic.
#[derive(Debug, Clone)]
pub struct AmbientVehicle {
    pub id: u64,
    pub position: Vec3,
    pub velocity: Vec3,
    pub speed: f32,
    pub target_speed: f32,
    pub current_lane_id: u32,
    pub target_node_id: u32,
    pub model_id: u32,
}

impl AmbientVehicle {
    /// Advances along the road graph without considering other traffic.
    pub fn update(&mut self, dt: f32, road_network: &RoadNetwork) {
        let dt = sanitize_dt(dt);
        if dt <= 0.0 {
            return;
        }
        let substeps = (dt / MAX_STEP_DT).ceil().max(1.0) as usize;
        let sub_dt = dt / substeps as f32;
        for _ in 0..substeps {
            self.step(sub_dt, road_network, TrafficAhead::default(), true);
        }
    }

    /// Moves a vehicle that sits on a degenerate lane onto the next valid lane.
    ///
    /// Recovery is still entering traffic: it keeps the following gap to the
    /// next lane's leader and does not enter an intersection approach without
    /// right-of-way, instead of teleporting through both.
    fn recover_from_degenerate_lane(
        &mut self,
        network: &RoadNetwork,
        next_lane_leader: Option<LeaderInfo>,
        may_enter: bool,
    ) {
        let Some(next_id) = choose_next_lane(network, self.current_lane_id) else {
            self.speed = 0.0;
            self.velocity = Vec3::ZERO;
            return;
        };
        let Some((start, direction, _)) = lane_frame(network, next_id) else {
            return;
        };
        let Some(next_lane) = network.lanes.get(&next_id) else {
            return;
        };
        if let Some(leader) = next_lane_leader {
            if leader.gap < MIN_GAP {
                self.speed = 0.0;
                return;
            }
        }
        if !may_enter
            && network
                .nodes
                .get(&next_lane.start_node_id)
                .is_some_and(|node| node.is_intersection)
        {
            self.speed = 0.0;
            return;
        }
        self.current_lane_id = next_id;
        self.target_node_id = next_lane.end_node_id;
        self.position = start + direction * 0.05 + right_of(direction) * next_lane.lane_offset();
        self.speed = self.speed.min(next_lane.speed_limit_mps());
        self.velocity = direction * self.speed;
    }

    /// One simulation step with optional traffic ahead and right-of-way gating.
    fn step(
        &mut self,
        dt: f32,
        road_network: &RoadNetwork,
        traffic: TrafficAhead,
        may_enter: bool,
    ) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_STEP_DT)
        } else {
            0.0
        };
        if dt <= 0.0 {
            return;
        }

        let Some((start, direction, length)) = lane_frame(road_network, self.current_lane_id)
        else {
            self.recover_from_degenerate_lane(road_network, traffic.next_lane, may_enter);
            return;
        };
        let Some(lane) = road_network.lanes.get(&self.current_lane_id) else {
            return;
        };

        let right = right_of(direction);
        let target_offset = lane.lane_offset();
        let progress = (self.position - start).dot(&direction).clamp(0.0, length);
        let distance_to_end = length - progress;

        let speed_limit = lane.speed_limit_mps();
        self.target_speed = speed_limit;
        let mut target_speed = speed_limit;

        let next_lane_id = choose_next_lane(road_network, self.current_lane_id);

        // Slow down for sharp turns at the waypoint.
        if distance_to_end < CROSS_LOOKAHEAD {
            if let Some(next_id) = next_lane_id {
                if let Some((_, next_dir, _)) = lane_frame(road_network, next_id) {
                    if direction.dot(&next_dir) < 0.85 {
                        target_speed = target_speed.min((speed_limit * 0.55).max(3.0));
                    }
                }
            }
        }

        // A vehicle without right-of-way must stop before the intersection box.
        let at_intersection = road_network
            .nodes
            .get(&lane.end_node_id)
            .is_some_and(|node| node.is_intersection);
        let waiting = at_intersection && !may_enter;
        if waiting && distance_to_end < INTERSECTION_APPROACH {
            target_speed = 0.0;
        }

        // Car following: brake for the leader relative to its own speed.
        if let Some(leader) = traffic.leader {
            let free = (leader.gap - MIN_GAP).max(0.0);
            let leader_speed = leader.speed.max(0.0);
            let braking_speed = (leader_speed * leader_speed + 2.0 * COMFORT_DECEL * free).sqrt();
            let following_speed = leader_speed + free / HEADWAY;
            target_speed = target_speed.min(braking_speed).min(following_speed);
        }
        target_speed = if target_speed.is_finite() {
            target_speed.max(0.0)
        } else {
            0.0
        };

        let delta_v = target_speed - self.speed;
        let rate = if delta_v >= 0.0 {
            MAX_ACCEL
        } else {
            COMFORT_DECEL
        };
        self.speed = (self.speed + delta_v.clamp(-rate * dt, rate * dt)).max(0.0);
        if !self.speed.is_finite() {
            self.speed = 0.0;
        }

        // Smooth steering toward a look-ahead point on the lane.
        let stop_line = (length - INTERSECTION_STOP_OFFSET).max(0.0);
        // Never move backwards to reach the stop line: a vehicle already past
        // it simply stops where it is.
        let hard_limit = if waiting {
            stop_line.max(progress)
        } else {
            length
        };
        let max_lookahead = (hard_limit - progress + 2.0).max(1.0);
        let lookahead = (5.0 + self.speed * 0.6).clamp(1.0, max_lookahead);
        let aim_progress = (progress + lookahead).min(hard_limit);
        let aim = start + direction * aim_progress + right * target_offset;
        let to_aim = aim - self.position;
        let desired_heading = if to_aim.length_squared() > 1.0e-6 {
            to_aim.normalize()
        } else {
            direction
        };
        let current_heading = if self.velocity.length_squared() > 1.0e-2 {
            self.velocity.normalize()
        } else {
            direction
        };
        let heading = steer_toward(current_heading, desired_heading, STEER_RATE * dt);

        let new_position = self.position + heading * (self.speed * dt);
        let mut new_progress = (new_position - start).dot(&direction);
        if !new_progress.is_finite() {
            new_progress = progress;
        }
        new_progress = new_progress.clamp(0.0, length);

        // Hard stop at the stop line without right-of-way.
        if new_progress > hard_limit {
            new_progress = hard_limit;
            self.speed = 0.0;
        }

        // Hard gap clamp: never pass through the leader.
        if let Some(leader) = traffic.leader {
            let max_progress = progress + (leader.gap - MIN_GAP).max(0.0);
            if new_progress > max_progress {
                new_progress = max_progress.max(progress.min(length));
                self.speed = self.speed.min(leader.speed.max(0.0));
            }
        }

        // Keep to the lane offset with a gentle lateral correction.
        let lateral = (new_position - start).dot(&right);
        let lateral = if lateral.is_finite() {
            lateral
        } else {
            target_offset
        };
        let corrected_lateral =
            lateral + (target_offset - lateral) * (LANE_KEEP_RATE * dt).clamp(0.0, 1.0);
        self.position = start + direction * new_progress + right * corrected_lateral;
        self.position.y = start.y + direction.y * new_progress;
        self.velocity = heading * self.speed;

        // Waypoint transition, gated on the next lane's leader.
        if new_progress >= length - WAYPOINT_ARRIVE && may_enter {
            self.try_transition(
                road_network,
                traffic.next_lane,
                next_lane_id,
                length,
                distance_to_end,
                new_progress,
            );
        }
    }

    /// Carries the longitudinal overshoot into the next lane, but only when the
    /// placement keeps a minimum gap to that lane's leader.
    fn try_transition(
        &mut self,
        network: &RoadNetwork,
        next_lane_leader: Option<LeaderInfo>,
        next_lane_id: Option<u32>,
        length: f32,
        distance_to_end: f32,
        new_progress: f32,
    ) {
        let Some(next_id) = next_lane_id else {
            // True dead end: stop. The manager recycles stranded vehicles.
            self.speed = 0.0;
            self.velocity = Vec3::ZERO;
            return;
        };
        let Some((next_start, next_dir, next_len)) = lane_frame(network, next_id) else {
            self.speed = 0.0;
            self.velocity = Vec3::ZERO;
            return;
        };

        let overshoot = (new_progress - (length - WAYPOINT_ARRIVE)).max(0.0);
        let placed = overshoot.clamp(0.0, (next_len - 0.05).max(0.0));

        if let Some(leader) = next_lane_leader {
            let gap_after = leader.gap - distance_to_end - placed;
            if gap_after < MIN_GAP {
                // Hold at the end of the current lane until the next one clears.
                self.speed = 0.0;
                return;
            }
        }

        let Some(next_lane) = network.lanes.get(&next_id) else {
            return;
        };
        self.current_lane_id = next_id;
        self.target_node_id = next_lane.end_node_id;
        self.position =
            next_start + next_dir * placed + right_of(next_dir) * next_lane.lane_offset();
        self.position.y = next_start.y + next_dir.y * placed;
        self.speed = self.speed.min(next_lane.speed_limit_mps());
        // Reset the heading onto the new lane so a 180-degree turn cannot pin us.
        self.velocity = next_dir * self.speed;
    }
}

/// Nearest vehicle ahead of `index`, including one just past the waypoint in
/// the next lane when close to the end of the current lane.
fn leader_for(vehicles: &[AmbientVehicle], network: &RoadNetwork, index: usize) -> TrafficAhead {
    let mut traffic = TrafficAhead::default();
    let me = &vehicles[index];
    let Some((start, direction, length)) = lane_frame(network, me.current_lane_id) else {
        // A degenerate lane has no geometry to measure progress on, but the
        // recovery path still needs the next lane's leader so it cannot
        // teleport into occupied space.
        if let Some(next_lane_id) = choose_next_lane(network, me.current_lane_id) {
            if let Some((next_start, next_dir, _)) = lane_frame(network, next_lane_id) {
                for (other_index, other) in vehicles.iter().enumerate() {
                    if other_index == index || other.current_lane_id != next_lane_id {
                        continue;
                    }
                    let progress = (other.position - next_start).dot(&next_dir);
                    traffic.consider(progress - VEHICLE_LENGTH, other.speed, true);
                }
            }
        }
        return traffic;
    };
    let my_progress = (me.position - start).dot(&direction).clamp(0.0, length);

    for (other_index, other) in vehicles.iter().enumerate() {
        if other_index == index || other.current_lane_id != me.current_lane_id {
            continue;
        }
        let progress = (other.position - start).dot(&direction);
        if progress <= my_progress {
            continue;
        }
        traffic.consider(progress - my_progress - VEHICLE_LENGTH, other.speed, false);
    }

    let distance_to_end = length - my_progress;
    if distance_to_end < CROSS_LOOKAHEAD {
        if let Some(next_lane_id) = choose_next_lane(network, me.current_lane_id) {
            if let Some((next_start, next_dir, _)) = lane_frame(network, next_lane_id) {
                for (other_index, other) in vehicles.iter().enumerate() {
                    if other_index == index || other.current_lane_id != next_lane_id {
                        continue;
                    }
                    let progress = (other.position - next_start).dot(&next_dir);
                    if progress >= CROSS_LOOKAHEAD {
                        continue;
                    }
                    traffic.consider(
                        distance_to_end + progress - VEHICLE_LENGTH,
                        other.speed,
                        true,
                    );
                }
            }
        }
    }

    traffic
}

// ---------------------------------------------------------------------------
// Pedestrians
// ---------------------------------------------------------------------------

/// A nearby sidewalk the pedestrian can walk along.
#[derive(Debug, Clone, Copy)]
struct SidewalkHint {
    point: Vec3,
    direction: Vec3,
}

/// An ambient pedestrian walking along sidewalks or public zones.
#[derive(Debug, Clone)]
pub struct AmbientPedestrian {
    pub id: u64,
    pub position: Vec3,
    pub velocity: Vec3,
    pub wander_target: Vec3,
    pub walk_speed: f32,
    pub is_panicked: bool,
}

impl AmbientPedestrian {
    /// Advances the pedestrian with a plain wander behaviour.
    pub fn update(&mut self, dt: f32) {
        self.step(dt, &[], 0, &[], None);
    }

    /// Wander plus separation from other pedestrians and vehicles, with an
    /// optional sidewalk to follow.
    fn step(
        &mut self,
        dt: f32,
        neighbors: &[(Vec3, u64)],
        self_index: usize,
        vehicles: &[(Vec3, Vec3)],
        sidewalk: Option<SidewalkHint>,
    ) {
        let dt = sanitize_dt(dt);
        if dt <= 0.0 {
            return;
        }

        let to_target = self.wander_target - self.position;
        if !is_finite(self.wander_target) || to_target.length() < PED_ARRIVE_RADIUS {
            let angle = wander_angle(self.id, self.position);
            self.wander_target = self.position
                + Vec3::new(
                    angle.cos() * PED_WANDER_RADIUS,
                    0.0,
                    angle.sin() * PED_WANDER_RADIUS,
                );
        }

        let to_target = self.wander_target - self.position;
        let wander_dir = to_target.normalize();
        let mut desired = wander_dir;

        // Separation from other pedestrians. The perpendicular sidestep keeps
        // head-on pairs from sliding straight through each other.
        for (index, (other, other_id)) in neighbors.iter().enumerate() {
            if index == self_index {
                continue;
            }
            let mut away = self.position - *other;
            let distance = away.length();
            if distance > 1.0e-2 {
                away = away / distance;
            } else {
                // Antisymmetric escape: the two sides of a pair get opposite
                // directions regardless of Vec order.
                let low = self.id.min(*other_id);
                let high = self.id.max(*other_id);
                let angle = (low as f32 * 0.618 + high as f32 * 1.37).sin() * std::f32::consts::TAU;
                let base = Vec3::new(angle.cos(), 0.0, angle.sin());
                away = if self.id < *other_id { base } else { -base };
            }
            if distance < PED_SEPARATION_RADIUS {
                let strength = (PED_SEPARATION_RADIUS - distance) / PED_SEPARATION_RADIUS;
                let sidestep = right_of(wander_dir) * 0.75;
                let escape = (away + sidestep).normalize();
                desired += escape * (strength * PED_SEPARATION_WEIGHT);
            }
        }

        // Stronger avoidance of vehicles, using the vehicle heading so a ped
        // directly in front steps aside instead of being run over.
        for (vehicle_pos, vehicle_heading) in vehicles {
            let to_ped = self.position - *vehicle_pos;
            let distance = to_ped.length();
            if distance >= PED_VEHICLE_RADIUS {
                continue;
            }
            let heading = if vehicle_heading.length_squared() > 1.0e-6 {
                vehicle_heading.normalize()
            } else {
                Vec3::FORWARD
            };
            let right = right_of(heading);
            let lateral = to_ped.dot(&right);
            let side = if lateral.abs() > 0.3 {
                lateral.signum()
            } else if self.id.is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            let mut escape = right * side + heading * 0.25;
            if distance > 1.0e-3 {
                escape += (to_ped / distance) * 0.5;
            }
            let escape = if escape.length_squared() > 1.0e-6 {
                escape.normalize()
            } else {
                deterministic_escape(self.id, 0)
            };
            let strength = (PED_VEHICLE_RADIUS - distance) / PED_VEHICLE_RADIUS;
            desired += escape * (strength * PED_VEHICLE_WEIGHT);
        }

        // Prefer walking on the sidewalk when one is available.
        if let Some(hint) = sidewalk {
            desired = desired
                + (hint.point - self.position) * SIDEWALK_STEER
                + hint.direction * SIDEWALK_WEIGHT;
        }

        let desired = if desired.length_squared() > 1.0e-6 {
            desired.normalize()
        } else {
            wander_dir
        };
        let heading = if self.velocity.length_squared() > 1.0e-4 {
            self.velocity.normalize()
        } else {
            desired
        };
        let heading = steer_toward(heading, desired, PED_TURN_RATE * dt);

        let speed = if self.is_panicked {
            self.walk_speed * 3.0
        } else {
            self.walk_speed
        };
        let speed = if speed.is_finite() {
            speed.max(0.0)
        } else {
            0.0
        };
        self.velocity = heading * speed;
        self.position += self.velocity * dt;
    }

    pub fn trigger_panic(&mut self, threat_source: Vec3) {
        self.is_panicked = true;
        let mut away = self.position - threat_source;
        if !is_finite(away) || away.length_squared() < 1.0e-6 {
            away = deterministic_escape(self.id, 0);
        }
        self.wander_target = self.position + away.normalize() * 30.0;
    }
}

/// Sidewalk hint that prefers an authored [`SidewalkZone`] covering the
/// pedestrian's lane position, falling back to the lane edge otherwise.
///
/// Zones are matched by nearest distance to the pedestrian and ties are broken
/// by zone id, so the result does not depend on the order zones were authored.
fn sidewalk_hint_with_zones(
    network: &RoadNetwork,
    zones: &[SidewalkZone],
    position: Vec3,
    target: Vec3,
) -> Option<SidewalkHint> {
    if !is_finite(position) {
        return None;
    }
    let lane = network.find_nearest_lane(position)?;
    let (start, direction, length) = lane_frame(network, lane.id)?;
    let progress = (position - start).dot(&direction).clamp(0.0, length);
    let centre = start + direction * progress;
    if (centre - position).length() > SIDEWALK_ATTRACT_RADIUS {
        return None;
    }
    let right = right_of(direction);

    // Scale the directional pull by alignment instead of a bang-bang sign:
    // a perpendicular target no longer flips the direction every frame.
    let to_target = target - position;
    let alignment = if is_finite(target) && to_target.length_squared() > 1.0e-6 {
        to_target.normalize().dot(&direction).clamp(-1.0, 1.0)
    } else {
        1.0
    };

    // Authored zones on the pedestrian's side take precedence when one covers
    // this lane position; zones across the road are never targeted.
    let side_sign = if (position - centre).dot(&right) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let mut best: Option<(f32, u32, Vec3)> = None;
    for zone in zones {
        if zone.lane_id != lane.id || progress < zone.start || progress > zone.end {
            continue;
        }
        let side = match zone.side {
            SidewalkSide::Left => -1.0,
            SidewalkSide::Right => 1.0,
        };
        if side != side_sign {
            continue;
        }
        let point = centre + right * (side * (lane.width.max(0.0) * 0.5 + zone.width * 0.5));
        if !is_finite(point) {
            continue;
        }
        let distance_sq = (point - position).length_squared();
        let better = match best {
            None => true,
            Some((best_distance, best_id, _)) => {
                distance_sq < best_distance || (distance_sq == best_distance && zone.id < best_id)
            }
        };
        if better {
            best = Some((distance_sq, zone.id, point));
        }
    }
    if let Some((_, _, point)) = best {
        return Some(SidewalkHint {
            point,
            direction: direction * alignment,
        });
    }

    let point = centre + right * ((lane.width * 0.5 + SIDEWALK_OFFSET) * side_sign);
    Some(SidewalkHint {
        point,
        direction: direction * alignment,
    })
}

// ---------------------------------------------------------------------------
// Pedestrian-vehicle projection
// ---------------------------------------------------------------------------

/// Canonical order for vehicle centres, independent of `Vec` insertion order.
fn canonical_position_cmp(a: &Vec3, b: &Vec3) -> std::cmp::Ordering {
    a.x.total_cmp(&b.x)
        .then(a.y.total_cmp(&b.y))
        .then(a.z.total_cmp(&b.z))
}

/// True when `point` clears every minimum-distance circle.
///
/// An infinite distance is a clear miss: two finite centres at opposite f32
/// extremes overflow the subtraction to `inf`, which is still outside the
/// radius. `NaN` is not clear, hence the ordered comparison instead of an
/// `is_finite` gate.
fn clears_vehicles(point: Vec3, centers: &[Vec3], radius: f32) -> bool {
    centers.iter().all(|center| {
        let distance = (point - *center).length();
        distance >= radius - PED_VEHICLE_PROJECTION_EPSILON
    })
}

/// Distance along the unit `direction` at which a ray from `origin` leaves
/// every circle of `centers`, or zero when the origin already clears them.
///
/// Exits are accumulated as absolute ray distances: the quadratic is solved at
/// the current `exit`, so its far root is *relative* to that point and is added
/// to `exit` before being stored. Assigning the root directly would compare a
/// relative distance against an absolute one and leave the ray inside a later
/// overlapping circle.
fn ray_exit_distance(origin: Vec3, direction: Vec3, centers: &[Vec3], radius: f32) -> f32 {
    let mut exit = 0.0_f32;
    // A ray never re-enters a circle it has left, so every iteration must pass
    // a new circle's exit: one iteration per circle is enough.
    for _ in 0..centers.len() {
        let mut advanced = false;
        for center in centers {
            let offset = origin + direction * exit - *center;
            // `inf` (opposite extremes) and `NaN` are never inside: only a
            // definite `Less` is.
            if offset.length().partial_cmp(&radius) != Some(std::cmp::Ordering::Less) {
                continue;
            }
            let along = offset.dot(&direction);
            let outside = offset.length_squared() - radius * radius;
            let discriminant = along * along - outside;
            if discriminant > 0.0 {
                let relative_exit = -along + discriminant.sqrt();
                let circle_exit = exit + relative_exit;
                if circle_exit.is_finite() && circle_exit > exit {
                    exit = circle_exit;
                    advanced = true;
                }
            }
        }
        if !advanced {
            break;
        }
    }
    exit
}

/// Horizontal escape direction `index`: evenly spaced angles rotated by the
/// entity seed, so the search is deterministic and covers every side.
fn escape_direction(index: usize, seed: u64) -> Vec3 {
    let turn = std::f32::consts::TAU / PED_VEHICLE_ESCAPE_DIRECTIONS as f32;
    let base = (seed as f32 * 0.618).sin() * std::f32::consts::TAU;
    let angle = base + index as f32 * turn;
    Vec3::new(angle.cos(), 0.0, angle.sin())
}

/// Pushes `position` out of every minimum-distance circle around `vehicles`.
///
/// Constraints are resolved with a bounded number of Gauss-Seidel passes in a
/// canonical centre order, so the result does not depend on the order of
/// `vehicles`. Overlapping vehicles can make the passes oscillate between two
/// circles; when that happens a deterministic escape search takes the shortest
/// ray exit over [`PED_VEHICLE_ESCAPE_DIRECTIONS`] evenly spaced horizontal
/// directions. The circles are bounded, so some direction always escapes and
/// the returned point clears every circle for finite input. [`escape_seed`]
/// breaks exact centre coincidences and rotates the search. With point-vehicle
/// circles no configuration is ever truly enclosed; if a future hull shape can
/// enclose a pedestrian, the shortest-exit search is the documented
/// deterministic fallback.
fn project_out_of_vehicles(
    position: Vec3,
    vehicles: &[Vec3],
    escape_seed: u64,
    centers: &mut Vec<Vec3>,
) -> Vec3 {
    if !is_finite(position) {
        return position;
    }
    // Reuse the caller's buffer: this runs once per pedestrian per frame.
    centers.clear();
    centers.extend(vehicles.iter().copied().filter(|c| is_finite(*c)));
    if centers.is_empty() {
        return position;
    }
    centers.sort_by(canonical_position_cmp);
    let radius = PED_VEHICLE_MIN_DISTANCE;
    if clears_vehicles(position, centers, radius) {
        return position;
    }

    let mut projected = position;
    for pass in 0..PED_VEHICLE_PROJECTION_PASSES {
        let mut pushed = false;
        for center in centers.iter() {
            let delta = projected - *center;
            let distance = delta.length();
            if distance >= radius {
                continue;
            }
            // A NaN distance is not `> 1.0e-3` either, so it resolves to the
            // deterministic escape direction instead of a NaN offset.
            let direction = if distance > 1.0e-3 {
                delta / distance
            } else {
                deterministic_escape(escape_seed, pass)
            };
            projected = *center + direction * radius;
            pushed = true;
        }
        if !pushed || clears_vehicles(projected, centers, radius) {
            break;
        }
    }
    if clears_vehicles(projected, centers, radius) {
        return projected;
    }

    // The passes did not settle: take the shortest exit over fixed directions.
    let mut best: Option<(f32, Vec3)> = None;
    for index in 0..PED_VEHICLE_ESCAPE_DIRECTIONS {
        let direction = escape_direction(index, escape_seed);
        let exit = ray_exit_distance(position, direction, centers, radius);
        if best.is_none_or(|(best_exit, _)| exit < best_exit) {
            best = Some((exit, direction));
        }
    }
    match best {
        Some((exit, direction)) => {
            let point = position + direction * (exit + PED_VEHICLE_PROJECTION_EPSILON);
            if is_finite(point) && clears_vehicles(point, centers, radius) {
                point
            } else {
                // Triangle-inequality escape: the documented deterministic
                // last resort.
                let escape = triangle_escape(position, direction, centers, radius);
                if clears_vehicles(escape, centers, radius) {
                    escape
                } else {
                    // Never return a non-finite point: keep the old one.
                    position
                }
            }
        }
        None => position,
    }
}

/// Triangle-inequality escape from `position` along `direction`: the step
/// passes every centre within a representable distance, so every circle is
/// behind the point, whatever the direction.
///
/// Distances are accumulated in f64 and the step is bounded. Two finite
/// centres at opposite f32 extremes overflow the f32 subtraction to `inf`, and
/// an infinite step would turn a zero direction component into
/// `0 * inf = NaN` and poison the position. A centre farther than
/// [`PED_VEHICLE_ESCAPE_MAX_STEP`] is already clear at the bounded step.
fn triangle_escape(position: Vec3, direction: Vec3, centers: &[Vec3], radius: f32) -> Vec3 {
    let farthest = centers.iter().fold(0.0_f64, |farthest, center| {
        let dx = position.x as f64 - center.x as f64;
        let dy = position.y as f64 - center.y as f64;
        let dz = position.z as f64 - center.z as f64;
        // `f64::max` ignores a NaN operand, so a NaN centre distance cannot
        // poison the step.
        farthest.max((dx * dx + dy * dy + dz * dz).sqrt())
    });
    let step = (farthest + f64::from(2.0 * radius + 1.0)).min(PED_VEHICLE_ESCAPE_MAX_STEP);
    Vec3::new(
        escape_axis(position.x, direction.x, step),
        escape_axis(position.y, direction.y, step),
        escape_axis(position.z, direction.z, step),
    )
}

/// One axis of [`triangle_escape`]: `position + direction * step` evaluated in
/// f64 and clamped to the f32 range. A zero direction component contributes
/// exactly zero, never `0 * inf`.
fn escape_axis(position: f32, direction: f32, step: f64) -> f32 {
    let shifted = position as f64 + direction as f64 * step;
    shifted.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
}

// ---------------------------------------------------------------------------
// Ambient entity callbacks
// ---------------------------------------------------------------------------

/// Identifies one ambient entity in the population's entity list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AmbientEntity {
    /// An [`AmbientVehicle`] with the given id.
    Vehicle(u64),
    /// An [`AmbientPedestrian`] with the given id.
    Pedestrian(u64),
}

impl AmbientEntity {
    /// The entity id, unique within one manager's ambient list.
    pub fn id(self) -> u64 {
        match self {
            Self::Vehicle(id) | Self::Pedestrian(id) => id,
        }
    }
}

/// A candidate spawn offered to an [`AmbientPopulationObserver`].
#[derive(Debug, Clone, Copy)]
pub enum AmbientSpawn<'a> {
    /// A vehicle about to be added.
    Vehicle(&'a AmbientVehicle),
    /// A pedestrian about to be added.
    Pedestrian(&'a AmbientPedestrian),
}

impl AmbientSpawn<'_> {
    /// The entity this spawn would add.
    pub fn entity(self) -> AmbientEntity {
        match self {
            Self::Vehicle(vehicle) => AmbientEntity::Vehicle(vehicle.id),
            Self::Pedestrian(pedestrian) => AmbientEntity::Pedestrian(pedestrian.id),
        }
    }

    /// Where the entity would appear.
    pub fn position(self) -> Vec3 {
        match self {
            Self::Vehicle(vehicle) => vehicle.position,
            Self::Pedestrian(pedestrian) => pedestrian.position,
        }
    }
}

/// Game-owned hook for the ambient entity list.
///
/// The manager calls [`on_spawn`](Self::on_spawn) with a candidate before it
/// becomes live. Returning `false` refuses it: the entity is not added and its
/// id is not consumed, so the next attempt proposes the same id. Every removal
/// (despawn radius, capacity eviction, or a stranded vehicle being recycled) is
/// reported through [`on_despawn`](Self::on_despawn) exactly once.
pub trait AmbientPopulationObserver {
    /// Accepts or refuses one candidate spawn.
    fn on_spawn(&mut self, spawn: AmbientSpawn<'_>) -> bool;
    /// Reports that an entity was removed from the population.
    fn on_despawn(&mut self, entity: AmbientEntity);
}

// ---------------------------------------------------------------------------
// Population management
// ---------------------------------------------------------------------------

/// Configuration governing ambient spawning densities and radiuses.
#[derive(Debug, Clone)]
pub struct PopulationConfig {
    pub spawn_inner_radius: f32,
    pub spawn_outer_radius: f32,
    pub despawn_radius: f32,
    pub max_vehicles: usize,
    pub max_pedestrians: usize,
}

impl Default for PopulationConfig {
    fn default() -> Self {
        Self {
            spawn_inner_radius: 35.0,  // Never pop in right in front of camera
            spawn_outer_radius: 110.0, // Active population annulus
            despawn_radius: 140.0,     // Eviction threshold
            max_vehicles: 20,
            max_pedestrians: 30,
        }
    }
}

/// Dynamic ambient crowd and traffic generator for open-world simulation.
pub struct PopulationManager {
    pub config: PopulationConfig,
    pub road_network: RoadNetwork,
    pub vehicles: Vec<AmbientVehicle>,
    pub pedestrians: Vec<AmbientPedestrian>,
    next_entity_id: u64,
    spawn_timer: f32,
    /// Intersection node id -> vehicle id currently holding right-of-way.
    intersection_reservations: HashMap<u32, u64>,
    /// Optional game-owned hook that accepts spawns and observes despawns.
    observer: Option<Box<dyn AmbientPopulationObserver>>,
    /// Authored sidewalk zones accepted by conversion, used for pedestrian
    /// hints when non-empty.
    sidewalks: Vec<SidewalkZone>,
}

impl PopulationManager {
    pub fn new(config: PopulationConfig, road_network: RoadNetwork) -> Self {
        Self {
            config,
            road_network,
            vehicles: Vec::new(),
            pedestrians: Vec::new(),
            next_entity_id: 1000,
            spawn_timer: 0.0,
            intersection_reservations: HashMap::new(),
            observer: None,
            sidewalks: Vec::new(),
        }
    }

    /// Builds a manager from authored road data, converting the graph and
    /// keeping the accepted sidewalk zones for pedestrian hints.
    ///
    /// Call [`AuthoredRoadGraph::convert`] directly when the
    /// [`RoadConversionReport`] is needed as well.
    pub fn from_authored(config: PopulationConfig, authored: &AuthoredRoadGraph) -> Self {
        let converted = authored.convert();
        let mut manager = Self::new(config, converted.network);
        manager.sidewalks = converted.sidewalks;
        manager
    }

    /// Installs the observer that owns the ambient entity list, replacing any
    /// previous one. `None` disables callbacks.
    pub fn set_observer(&mut self, observer: Option<Box<dyn AmbientPopulationObserver>>) {
        self.observer = observer;
    }

    /// Live ambient entities in deterministic order: vehicles in list order,
    /// then pedestrians in list order.
    pub fn ambient_entities(&self) -> impl Iterator<Item = AmbientEntity> + '_ {
        self.vehicles
            .iter()
            .map(|vehicle| AmbientEntity::Vehicle(vehicle.id))
            .chain(
                self.pedestrians
                    .iter()
                    .map(|pedestrian| AmbientEntity::Pedestrian(pedestrian.id)),
            )
    }

    /// Authored sidewalk zones accepted by conversion.
    pub fn sidewalks(&self) -> &[SidewalkZone] {
        &self.sidewalks
    }

    /// Replaces the sidewalk zones used for pedestrian hints.
    ///
    /// The zones go through exactly the same policy as
    /// [`AuthoredRoadGraph::convert`]: a zone whose lane is missing or
    /// degenerate, whose span or width is not finite, whose width is not
    /// positive, or whose span is empty after clamping is rejected and never
    /// stored. Kept zones are clamped to their lane span. The returned report
    /// says how many zones were kept or rejected; [`Self::sidewalks`] holds
    /// the kept ones.
    pub fn set_sidewalks(&mut self, sidewalks: Vec<SidewalkZone>) -> SidewalkZoneReport {
        let mut report = SidewalkZoneReport::default();
        let mut accepted = Vec::with_capacity(sidewalks.len());
        for zone in sidewalks {
            match sanitize_sidewalk_zone(&self.road_network, &zone) {
                Some(zone) => {
                    accepted.push(zone);
                    report.accepted += 1;
                }
                None => report.rejected += 1,
            }
        }
        self.sidewalks = accepted;
        report
    }

    /// Updates existing ambient entities and spawns/despawns according to proximity.
    pub fn update(&mut self, dt: f32, player_pos: Vec3, player_forward: Vec3) {
        // A NaN or absurd frame delta must not poison the simulation.
        let dt = sanitize_dt(dt);

        // 1. Update active entities in bounded substeps.
        if dt > 0.0 {
            let substeps = (dt / MAX_STEP_DT).ceil().max(1.0) as usize;
            let sub_dt = dt / substeps as f32;
            for _ in 0..substeps {
                self.update_vehicles(sub_dt);
                self.update_pedestrians(sub_dt);
            }
        }

        // 2. Recycle vehicles that reached a dead end so lanes never clog.
        let mut removed = Vec::new();
        {
            let network = &self.road_network;
            self.vehicles.retain(|vehicle| {
                let keep = !vehicle_is_stranded(vehicle, network);
                if !keep {
                    removed.push(AmbientEntity::Vehicle(vehicle.id));
                }
                keep
            });
        }
        self.notify_despawns(removed);

        // Proximity bookkeeping below needs a finite origin: a NaN player
        // position made every distance NaN and used to despawn the whole
        // population (and poison spawn placement) for a frame.
        if !is_finite(player_pos) {
            return;
        }

        // 3. Despawn entities exceeding despawn distance.
        let despawn_dist_sq = self.config.despawn_radius * self.config.despawn_radius;
        let mut removed = Vec::new();
        self.vehicles.retain(|vehicle| {
            let keep = (vehicle.position - player_pos).length_squared() <= despawn_dist_sq;
            if !keep {
                removed.push(AmbientEntity::Vehicle(vehicle.id));
            }
            keep
        });
        self.pedestrians.retain(|pedestrian| {
            let keep = (pedestrian.position - player_pos).length_squared() <= despawn_dist_sq;
            if !keep {
                removed.push(AmbientEntity::Pedestrian(pedestrian.id));
            }
            keep
        });
        self.notify_despawns(removed);

        // 4. Evict by distance if capacity was exceeded (e.g. config changed).
        let evicted_vehicles = evict_farthest(
            &mut self.vehicles,
            self.config.max_vehicles,
            player_pos,
            |vehicle| vehicle.position,
        );
        let evicted_pedestrians = evict_farthest(
            &mut self.pedestrians,
            self.config.max_pedestrians,
            player_pos,
            |pedestrian| pedestrian.position,
        );
        let removed: Vec<AmbientEntity> = evicted_vehicles
            .into_iter()
            .map(|vehicle| AmbientEntity::Vehicle(vehicle.id))
            .chain(
                evicted_pedestrians
                    .into_iter()
                    .map(|pedestrian| AmbientEntity::Pedestrian(pedestrian.id)),
            )
            .collect();
        self.notify_despawns(removed);

        // 5. Periodic spawning in the forward annulus.
        self.spawn_timer += dt;
        if self.spawn_timer >= 1.0 {
            self.spawn_timer -= 1.0;
            self.attempt_spawn(player_pos, player_forward);
        }
    }

    /// True when `id` is already taken by a live vehicle or pedestrian.
    fn entity_id_is_used(&self, id: u64) -> bool {
        let vehicle = self.vehicles.iter().any(|v| v.id == id);
        let pedestrian = self.pedestrians.iter().any(|p| p.id == id);
        vehicle || pedestrian
    }

    /// Next entity id that collides with nothing already alive. The cursor is
    /// only advanced by [`commit_entity_id`](Self::commit_entity_id), so a
    /// refused spawn leaves the id available for the next attempt.
    fn peek_entity_id(&self) -> u64 {
        let mut id = self.next_entity_id;
        while self.entity_id_is_used(id) {
            id = id.saturating_add(1);
        }
        id
    }

    /// Advances the id cursor past an accepted spawn.
    fn commit_entity_id(&mut self, id: u64) {
        self.next_entity_id = id.saturating_add(1);
    }

    /// Offers a candidate entity to the observer; a missing observer accepts.
    fn accept_spawn(&mut self, spawn: AmbientSpawn<'_>) -> bool {
        match self.observer.as_mut() {
            Some(observer) => observer.on_spawn(spawn),
            None => true,
        }
    }

    /// Delivers despawn callbacks in a deterministic entity order and drops
    /// the right-of-way of every removed vehicle.
    ///
    /// Removals happen after `update_vehicles` (stranded recycling, despawn
    /// radius, capacity eviction), so pruning only at the next
    /// `update_vehicles` left a reservation pointing at a despawned id and the
    /// intersection locked for a frame.
    fn notify_despawns(&mut self, mut entities: Vec<AmbientEntity>) {
        if entities.is_empty() {
            return;
        }
        entities.sort_unstable();
        entities.dedup();
        for entity in &entities {
            if let AmbientEntity::Vehicle(id) = entity {
                self.intersection_reservations
                    .retain(|_, holder| holder != id);
            }
        }
        if let Some(observer) = self.observer.as_mut() {
            for entity in entities {
                observer.on_despawn(entity);
            }
        }
    }

    /// Moves every vehicle one step with car following and intersection
    /// right-of-way.
    fn update_vehicles(&mut self, dt: f32) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_STEP_DT)
        } else {
            0.0
        };
        self.release_finished_reservations();
        self.grant_intersection_right_of_way();
        if dt <= 0.0 {
            return;
        }

        let traffic: Vec<TrafficAhead> = (0..self.vehicles.len())
            .map(|index| leader_for(&self.vehicles, &self.road_network, index))
            .collect();

        let reservations = &self.intersection_reservations;
        let network = &self.road_network;
        for (index, vehicle) in self.vehicles.iter_mut().enumerate() {
            let may_enter = match network.lanes.get(&vehicle.current_lane_id) {
                Some(lane) => match network.nodes.get(&lane.end_node_id) {
                    Some(node) if node.is_intersection => {
                        reservations.get(&node.id) == Some(&vehicle.id)
                    }
                    _ => true,
                },
                None => true,
            };
            vehicle.step(dt, network, traffic[index], may_enter);
        }
    }

    /// Drops reservations whose holder has cleared the intersection box (or
    /// no longer exists).
    fn release_finished_reservations(&mut self) {
        let vehicles = &self.vehicles;
        let network = &self.road_network;
        self.intersection_reservations
            .retain(|node_id, vehicle_id| {
                let Some(vehicle) = vehicles.iter().find(|v| v.id == *vehicle_id) else {
                    return false;
                };
                let Some(lane) = network.lanes.get(&vehicle.current_lane_id) else {
                    return false;
                };
                if lane.end_node_id == *node_id {
                    // Keep the reservation only while the holder is still the
                    // frontmost vehicle on this approach. A holder stuck behind
                    // a non-holder must yield or the intersection deadlocks.
                    let Some((start, direction, length)) = lane_frame(network, lane.id) else {
                        return false;
                    };
                    let holder_progress = (vehicle.position - start)
                        .dot(&direction)
                        .clamp(0.0, length);
                    let blocked = vehicles.iter().any(|other| {
                        other.id != vehicle.id
                            && other.current_lane_id == vehicle.current_lane_id
                            && (other.position - start).dot(&direction) > holder_progress + 0.01
                    });
                    return !blocked;
                }
                if lane.start_node_id == *node_id {
                    // Just crossed: hold until the box is clear.
                    let (start, direction, length) = match lane_frame(network, lane.id) {
                        Some(frame) => frame,
                        None => return false,
                    };
                    let progress = (vehicle.position - start)
                        .dot(&direction)
                        .clamp(0.0, length);
                    return progress < INTERSECTION_EXIT;
                }
                false
            });
    }

    /// Grants right-of-way deterministically: per intersection, the vehicle
    /// nearest the stop line wins (id breaks ties), and only if the downstream
    /// lane has room to clear the box.
    fn grant_intersection_right_of_way(&mut self) {
        let mut intersection_ids: Vec<u32> = self
            .road_network
            .nodes
            .values()
            .filter(|node| node.is_intersection)
            .map(|node| node.id)
            .collect();
        intersection_ids.sort_unstable();

        for node_id in intersection_ids {
            if self.intersection_reservations.contains_key(&node_id) {
                continue;
            }

            let mut candidates: Vec<(f32, u64, u32)> = Vec::new();
            for vehicle in &self.vehicles {
                let Some(lane) = self.road_network.lanes.get(&vehicle.current_lane_id) else {
                    continue;
                };
                if lane.end_node_id != node_id {
                    continue;
                }
                // A vehicle on a closed lane can never make progress: granting
                // it would hold the reservation forever and starve the others.
                if lane.speed_limit_mps() <= 0.0 {
                    continue;
                }
                let Some((start, direction, length)) = lane_frame(&self.road_network, lane.id)
                else {
                    continue;
                };
                let progress = (vehicle.position - start)
                    .dot(&direction)
                    .clamp(0.0, length);
                let distance = length - progress;
                if distance > INTERSECTION_APPROACH {
                    continue;
                }
                // Only the frontmost vehicle of an approach may be granted.
                let is_front = self.vehicles.iter().all(|other| {
                    other.id == vehicle.id
                        || other.current_lane_id != vehicle.current_lane_id
                        || (other.position - start).dot(&direction) <= progress + 0.01
                });
                if !is_front {
                    continue;
                }
                let Some(next_lane_id) =
                    choose_next_lane(&self.road_network, vehicle.current_lane_id)
                else {
                    continue;
                };
                candidates.push((distance, vehicle.id, next_lane_id));
            }

            candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for (_, vehicle_id, next_lane_id) in candidates {
                if self.lane_has_space(next_lane_id, vehicle_id) {
                    self.intersection_reservations.insert(node_id, vehicle_id);
                    break;
                }
            }
        }
    }

    /// True when the downstream lane has enough room for the entering vehicle.
    fn lane_has_space(&self, lane_id: u32, entering_vehicle: u64) -> bool {
        let Some((start, direction, length)) = lane_frame(&self.road_network, lane_id) else {
            return false;
        };
        let _ = length;
        self.vehicles.iter().all(|vehicle| {
            if vehicle.id == entering_vehicle || vehicle.current_lane_id != lane_id {
                return true;
            }
            (vehicle.position - start).dot(&direction) >= INTERSECTION_CLEARANCE
        })
    }

    /// Moves every pedestrian with separation forces and sidewalk preference.
    fn update_pedestrians(&mut self, dt: f32) {
        let dt = sanitize_dt(dt);
        if dt <= 0.0 {
            return;
        }

        let ped_state: Vec<(Vec3, u64)> = self
            .pedestrians
            .iter()
            .map(|p| (p.position, p.id))
            .collect();
        let vehicle_state: Vec<(Vec3, Vec3)> = self
            .vehicles
            .iter()
            .map(|v| (v.position, vehicle_heading(v, &self.road_network)))
            .collect();

        let network = &self.road_network;
        let zones = &self.sidewalks;
        for (index, ped) in self.pedestrians.iter_mut().enumerate() {
            let hint = sidewalk_hint_with_zones(network, zones, ped.position, ped.wander_target);
            ped.step(dt, &ped_state, index, &vehicle_state, hint);
        }

        // Hard projection: a vehicle can never end a frame inside a pedestrian.
        // Resolve all overlapping vehicles together instead of one at a time,
        // which could leave the last push inside an earlier vehicle.
        let vehicle_centers: Vec<Vec3> = self.vehicles.iter().map(|v| v.position).collect();
        let mut centers_scratch = Vec::new();
        for ped in &mut self.pedestrians {
            ped.position = project_out_of_vehicles(
                ped.position,
                &vehicle_centers,
                ped.id,
                &mut centers_scratch,
            );
        }
    }

    /// Spawns ambient vehicles and pedestrians in the camera's forward field of interest.
    fn attempt_spawn(&mut self, player_pos: Vec3, player_forward: Vec3) {
        let forward = if is_finite(player_forward) && player_forward.length_squared() > 1.0e-6 {
            player_forward.normalize()
        } else {
            Vec3::FORWARD
        };

        // Spawn vehicle if below capacity.
        if self.vehicles.len() < self.config.max_vehicles {
            let spawn_dist =
                (self.config.spawn_inner_radius + self.config.spawn_outer_radius) * 0.5;
            let candidate_pos = player_pos + forward * spawn_dist;

            if let Some(lane_id) = self
                .road_network
                .find_nearest_lane(candidate_pos)
                .map(|lane| lane.id)
            {
                if let Some((start, direction, length)) = lane_frame(&self.road_network, lane_id) {
                    let closest =
                        closest_point_on_segment(candidate_pos, start, start + direction * length);
                    let progress = (closest - start)
                        .dot(&direction)
                        .clamp(0.0, (length - 6.0).max(0.0));
                    let (limit, end_node, start_node, offset) =
                        match self.road_network.lanes.get(&lane_id) {
                            Some(lane) => (
                                lane.speed_limit_mps(),
                                lane.end_node_id,
                                lane.start_node_id,
                                lane.lane_offset(),
                            ),
                            None => (0.0, 0, 0, 0.0),
                        };
                    let position = start + direction * progress + right_of(direction) * offset;

                    // Check the annulus on the final placed position, not on
                    // the pre-clamp closest point.
                    let distance = (position - player_pos).length();
                    let in_annulus = distance >= self.config.spawn_inner_radius
                        && distance <= self.config.spawn_outer_radius;
                    let clear = self
                        .vehicles
                        .iter()
                        .all(|v| (v.position - position).length_squared() > 8.0 * 8.0)
                        && self.pedestrians.iter().all(|p| {
                            (p.position - position).length_squared()
                                > SPAWN_CLEARANCE * SPAWN_CLEARANCE
                        });
                    // Never materialise inside an intersection box. The exit
                    // clearance matches the space a reservation holder needs
                    // to clear the box, so a spawn can never wedge a holder.
                    let near_intersection =
                        self.road_network.nodes.get(&end_node).is_some_and(|n| {
                            n.is_intersection && progress > length - INTERSECTION_APPROACH
                        }) || self.road_network.nodes.get(&start_node).is_some_and(|n| {
                            n.is_intersection && progress < INTERSECTION_CLEARANCE
                        });

                    if in_annulus && clear && !near_intersection {
                        let vehicle_id = self.peek_entity_id();
                        let vehicle = AmbientVehicle {
                            id: vehicle_id,
                            position,
                            velocity: Vec3::ZERO,
                            speed: limit * 0.5,
                            target_speed: limit,
                            current_lane_id: lane_id,
                            target_node_id: end_node,
                            model_id: (vehicle_id % 5) as u32,
                        };
                        if self.accept_spawn(AmbientSpawn::Vehicle(&vehicle)) {
                            self.commit_entity_id(vehicle_id);
                            self.vehicles.push(vehicle);
                        }
                    }
                }
            }
        }

        // Spawn pedestrian if below capacity.
        if self.pedestrians.len() < self.config.max_pedestrians {
            // Use a provisional id for the deterministic spawn bearing so a
            // blocked spawn does not consume an id.
            let provisional_id = self.next_entity_id;
            let angle = (provisional_id as f32 * 0.77).sin() * 0.8; // Bias toward player front
            let lateral_offset = Vec3::new(-forward.z, 0.0, forward.x) * (angle * 25.0);
            let mut spawn_pos =
                player_pos + forward * self.config.spawn_inner_radius + lateral_offset;

            // Snap onto the sidewalk when a road is nearby.
            if let Some(hint) = sidewalk_hint_with_zones(
                &self.road_network,
                &self.sidewalks,
                spawn_pos,
                spawn_pos + forward * 15.0,
            ) {
                if (hint.point - spawn_pos).length() < 8.0 {
                    spawn_pos = hint.point;
                }
            }

            let clear = self
                .pedestrians
                .iter()
                .all(|p| (p.position - spawn_pos).length_squared() > 1.0)
                && self.vehicles.iter().all(|v| {
                    (v.position - spawn_pos).length_squared() > SPAWN_CLEARANCE * SPAWN_CLEARANCE
                });
            // The sidewalk snap can move the point, so the annulus is checked
            // on the final placed position just like vehicle spawning.
            let spawn_distance = (spawn_pos - player_pos).length();
            let in_annulus = spawn_distance >= self.config.spawn_inner_radius
                && spawn_distance <= self.config.spawn_outer_radius;
            if in_annulus && clear {
                let ped_id = self.peek_entity_id();
                let pedestrian = AmbientPedestrian {
                    id: ped_id,
                    position: spawn_pos,
                    velocity: Vec3::ZERO,
                    wander_target: spawn_pos + forward * 15.0,
                    walk_speed: 1.4,
                    is_panicked: false,
                };
                if self.accept_spawn(AmbientSpawn::Pedestrian(&pedestrian)) {
                    self.commit_entity_id(ped_id);
                    self.pedestrians.push(pedestrian);
                }
            }
        }
    }

    pub fn vehicle_count(&self) -> usize {
        self.vehicles.len()
    }

    pub fn pedestrian_count(&self) -> usize {
        self.pedestrians.len()
    }
}

/// Heading of a vehicle, falling back to its lane direction when it is parked.
fn vehicle_heading(vehicle: &AmbientVehicle, network: &RoadNetwork) -> Vec3 {
    if vehicle.velocity.length_squared() > 1.0e-4 {
        vehicle.velocity.normalize()
    } else if let Some((_, direction, _)) = lane_frame(network, vehicle.current_lane_id) {
        direction
    } else {
        Vec3::FORWARD
    }
}

/// True when a vehicle has reached a dead end (or sits on a degenerate lane
/// with no way out) and should be recycled by the manager.
fn vehicle_is_stranded(vehicle: &AmbientVehicle, network: &RoadNetwork) -> bool {
    match lane_frame(network, vehicle.current_lane_id) {
        None => choose_next_lane(network, vehicle.current_lane_id).is_none(),
        Some((start, direction, length)) => {
            let progress = (vehicle.position - start)
                .dot(&direction)
                .clamp(0.0, length);
            progress >= length - WAYPOINT_ARRIVE
                && choose_next_lane(network, vehicle.current_lane_id).is_none()
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    /// Radius of the intersection "cell" used for occupancy accounting (m).
    const INTERSECTION_CELL_RADIUS: f32 = 5.0;

    fn straight_network() -> RoadNetwork {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::new(0.0, 0.0, 0.0), false);
        network.add_node(2, Vec3::new(0.0, 0.0, 120.0), false);
        network.add_node(3, Vec3::new(0.0, 0.0, 240.0), false);
        network.add_lane(10, 1, 2, 50.0);
        network.add_lane(11, 2, 3, 50.0);
        network
    }

    /// A four-way intersection whose exit lanes lead away from the centre.
    fn intersection_network() -> RoadNetwork {
        let mut network = RoadNetwork::new();
        network.add_node(0, Vec3::ZERO, true);
        network.add_node(1, Vec3::new(0.0, 0.0, -100.0), false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_node(3, Vec3::new(-100.0, 0.0, 0.0), false);
        network.add_node(4, Vec3::new(100.0, 0.0, 0.0), false);
        network.add_node(5, Vec3::new(0.0, 0.0, -200.0), false);
        network.add_node(6, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_node(7, Vec3::new(-200.0, 0.0, 0.0), false);
        network.add_node(8, Vec3::new(200.0, 0.0, 0.0), false);
        // Approaches into the centre.
        network.add_lane(10, 1, 0, 40.0);
        network.add_lane(11, 2, 0, 40.0);
        network.add_lane(12, 3, 0, 40.0);
        network.add_lane(13, 4, 0, 40.0);
        // Exits out of the centre.
        network.add_lane(20, 0, 5, 40.0);
        network.add_lane(21, 0, 6, 40.0);
        network.add_lane(22, 0, 7, 40.0);
        network.add_lane(23, 0, 8, 40.0);
        network
    }

    fn test_vehicle(
        id: u64,
        lane_id: u32,
        target_node: u32,
        position: Vec3,
        speed: f32,
    ) -> AmbientVehicle {
        AmbientVehicle {
            id,
            position,
            velocity: Vec3::ZERO,
            speed,
            target_speed: speed,
            current_lane_id: lane_id,
            target_node_id: target_node,
            model_id: 0,
        }
    }

    fn test_ped(id: u64, position: Vec3, target: Vec3) -> AmbientPedestrian {
        AmbientPedestrian {
            id,
            position,
            velocity: Vec3::ZERO,
            wander_target: target,
            walk_speed: 1.4,
            is_panicked: false,
        }
    }

    fn place_on_lane(
        manager: &mut PopulationManager,
        id: u64,
        lane_id: u32,
        progress: f32,
        speed: f32,
    ) {
        let (end_node, width) = {
            let lane = manager.road_network.lanes.get(&lane_id).unwrap();
            (lane.end_node_id, lane.width)
        };
        let (start, direction, length) = lane_frame(&manager.road_network, lane_id).unwrap();
        let progress = progress.clamp(0.0, (length - 1.0).max(0.0));
        let position =
            start + direction * progress + right_of(direction) * (width * LANE_OFFSET_FRACTION);
        manager
            .vehicles
            .push(test_vehicle(id, lane_id, end_node, position, speed));
    }

    fn lcg_next(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state >> 33
    }

    #[test]
    fn vehicle_follows_lane_offset_and_speed_limit() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.0, 0.0, 5.0), 0.0));

        for _ in 0..800 {
            manager.update_vehicles(DT);
        }

        let vehicle = &manager.vehicles[0];
        assert!(
            vehicle.speed <= 50.0 / 3.6 + 1.0e-3,
            "speed {} exceeds the segment limit",
            vehicle.speed
        );
        assert!(vehicle.speed > 5.0, "vehicle should be cruising");
        assert_eq!(
            vehicle.current_lane_id, 11,
            "vehicle should have followed the graph onto the next lane"
        );

        // Lateral offset from the lane centreline matches the target offset.
        let lane = manager
            .road_network
            .lanes
            .get(&vehicle.current_lane_id)
            .unwrap();
        let (start, direction, length) =
            lane_frame(&manager.road_network, vehicle.current_lane_id).unwrap();
        let progress = (vehicle.position - start)
            .dot(&direction)
            .clamp(0.0, length);
        let centre = start + direction * progress;
        let lateral = (vehicle.position - centre).dot(&right_of(direction));
        let expected = lane.width * LANE_OFFSET_FRACTION;
        assert!(
            (lateral - expected).abs() < 0.1,
            "lateral offset {lateral} != {expected}"
        );
    }

    #[test]
    fn car_following_preserves_minimum_gap() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // Leader cruising, follower approaching faster.
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 30.0), 12.0));
        manager
            .vehicles
            .push(test_vehicle(2, 10, 2, Vec3::new(0.875, 0.0, 10.0), 16.0));

        let mut min_gap = f32::MAX;
        for step in 0..3000 {
            manager.update_vehicles(DT);
            let leader = &manager.vehicles[0];
            let follower = &manager.vehicles[1];
            let gap = (leader.position - follower.position).length() - VEHICLE_LENGTH;
            min_gap = min_gap.min(gap);
            assert!(
                follower.position.z <= leader.position.z + 1.0e-3,
                "follower overtook the leader at step {step}"
            );
        }
        assert!(
            min_gap >= MIN_GAP - 0.05,
            "minimum gap {min_gap} dropped below {MIN_GAP}"
        );
    }

    #[test]
    fn intersection_right_of_way_is_deadlock_free() {
        let network = intersection_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let mut id = 1;
        for lane_id in [10u32, 11, 12, 13] {
            for progress in [20.0f32, 45.0] {
                place_on_lane(&mut manager, id, lane_id, progress, 9.0 + id as f32 * 0.5);
                id += 1;
            }
        }

        let exit_lanes = [20u32, 21, 22, 23];
        for step in 0..10_000 {
            manager.update_vehicles(DT);

            let occupants = manager
                .vehicles
                .iter()
                .filter(|v| v.position.length() < INTERSECTION_CELL_RADIUS)
                .count();
            assert!(
                occupants <= 1,
                "{occupants} vehicles in the intersection cell at step {step}"
            );
        }

        let crossed = manager
            .vehicles
            .iter()
            .filter(|v| exit_lanes.contains(&v.current_lane_id))
            .count();
        assert_eq!(
            crossed,
            manager.vehicles.len(),
            "only {crossed}/{} vehicles crossed the intersection",
            manager.vehicles.len()
        );
    }

    #[test]
    fn pedestrians_separate_from_each_other_and_vehicles() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        for id in 0..6 {
            manager.pedestrians.push(test_ped(
                id + 1,
                Vec3::new(0.0, 0.0, 10.0),
                Vec3::new(0.0, 0.0, 40.0),
            ));
        }
        // A parked vehicle in the middle of the crowd.
        manager
            .vehicles
            .push(test_vehicle(99, 10, 2, Vec3::new(0.0, 0.0, 10.0), 0.0));

        for _ in 0..1200 {
            manager.update_pedestrians(DT);
        }

        for i in 0..manager.pedestrians.len() {
            for j in (i + 1)..manager.pedestrians.len() {
                let distance =
                    (manager.pedestrians[i].position - manager.pedestrians[j].position).length();
                assert!(
                    distance > 0.5,
                    "pedestrians {i} and {j} still overlap ({distance})"
                );
            }
            let distance =
                (manager.pedestrians[i].position - manager.vehicles[0].position).length();
            assert!(
                distance > 1.0,
                "pedestrian {i} walked into the vehicle ({distance})"
            );
        }
    }

    #[test]
    fn pedestrians_prefer_the_sidewalk() {
        let network = straight_network();
        let lateral = {
            let lane = network.lanes.get(&10).unwrap();
            lane.width * 0.5 + SIDEWALK_OFFSET
        };
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager.pedestrians.push(test_ped(
            7,
            Vec3::new(0.0, 0.0, 20.0),
            Vec3::new(0.0, 0.0, 80.0),
        ));

        for _ in 0..1800 {
            manager.update_pedestrians(DT);
        }

        let ped = &manager.pedestrians[0];
        assert!(
            ped.position.x.abs() > lateral * 0.6,
            "pedestrian stayed at x={} instead of the sidewalk at {lateral}",
            ped.position.x
        );
    }

    #[test]
    fn population_stays_bounded_during_long_drive() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::new(0.0, 0.0, 0.0), false);
        network.add_node(2, Vec3::new(0.0, 0.0, 1000.0), false);
        network.add_lane(10, 1, 2, 60.0);

        let config = PopulationConfig {
            spawn_inner_radius: 20.0,
            spawn_outer_radius: 80.0,
            despawn_radius: 120.0,
            max_vehicles: 6,
            max_pedestrians: 8,
        };
        let mut manager = PopulationManager::new(config, network);
        let mut player = Vec3::new(0.0, 0.0, 20.0);

        for step in 0..6000 {
            player.z = 20.0 + step as f32 * DT * 8.0;
            manager.update(DT, player, Vec3::FORWARD);

            assert!(
                manager.vehicle_count() <= 6,
                "vehicle population grew to {}",
                manager.vehicle_count()
            );
            assert!(
                manager.pedestrian_count() <= 8,
                "pedestrian population grew to {}",
                manager.pedestrian_count()
            );
            for vehicle in &manager.vehicles {
                assert!(
                    (vehicle.position - player).length() <= 120.0 + 1.0e-2,
                    "vehicle escaped the despawn radius"
                );
            }
            for ped in &manager.pedestrians {
                assert!(
                    (ped.position - player).length() <= 120.0 + 1.0e-2,
                    "pedestrian escaped the despawn radius"
                );
            }
        }

        assert!(manager.vehicle_count() > 0, "traffic should keep spawning");
    }

    #[test]
    fn spawns_stay_inside_the_annulus() {
        let network = straight_network();
        let config = PopulationConfig {
            spawn_inner_radius: 25.0,
            spawn_outer_radius: 60.0,
            despawn_radius: 100.0,
            max_vehicles: 5,
            max_pedestrians: 5,
        };
        let mut manager = PopulationManager::new(config, network);
        let player = Vec3::new(0.0, 0.0, 50.0);
        manager.attempt_spawn(player, Vec3::FORWARD);

        assert_eq!(manager.vehicle_count(), 1);
        assert_eq!(manager.pedestrian_count(), 1);
        for vehicle in &manager.vehicles {
            let distance = (vehicle.position - player).length();
            assert!(
                (25.0..=60.0).contains(&distance),
                "vehicle spawned at {distance} outside the annulus"
            );
        }
        for ped in &manager.pedestrians {
            let distance = (ped.position - player).length();
            assert!(
                (25.0..=60.0).contains(&distance),
                "pedestrian spawned at {distance} outside the annulus"
            );
        }
    }

    #[test]
    fn despawn_and_capacity_evict_by_distance() {
        let network = straight_network();
        let config = PopulationConfig {
            spawn_inner_radius: 35.0,
            spawn_outer_radius: 110.0,
            despawn_radius: 50.0,
            max_vehicles: 1,
            max_pedestrians: 1,
        };
        let mut manager = PopulationManager::new(config, network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.0, 0.0, 10.0), 0.0));
        manager
            .vehicles
            .push(test_vehicle(2, 10, 2, Vec3::new(0.0, 0.0, 100.0), 0.0));
        manager
            .vehicles
            .push(test_vehicle(3, 10, 2, Vec3::new(0.0, 0.0, 40.0), 0.0));

        manager.update(DT, Vec3::ZERO, Vec3::FORWARD);

        // id 2 is outside the despawn radius, id 3 is evicted by capacity.
        assert_eq!(manager.vehicle_count(), 1);
        assert_eq!(manager.vehicles[0].id, 1);
        assert!(manager.pedestrian_count() <= 1);
    }

    /// Bit-exact per-vehicle replay record: id, x, z, speed, lane.
    type VehicleFingerprint = (u64, u32, u32, u32, u32);
    /// Vehicle records plus the sorted intersection reservations.
    type ReplayFingerprint = (Vec<VehicleFingerprint>, Vec<(u32, u64)>);

    /// Runs a seeded scenario and returns a compact, bit-exact fingerprint.
    fn seeded_run(seed: u64) -> ReplayFingerprint {
        let network = intersection_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let mut state = seed;
        for id in 1..=8u64 {
            let lane_id = [10u32, 11, 12, 13][(lcg_next(&mut state) % 4) as usize];
            let progress = 5.0 + (lcg_next(&mut state) % 50) as f32;
            let speed = 4.0 + (lcg_next(&mut state) % 9) as f32;
            place_on_lane(&mut manager, id, lane_id, progress, speed);
        }
        let player = Vec3::new(5.0, 0.0, 5.0);
        for _ in 0..1200 {
            manager.update(DT, player, Vec3::FORWARD);
        }
        let vehicles = manager
            .vehicles
            .iter()
            .map(|v| {
                (
                    v.id,
                    v.position.x.to_bits(),
                    v.position.z.to_bits(),
                    v.speed.to_bits(),
                    v.current_lane_id,
                )
            })
            .collect();
        let mut reservations: Vec<(u32, u64)> = manager
            .intersection_reservations
            .iter()
            .map(|(node, vehicle)| (*node, *vehicle))
            .collect();
        reservations.sort_unstable();
        (vehicles, reservations)
    }

    #[test]
    fn seeded_simulation_replays_identically() {
        let first = seeded_run(0x5EED_2026);
        let second = seeded_run(0x5EED_2026);
        assert!(!first.0.is_empty(), "scenario should produce vehicles");
        assert_eq!(first, second, "same seed must produce the same simulation");
    }

    // --- Regression tests for the QA population review -------------------

    fn long_straight_network(length: f32) -> RoadNetwork {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, length), false);
        network.add_lane(10, 1, 2, 50.0);
        network
    }

    #[test]
    fn waypoint_transition_keeps_gap_to_next_lane_leader() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // Leader barely into the second lane; follower about to reach the end
        // of the first lane at speed.
        manager
            .vehicles
            .push(test_vehicle(1, 11, 3, Vec3::new(0.875, 0.0, 125.0), 0.0));
        manager
            .vehicles
            .push(test_vehicle(2, 10, 2, Vec3::new(0.875, 0.0, 118.0), 10.0));

        let mut transition_gap = None;
        for _ in 0..600 {
            let was_lane = manager.vehicles[1].current_lane_id;
            manager.update_vehicles(DT);
            let gap = (manager.vehicles[0].position - manager.vehicles[1].position).length()
                - VEHICLE_LENGTH;
            assert!(gap >= MIN_GAP - 0.1, "gap dropped to {gap}");
            if was_lane == 10 && manager.vehicles[1].current_lane_id == 11 {
                transition_gap = Some(gap);
            }
        }
        let transition_gap = transition_gap.expect("follower should eventually enter lane 11");
        assert!(
            transition_gap >= MIN_GAP - 0.1,
            "transitioned at gap {transition_gap}"
        );
    }

    #[test]
    fn blocked_reservation_holder_yields() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 30.0), true);
        network.add_node(3, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_lane(10, 1, 2, 40.0);
        network.add_lane(20, 2, 3, 40.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 20.0), 5.0));
        // A non-holder ahead of the holder on the same approach.
        manager
            .vehicles
            .push(test_vehicle(2, 10, 2, Vec3::new(0.875, 0.0, 25.0), 5.0));
        manager.intersection_reservations.insert(2, 1);

        manager.release_finished_reservations();
        assert!(
            !manager.intersection_reservations.contains_key(&2),
            "blocked holder kept the reservation"
        );

        manager.grant_intersection_right_of_way();
        assert_eq!(
            manager.intersection_reservations.get(&2),
            Some(&2),
            "frontmost waiter should get right-of-way"
        );
    }

    #[test]
    fn hairpin_turn_is_not_pinned() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 2, 50.0);
        network.add_lane(11, 2, 1, 50.0); // only a U-turn back

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 95.0), 12.0));

        for _ in 0..200 {
            manager.update_vehicles(DT);
        }

        let vehicle = &manager.vehicles[0];
        assert_eq!(
            vehicle.current_lane_id, 11,
            "vehicle should U-turn onto lane 11"
        );
        let (start, direction, length) = lane_frame(&manager.road_network, 11).unwrap();
        let progress = (vehicle.position - start)
            .dot(&direction)
            .clamp(0.0, length);
        assert!(progress > 5.0, "vehicle pinned at lane start ({progress})");
        assert!(
            vehicle.position.z < 95.0,
            "vehicle should be heading back, z={}",
            vehicle.position.z
        );
    }

    #[test]
    fn lone_pedestrian_turns_around() {
        let mut ped = test_ped(3, Vec3::ZERO, Vec3::new(20.0, 0.0, 0.0));
        ped.velocity = Vec3::new(-1.4, 0.0, 0.0);
        for _ in 0..600 {
            ped.update(DT);
        }
        assert!(
            ped.position.x > 5.0,
            "pedestrian walked away to x={}",
            ped.position.x
        );
    }

    #[test]
    fn fast_leader_at_min_gap_does_not_brake() {
        let network = long_straight_network(1000.0);
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let leader_z = 100.0;
        let cruise = 13.889;
        manager.vehicles.push(test_vehicle(
            1,
            10,
            2,
            Vec3::new(0.875, 0.0, leader_z),
            cruise,
        ));
        manager.vehicles.push(test_vehicle(
            2,
            10,
            2,
            Vec3::new(0.875, 0.0, leader_z - VEHICLE_LENGTH - MIN_GAP),
            cruise,
        ));

        let mut min_speed = f32::MAX;
        for _ in 0..300 {
            manager.update_vehicles(DT);
            min_speed = min_speed.min(manager.vehicles[1].speed);
        }
        assert!(
            min_speed > 12.5,
            "follower braked to {min_speed} behind a fast leader"
        );
    }

    #[test]
    fn short_next_lane_is_traversed() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_node(3, Vec3::new(0.0, 0.0, 101.2), false);
        network.add_node(4, Vec3::new(0.0, 0.0, 300.0), false);
        network.add_lane(10, 1, 2, 50.0);
        network.add_lane(11, 2, 3, 50.0); // 1.2 m lane
        network.add_lane(12, 3, 4, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 95.0), 10.0));
        for _ in 0..300 {
            manager.update_vehicles(DT);
        }
        assert_eq!(
            manager.vehicles[0].current_lane_id, 12,
            "vehicle should cross the short lane"
        );
    }

    #[test]
    fn dead_end_vehicle_is_recycled() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 2, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 99.5), 0.0));
        manager.update(DT, Vec3::ZERO, Vec3::FORWARD);
        assert!(
            manager.vehicles.is_empty(),
            "dead-ended vehicle must be recycled"
        );
    }

    #[test]
    fn degenerate_lane_recovers_to_next_lane() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::ZERO, false);
        network.add_node(3, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 2, 50.0); // zero length
        network.add_lane(20, 2, 3, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::ZERO, 5.0));
        manager.update_vehicles(DT);
        assert_eq!(manager.vehicles[0].current_lane_id, 20);
    }

    #[test]
    fn pedestrian_sidesteps_vehicle_in_lane() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager.pedestrians.push(test_ped(
            1,
            Vec3::new(0.0, 0.0, 50.0),
            Vec3::new(0.0, 0.0, 150.0),
        ));
        manager
            .vehicles
            .push(test_vehicle(9, 10, 2, Vec3::new(0.0, 0.0, 52.0), 0.0));

        let mut max_lateral: f32 = 0.0;
        for _ in 0..300 {
            manager.update_pedestrians(DT);
            max_lateral = max_lateral.max(manager.pedestrians[0].position.x.abs());
        }
        assert!(
            max_lateral > 0.5,
            "pedestrian never sidestepped (max lateral {max_lateral})"
        );
    }

    #[test]
    fn pedestrian_is_never_left_inside_a_vehicle() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager.pedestrians.push(test_ped(
            2,
            Vec3::new(0.0, 0.0, 50.0),
            Vec3::new(0.0, 0.0, 80.0),
        ));
        manager
            .vehicles
            .push(test_vehicle(9, 10, 2, Vec3::new(0.0, 0.0, 50.0), 0.0));

        manager.update_pedestrians(DT);
        let distance = (manager.pedestrians[0].position - manager.vehicles[0].position).length();
        assert!(
            distance >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3,
            "pedestrian left {distance} m from the vehicle"
        );
    }

    #[test]
    fn pedestrian_never_left_inside_overlapping_vehicles() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // Ped squeezed between two vehicles 1.5 m apart: pushing along the line
        // alternates between the two 1.2 m targets, so one sequential pass
        // leaves the pedestrian inside one of them.
        manager.pedestrians.push(test_ped(
            3,
            Vec3::new(0.75, 0.0, 50.0),
            Vec3::new(0.75, 0.0, 80.0),
        ));
        manager
            .vehicles
            .push(test_vehicle(9, 10, 2, Vec3::new(0.0, 0.0, 50.0), 0.0));
        manager
            .vehicles
            .push(test_vehicle(10, 10, 2, Vec3::new(1.5, 0.0, 50.0), 0.0));

        manager.update_pedestrians(DT);
        let position = manager.pedestrians[0].position;
        for vehicle in &manager.vehicles {
            let distance = (position - vehicle.position).length();
            assert!(
                distance >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3,
                "pedestrian left {distance} m from vehicle {}",
                vehicle.id
            );
        }
    }

    #[test]
    fn pedestrian_projection_is_order_independent() {
        // A squeezed centre (the passes cycle) plus an off-axis vehicle, so
        // both the pass path and the escape search are exercised.
        let centers = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.5, 0.0, 0.0),
            Vec3::new(0.75, 0.0, 0.5),
        ];
        let start = Vec3::new(0.75, 0.0, 0.1);
        let baseline = project_out_of_vehicles(start, &centers, 11, &mut Vec::new());
        for permutation in [[2, 0, 1], [1, 2, 0], [2, 1, 0]] {
            let reordered: Vec<Vec3> = permutation.iter().map(|index| centers[*index]).collect();
            let projected = project_out_of_vehicles(start, &reordered, 11, &mut Vec::new());
            assert_eq!(
                (
                    baseline.x.to_bits(),
                    baseline.y.to_bits(),
                    baseline.z.to_bits()
                ),
                (
                    projected.x.to_bits(),
                    projected.y.to_bits(),
                    projected.z.to_bits()
                ),
                "projection depends on vehicle order: {baseline:?} vs {projected:?}"
            );
        }
        for center in centers {
            let distance = (baseline - center).length();
            assert!(
                distance >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3,
                "projection left {distance} m from a vehicle"
            );
        }
    }

    #[test]
    fn opposite_extreme_vehicle_centre_keeps_projection_finite() {
        // Two finite centres at opposite f32 extremes overflow the subtraction
        // to `inf`. That is a clear miss, not an overlap: treating it as "not
        // clear" used to drive the escape fallback to `position + dir * inf`.
        let position = Vec3::new(-3.0e38, 0.0, 0.0);
        let center = Vec3::new(3.0e38, 0.0, 0.0);
        assert!((position - center).length().is_infinite());
        assert!(clears_vehicles(position, &[center], PED_VEHICLE_MIN_DISTANCE));

        let projected = project_out_of_vehicles(position, &[center], 5, &mut Vec::new());
        assert!(is_finite(projected), "projection produced {projected:?}");
        let distance = (projected - center).length();
        assert!(
            distance >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3,
            "projection left the pedestrian inside the hull ({distance})"
        );
    }

    #[test]
    fn triangle_escape_stays_finite_across_the_f32_range() {
        let position = Vec3::new(-3.0e38, 0.0, 0.0);
        let center = Vec3::new(3.0e38, 0.0, 0.0);
        for direction in [Vec3::RIGHT, Vec3::FORWARD, Vec3::new(0.0, 1.0, 0.0)] {
            let escape = triangle_escape(position, direction, &[center], PED_VEHICLE_MIN_DISTANCE);
            assert!(is_finite(escape), "{direction:?} produced {escape:?}");
            let distance = (escape - center).length();
            assert!(
                distance >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3,
                "{direction:?} left the escape inside the hull ({distance})"
            );
        }
        // A zero direction component stays exactly zero: no `0 * inf = NaN`.
        let escape = triangle_escape(position, Vec3::RIGHT, &[center], PED_VEHICLE_MIN_DISTANCE);
        assert_eq!(escape.y, 0.0);
        assert_eq!(escape.z, 0.0);
        // A NaN centre distance is ignored instead of poisoning the escape.
        let nan_center = Vec3::new(f32::NAN, 0.0, 0.0);
        let escape = triangle_escape(position, Vec3::RIGHT, &[nan_center], PED_VEHICLE_MIN_DISTANCE);
        assert!(is_finite(escape), "NaN centre produced {escape:?}");
    }

    #[test]
    fn nan_distance_is_never_clear() {
        // `NaN >= radius` is false: a NaN distance must not count as clear,
        // while an infinite one does.
        let nan_point = Vec3::new(f32::NAN, 0.0, 0.0);
        let nan_center = Vec3::new(0.0, f32::NAN, 0.0);
        assert!(!clears_vehicles(
            nan_point,
            &[Vec3::ZERO],
            PED_VEHICLE_MIN_DISTANCE
        ));
        assert!(!clears_vehicles(
            Vec3::ZERO,
            &[nan_center],
            PED_VEHICLE_MIN_DISTANCE
        ));
        // An exact overlap has distance zero, not NaN: the projection resolves
        // it through the deterministic escape direction.
        let projected = project_out_of_vehicles(Vec3::ZERO, &[Vec3::ZERO], 7, &mut Vec::new());
        assert!(is_finite(projected));
        assert!((projected - Vec3::ZERO).length() >= PED_VEHICLE_MIN_DISTANCE - 1.0e-3);
    }

    #[test]
    fn ray_exit_accumulates_absolute_distance_across_circles() {
        // Regression: the far root of a circle is measured from the current
        // `exit`, but it used to be assigned as an absolute distance. Origin 0,
        // +x ray, circles at 0.75 and 1.5 with r = 1.2: the true exit is
        // 1.5 + 1.2 = 2.7, while the buggy code returned 1.95 and left the
        // point 0.45 m inside the second circle.
        let centers = [Vec3::new(0.75, 0.0, 0.0), Vec3::new(1.5, 0.0, 0.0)];
        let radius = PED_VEHICLE_MIN_DISTANCE;
        let exit = ray_exit_distance(Vec3::ZERO, Vec3::RIGHT, &centers, radius);
        assert!((exit - 2.7).abs() < 1.0e-4, "exit {exit} != 2.7");
        let point = Vec3::ZERO + Vec3::RIGHT * exit;
        assert!(
            clears_vehicles(point, &centers, radius),
            "exit point {point:?} is still inside a circle"
        );
    }

    #[test]
    fn ray_exit_clears_a_chain_of_overlapping_circles() {
        // Three unit circles centred at 0, 0.5 and 1.0 on the ray: each exit
        // falls inside the next circle, so a relative-assignment bug stops at
        // 1.0 instead of reaching 2.0.
        let centers = [
            Vec3::ZERO,
            Vec3::new(0.5, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
        ];
        let exit = ray_exit_distance(Vec3::ZERO, Vec3::RIGHT, &centers, 1.0);
        assert!((exit - 2.0).abs() < 1.0e-6, "exit {exit} != 2.0");
        assert!(clears_vehicles(
            Vec3::ZERO + Vec3::RIGHT * exit,
            &centers,
            1.0
        ));
    }

    #[test]
    fn ray_exit_is_zero_when_no_circle_is_hit() {
        // Already clear of every circle.
        let behind_and_ahead = [Vec3::new(-5.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0)];
        assert_eq!(
            ray_exit_distance(Vec3::ZERO, Vec3::RIGHT, &behind_and_ahead, 1.0),
            0.0
        );
        // A circle beside the ray is never entered.
        let beside = [Vec3::new(1.0, 5.0, 0.0)];
        assert_eq!(
            ray_exit_distance(Vec3::ZERO, Vec3::RIGHT, &beside, 1.0),
            0.0
        );
        // No circles at all.
        assert_eq!(ray_exit_distance(Vec3::ZERO, Vec3::RIGHT, &[], 1.0), 0.0);
    }

    #[test]
    fn waiting_vehicle_never_snaps_back_past_stop_line() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 10.0), true);
        network.add_node(3, Vec3::new(0.0, 0.0, 110.0), false);
        network.add_lane(10, 1, 2, 30.0);
        network.add_lane(20, 2, 3, 30.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // Block the exit so no right-of-way is granted.
        manager
            .vehicles
            .push(test_vehicle(9, 20, 3, Vec3::new(0.875, 0.0, 10.0), 0.0));
        // Waiter is already beyond the stop line (short approach).
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 9.0), 5.0));

        let start_z = manager.vehicles[1].position.z;
        let mut min_z = start_z;
        for _ in 0..30 {
            manager.update_vehicles(DT);
            min_z = min_z.min(manager.vehicles[1].position.z);
        }
        assert!(
            min_z >= start_z - 0.05,
            "waiter snapped back from {start_z} to {min_z}"
        );
    }

    #[test]
    fn non_finite_and_huge_dt_are_sanitized() {
        let network = long_straight_network(1000.0);
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 10.0), 13.0));

        manager.vehicles[0].update(f32::INFINITY, &manager.road_network);
        assert!(is_finite(manager.vehicles[0].position));
        assert!((manager.vehicles[0].position.z - 10.0).abs() < 1.0e-3);

        manager.vehicles[0].update(1.0e30, &manager.road_network);
        assert!(is_finite(manager.vehicles[0].position));
        assert!(
            manager.vehicles[0].position.z < 20.0,
            "huge dt tunnelled to {}",
            manager.vehicles[0].position.z
        );

        manager.update(f32::NAN, Vec3::new(0.0, 0.0, 50.0), Vec3::FORWARD);
        assert!(manager.spawn_timer.is_finite());
        assert!(manager.vehicles.iter().all(|v| is_finite(v.position)));
    }

    #[test]
    fn nan_dt_does_not_poison_spawning() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let player = Vec3::new(0.0, 0.0, 50.0);
        for _ in 0..30 {
            manager.update(DT, player, Vec3::FORWARD);
        }
        manager.update(f32::NAN, player, Vec3::FORWARD);
        for _ in 0..120 {
            manager.update(DT, player, Vec3::FORWARD);
        }
        assert!(manager.spawn_timer.is_finite());
        assert!(manager.vehicle_count() > 0, "vehicles stopped spawning");
        assert!(
            manager.pedestrian_count() > 0,
            "pedestrians stopped spawning"
        );
    }

    #[test]
    fn non_finite_geometry_does_not_panic() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::new(f32::NAN, 0.0, 0.0), false);
        network.add_node(2, Vec3::ZERO, false);
        network.add_lane(10, 1, 2, f32::NAN);
        network.add_lane(11, 2, 1, -10.0);
        assert!(network
            .find_nearest_lane(Vec3::new(f32::NAN, 0.0, 0.0))
            .is_none());

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::ZERO, 5.0));
        manager.update(DT, Vec3::ZERO, Vec3::FORWARD);
        assert!(manager
            .vehicles
            .iter()
            .all(|v| is_finite(v.position) && v.speed.is_finite()));
    }

    #[test]
    fn head_on_pedestrians_sidestep() {
        let mut a = test_ped(1, Vec3::new(-5.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 0.0));
        let mut b = test_ped(2, Vec3::new(5.0, 0.0, 0.0), Vec3::new(-5.0, 0.0, 0.0));
        let mut min_distance = f32::MAX;
        for _ in 0..600 {
            let state = vec![(a.position, a.id), (b.position, b.id)];
            a.step(DT, &state, 0, &[], None);
            let state = vec![(a.position, a.id), (b.position, b.id)];
            b.step(DT, &state, 1, &[], None);
            min_distance = min_distance.min((a.position - b.position).length());
        }
        assert!(
            min_distance > 0.3,
            "head-on pedestrians passed through ({min_distance})"
        );
    }

    #[test]
    fn sidewalk_direction_fades_for_perpendicular_targets() {
        let network = straight_network();
        let position = Vec3::new(2.65, 0.0, 50.0);
        let along =
            sidewalk_hint_with_zones(&network, &[], position, Vec3::new(2.65, 0.0, 100.0)).unwrap();
        assert!(
            along.direction.z > 0.9,
            "along-lane pull {:?}",
            along.direction
        );
        let across =
            sidewalk_hint_with_zones(&network, &[], position, Vec3::new(50.0, 0.0, 50.0)).unwrap();
        assert!(
            across.direction.length() < 0.1,
            "perpendicular pull {:?}",
            across.direction
        );
    }

    #[test]
    fn nan_nearest_lane_is_deterministic() {
        for _ in 0..10 {
            let network = straight_network();
            assert!(network
                .find_nearest_lane(Vec3::new(f32::NAN, 0.0, 0.0))
                .is_none());
        }
    }

    #[test]
    fn spawn_annulus_is_checked_after_clamping() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 2, 50.0);
        let config = PopulationConfig {
            spawn_inner_radius: 90.0,
            spawn_outer_radius: 101.0,
            despawn_radius: 200.0,
            max_vehicles: 5,
            max_pedestrians: 5,
        };
        let mut manager = PopulationManager::new(config, network);
        // The player is 100 m past the lane end: the pre-clamp closest point is
        // inside the annulus but the clamped spawn position is not.
        manager.attempt_spawn(Vec3::new(0.0, 0.0, 200.0), Vec3::FORWARD);
        assert_eq!(
            manager.vehicle_count(),
            0,
            "spawned outside the annulus after clamping"
        );
    }

    #[test]
    fn pedestrian_spawn_respects_the_annulus() {
        let network = straight_network();
        let config = PopulationConfig {
            spawn_inner_radius: 25.0,
            spawn_outer_radius: 25.5,
            despawn_radius: 100.0,
            max_vehicles: 0,
            max_pedestrians: 5,
        };
        let mut manager = PopulationManager::new(config, network);
        let player = Vec3::ZERO;
        manager.attempt_spawn(player, Vec3::FORWARD);
        for ped in &manager.pedestrians {
            let distance = (ped.position - player).length();
            assert!(
                (25.0..=25.5).contains(&distance),
                "pedestrian spawned at {distance} outside the annulus"
            );
        }

        // A comfortable annulus still spawns a pedestrian.
        let config = PopulationConfig {
            spawn_inner_radius: 25.0,
            spawn_outer_radius: 60.0,
            despawn_radius: 100.0,
            max_vehicles: 0,
            max_pedestrians: 5,
        };
        let mut manager = PopulationManager::new(config, straight_network());
        manager.attempt_spawn(player, Vec3::FORWARD);
        assert_eq!(manager.pedestrian_count(), 1);
    }

    #[test]
    fn vehicle_spawn_avoids_pedestrians() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let player = Vec3::new(0.0, 0.0, 50.0);
        let candidate = player
            + Vec3::FORWARD
                * ((manager.config.spawn_inner_radius + manager.config.spawn_outer_radius) * 0.5);
        manager
            .pedestrians
            .push(test_ped(1, candidate, candidate + Vec3::FORWARD * 10.0));

        manager.attempt_spawn(player, Vec3::FORWARD);
        assert!(
            manager
                .vehicles
                .iter()
                .all(|v| (v.position - candidate).length() > 1.0),
            "vehicle spawned on top of a pedestrian"
        );
    }

    #[test]
    fn vehicle_spawn_keeps_intersection_exit_clear() {
        let mut network = RoadNetwork::new();
        network.add_node(0, Vec3::ZERO, true);
        network.add_node(1, Vec3::new(0.0, 0.0, -20.0), false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 0, 40.0);
        network.add_lane(20, 0, 2, 40.0); // exit lane

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // The forward annulus point lands 10 m into the exit lane, inside the
        // clearance a reservation holder needs to release the intersection.
        let player = Vec3::new(0.0, 0.0, -62.5);
        manager.attempt_spawn(player, Vec3::FORWARD);
        assert_eq!(
            manager.vehicle_count(),
            0,
            "spawned inside the intersection exit clearance"
        );
    }

    #[test]
    fn spawn_ids_never_collide_with_seeded_entities() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // Seed entities with the ids the allocator would hand out next.
        manager
            .vehicles
            .push(test_vehicle(1000, 10, 2, Vec3::new(0.875, 0.0, 0.0), 0.0));
        manager.pedestrians.push(test_ped(
            1001,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 10.0),
        ));

        manager.attempt_spawn(Vec3::new(0.0, 0.0, 50.0), Vec3::FORWARD);

        let mut ids: Vec<u64> = manager
            .vehicles
            .iter()
            .map(|v| v.id)
            .chain(manager.pedestrians.iter().map(|p| p.id))
            .collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "duplicate entity ids");
        assert!(manager.vehicles.iter().any(|v| v.id > 1001));
    }

    #[test]
    fn wander_bearing_changes_between_arrivals() {
        let position = Vec3::new(3.0, 0.0, 7.0);
        let mut ped = test_ped(7, position, position);
        ped.update(DT);
        let first = (ped.wander_target - position).normalize();

        let second_origin = ped.wander_target;
        ped.position = second_origin;
        ped.wander_target = second_origin;
        ped.update(DT);
        let second = (ped.wander_target - second_origin).normalize();

        assert!(
            first.dot(&second) < 0.999,
            "wander bearing repeated ({first:?} then {second:?})"
        );
    }

    #[test]
    fn degenerate_lane_does_not_suppress_spawn() {
        let mut network = RoadNetwork::new();
        network.add_node(10, Vec3::new(0.0, 0.0, 72.5), false);
        network.add_node(11, Vec3::new(30.0, 0.0, 0.0), false);
        network.add_node(12, Vec3::new(30.0, 0.0, 200.0), false);
        network.add_lane(5, 10, 10, 50.0); // zero length at the candidate point
        network.add_lane(6, 11, 12, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager.attempt_spawn(Vec3::ZERO, Vec3::FORWARD);
        assert_eq!(manager.vehicle_count(), 1);
        assert_eq!(manager.vehicles[0].current_lane_id, 6);
    }

    #[test]
    fn readding_a_lane_under_a_new_start_node_does_not_leave_a_stale_exit() {
        let mut network = RoadNetwork::new();
        network.add_node(0, Vec3::ZERO, false);
        network.add_node(1, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_node(2, Vec3::new(500.0, 0.0, 0.0), false);
        network.add_node(3, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_lane(9, 0, 1, 50.0);
        network.add_lane(10, 1, 3, 50.0);
        // Re-add lane 10 starting somewhere else: node 1 must stop advertising it.
        network.add_lane(10, 2, 3, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 9, 1, Vec3::new(0.875, 0.0, 99.9), 10.0));
        for _ in 0..20 {
            manager.update_vehicles(DT);
        }
        let vehicle = &manager.vehicles[0];
        assert_eq!(
            vehicle.current_lane_id, 9,
            "vehicle followed a stale lane registration"
        );
        assert!(
            vehicle.position.x.abs() < 1.0,
            "vehicle teleported to {:?}",
            vehicle.position
        );
    }

    #[test]
    fn degenerate_lane_recovery_keeps_gap_and_right_of_way() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::ZERO, false);
        network.add_node(3, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_lane(10, 1, 2, 50.0); // zero length
        network.add_lane(20, 2, 3, 50.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::ZERO, 5.0));
        manager
            .vehicles
            .push(test_vehicle(2, 20, 3, Vec3::new(0.875, 0.0, 1.0), 0.0));
        manager.update_vehicles(DT);

        assert_eq!(
            manager.vehicles[0].current_lane_id, 10,
            "recovered into a lane that has no room"
        );
        assert_eq!(
            manager.vehicles[0].position,
            Vec3::ZERO,
            "recovery moved the vehicle despite the leader"
        );
    }

    #[test]
    fn non_finite_player_position_does_not_wipe_the_population() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 10.0), 0.0));
        manager.pedestrians.push(test_ped(
            2,
            Vec3::new(0.0, 0.0, 20.0),
            Vec3::new(0.0, 0.0, 30.0),
        ));

        manager.update(DT, Vec3::new(f32::NAN, 0.0, 0.0), Vec3::FORWARD);
        assert_eq!(manager.vehicle_count(), 1, "NaN origin despawned vehicles");
        assert_eq!(
            manager.pedestrian_count(),
            1,
            "NaN origin despawned pedestrians"
        );
    }

    #[test]
    fn zero_speed_limit_holder_does_not_starve_the_intersection() {
        let mut network = RoadNetwork::new();
        network.add_node(0, Vec3::ZERO, true);
        network.add_node(1, Vec3::new(0.0, 0.0, -100.0), false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_node(5, Vec3::new(0.0, 0.0, -200.0), false);
        network.add_node(6, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_lane(10, 1, 0, 0.0); // closed approach: can never cross
        network.add_lane(11, 2, 0, 40.0);
        network.add_lane(20, 0, 5, 40.0);
        network.add_lane(21, 0, 6, 40.0);

        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        // The closed-lane vehicle is nearer the id tie-break and would be
        // granted first, then hold the reservation forever.
        place_on_lane(&mut manager, 1, 10, 90.0, 0.0);
        place_on_lane(&mut manager, 2, 11, 90.0, 10.0);
        for _ in 0..1800 {
            manager.update_vehicles(DT);
        }
        let other = manager.vehicles.iter().find(|v| v.id == 2).unwrap();
        assert_ne!(
            other.current_lane_id, 11,
            "the intersection starved behind a vehicle that can never move"
        );
    }

    #[test]
    fn readding_node_preserves_connected_lanes() {
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        network.add_node(3, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_lane(10, 1, 2, 50.0);
        network.add_lane(11, 2, 3, 50.0);
        assert!(network
            .nodes
            .get(&2)
            .unwrap()
            .connected_lane_ids
            .contains(&11));

        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        assert!(
            network
                .nodes
                .get(&2)
                .unwrap()
                .connected_lane_ids
                .contains(&11),
            "re-adding a node wiped its lanes"
        );
        assert_eq!(choose_next_lane(&network, 10), Some(11));

        // A lane added before its start node is still discoverable.
        let mut network = RoadNetwork::new();
        network.add_node(1, Vec3::ZERO, false);
        network.add_node(3, Vec3::new(0.0, 0.0, 200.0), false);
        network.add_lane(10, 1, 2, 50.0);
        network.add_lane(11, 2, 3, 50.0);
        network.add_node(2, Vec3::new(0.0, 0.0, 100.0), false);
        assert_eq!(choose_next_lane(&network, 10), Some(11));
    }

    // --- Authored conversion, sidewalk zones and ambient callbacks ------

    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::rc::Rc;

    /// Four-way crossroads authored as nodes and directed lanes, with one
    /// sidewalk zone on a southern approach.
    fn authored_crossroads() -> AuthoredRoadGraph {
        let mut authored = AuthoredRoadGraph::default();
        let nodes = [
            (0u32, Vec3::ZERO, true),
            (1, Vec3::new(0.0, 0.0, -60.0), false),
            (2, Vec3::new(0.0, 0.0, 60.0), false),
            (3, Vec3::new(-60.0, 0.0, 0.0), false),
            (4, Vec3::new(60.0, 0.0, 0.0), false),
            (5, Vec3::new(0.0, 0.0, -140.0), false),
            (6, Vec3::new(0.0, 0.0, 140.0), false),
            (7, Vec3::new(-140.0, 0.0, 0.0), false),
            (8, Vec3::new(140.0, 0.0, 0.0), false),
        ];
        for (id, position, is_intersection) in nodes {
            authored.nodes.push(AuthoredRoadNode {
                id,
                position,
                is_intersection,
            });
        }
        let lanes = [
            (10u32, 1u32, 0u32),
            (11, 2, 0),
            (12, 3, 0),
            (13, 4, 0),
            (20, 0, 5),
            (21, 0, 6),
            (22, 0, 7),
            (23, 0, 8),
        ];
        for (id, start_node, end_node) in lanes {
            authored.lanes.push(AuthoredRoadLane {
                id,
                start_node,
                end_node,
                speed_limit_kmh: 40.0,
                width: 3.5,
            });
        }
        authored.sidewalks.push(SidewalkZone {
            id: 100,
            lane_id: 10,
            side: SidewalkSide::Right,
            start: 0.0,
            end: 60.0,
            width: 2.0,
        });
        authored
    }

    #[test]
    fn authored_crossroads_converts_to_road_network() {
        let authored = authored_crossroads();
        let converted = authored.convert();

        assert_eq!(converted.report, RoadConversionReport::default());
        assert_eq!(converted.network.nodes.len(), 9);
        assert_eq!(converted.network.lanes.len(), 8);
        assert_eq!(converted.sidewalks.len(), 1);

        let centre = converted.network.nodes.get(&0).unwrap();
        assert!(centre.is_intersection);
        assert_eq!(centre.position, Vec3::ZERO);
        assert_eq!(
            centre.connected_lane_ids.len(),
            4,
            "every approach must register on the centre node"
        );

        let lane = converted.network.lanes.get(&10).unwrap();
        assert_eq!(lane.width, 3.5);
        assert!((lane.speed_limit_mps() - 40.0 / 3.6).abs() < 1.0e-6);
        for lane_id in [10u32, 11, 12, 13] {
            assert!(
                choose_next_lane(&converted.network, lane_id).is_some(),
                "approach {lane_id} has no exit"
            );
        }

        // The manager keeps the converted sidewalk zones for pedestrian hints.
        let manager = PopulationManager::from_authored(PopulationConfig::default(), &authored);
        assert_eq!(manager.sidewalks(), converted.sidewalks.as_slice());
    }

    #[test]
    fn authored_conversion_hostile_input_policy_is_pinned() {
        let mut authored = AuthoredRoadGraph::default();
        // Duplicate node: the last finite position wins...
        authored.nodes.push(AuthoredRoadNode {
            id: 1,
            position: Vec3::ZERO,
            is_intersection: false,
        });
        authored.nodes.push(AuthoredRoadNode {
            id: 1,
            position: Vec3::new(0.0, 0.0, 5.0),
            is_intersection: true,
        });
        // ...and a later non-finite definition keeps it while updating the flag.
        authored.nodes.push(AuthoredRoadNode {
            id: 1,
            position: Vec3::new(f32::NAN, 0.0, 0.0),
            is_intersection: false,
        });
        // A node that never had a finite position is rejected.
        authored.nodes.push(AuthoredRoadNode {
            id: 2,
            position: Vec3::new(0.0, f32::NAN, 0.0),
            is_intersection: false,
        });
        authored.nodes.push(AuthoredRoadNode {
            id: 3,
            position: Vec3::new(0.0, 0.0, 100.0),
            is_intersection: false,
        });
        authored.nodes.push(AuthoredRoadNode {
            id: 4,
            position: Vec3::new(0.0, 0.0, 100.0),
            is_intersection: false,
        });

        // Same endpoint node: zero length.
        authored.lanes.push(AuthoredRoadLane {
            id: 10,
            start_node: 1,
            end_node: 1,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });
        // Coincident endpoints: zero length.
        authored.lanes.push(AuthoredRoadLane {
            id: 11,
            start_node: 3,
            end_node: 4,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });
        // Missing endpoint.
        authored.lanes.push(AuthoredRoadLane {
            id: 12,
            start_node: 1,
            end_node: 99,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });
        // Non-finite speed limit and width.
        authored.lanes.push(AuthoredRoadLane {
            id: 13,
            start_node: 1,
            end_node: 3,
            speed_limit_kmh: f32::NAN,
            width: f32::NAN,
        });
        // Negative speed limit.
        authored.lanes.push(AuthoredRoadLane {
            id: 14,
            start_node: 3,
            end_node: 1,
            speed_limit_kmh: -20.0,
            width: 4.0,
        });
        // Valid lane.
        authored.lanes.push(AuthoredRoadLane {
            id: 15,
            start_node: 1,
            end_node: 3,
            speed_limit_kmh: 50.0,
            width: 4.0,
        });

        authored.sidewalks.push(SidewalkZone {
            id: 1,
            lane_id: 99,
            side: SidewalkSide::Right,
            start: 0.0,
            end: 10.0,
            width: 2.0,
        });
        authored.sidewalks.push(SidewalkZone {
            id: 2,
            lane_id: 15,
            side: SidewalkSide::Right,
            start: 10.0,
            end: 0.0,
            width: 2.0,
        });
        authored.sidewalks.push(SidewalkZone {
            id: 3,
            lane_id: 15,
            side: SidewalkSide::Left,
            start: 0.0,
            end: 10.0,
            width: f32::INFINITY,
        });
        // Valid but over-long: clamped to the lane span.
        authored.sidewalks.push(SidewalkZone {
            id: 4,
            lane_id: 15,
            side: SidewalkSide::Right,
            start: -5.0,
            end: 1.0e9,
            width: 2.0,
        });

        let converted = authored.convert();
        assert_eq!(converted.report.merged_nodes, 2, "duplicate ids are merged");
        assert_eq!(converted.report.rejected_nodes, 1);
        assert_eq!(converted.report.rejected_lanes, 3);
        assert_eq!(converted.report.clamped_speed_limits, 2);
        assert_eq!(converted.report.rejected_sidewalks, 3);

        let node = converted.network.nodes.get(&1).unwrap();
        assert_eq!(node.position, Vec3::new(0.0, 0.0, 5.0));
        assert!(!node.is_intersection);
        assert!(!converted.network.nodes.contains_key(&2));

        for rejected in [10u32, 11, 12] {
            assert!(
                !converted.network.lanes.contains_key(&rejected),
                "lane {rejected} should have been rejected"
            );
        }
        let clamped = converted.network.lanes.get(&13).unwrap();
        assert_eq!(clamped.speed_limit_mps(), 0.0);
        assert_eq!(clamped.width, DEFAULT_LANE_WIDTH);
        let negative = converted.network.lanes.get(&14).unwrap();
        assert_eq!(negative.speed_limit_mps(), 0.0);
        assert_eq!(negative.width, 4.0);
        let valid = converted.network.lanes.get(&15).unwrap();
        assert!((valid.speed_limit_mps() - 50.0 / 3.6).abs() < 1.0e-6);

        assert_eq!(converted.sidewalks.len(), 1);
        let zone = converted.sidewalks[0];
        assert_eq!(zone.start, 0.0);
        assert!((zone.end - 95.0).abs() < 1.0e-3, "zone end {}", zone.end);
    }

    #[test]
    fn set_sidewalks_rejects_hostile_zones_like_conversion() {
        let mut authored = AuthoredRoadGraph::default();
        authored.nodes.push(AuthoredRoadNode {
            id: 1,
            position: Vec3::ZERO,
            is_intersection: false,
        });
        authored.nodes.push(AuthoredRoadNode {
            id: 2,
            position: Vec3::new(0.0, 0.0, 100.0),
            is_intersection: false,
        });
        // Non-finite lane origin: conversion rejects the node, so the lane and
        // every zone authored on it never reach the network.
        authored.nodes.push(AuthoredRoadNode {
            id: 3,
            position: Vec3::new(f32::NAN, 0.0, 0.0),
            is_intersection: false,
        });
        authored.lanes.push(AuthoredRoadLane {
            id: 10,
            start_node: 1,
            end_node: 2,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });
        authored.lanes.push(AuthoredRoadLane {
            id: 11,
            start_node: 1,
            end_node: 3,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });

        let zone = |id, lane_id, side, start, end, width| SidewalkZone {
            id,
            lane_id,
            side,
            start,
            end,
            width,
        };
        authored.sidewalks.extend([
            // NaN span origin / end / width.
            zone(1, 10, SidewalkSide::Right, f32::NAN, 10.0, 2.0),
            zone(2, 10, SidewalkSide::Right, 0.0, f32::NAN, 2.0),
            zone(3, 10, SidewalkSide::Right, 0.0, 10.0, f32::NAN),
            // Lane origin is NaN.
            zone(4, 11, SidewalkSide::Right, 0.0, 10.0, 2.0),
            // Missing lane.
            zone(5, 99, SidewalkSide::Right, 0.0, 10.0, 2.0),
            // Empty span, non-positive width.
            zone(6, 10, SidewalkSide::Right, 10.0, 0.0, 2.0),
            zone(7, 10, SidewalkSide::Right, 0.0, 10.0, 0.0),
            // Valid but over-long: clamped exactly like conversion.
            zone(8, 10, SidewalkSide::Right, -5.0, 1.0e9, 2.0),
            // Plain valid zone.
            zone(9, 10, SidewalkSide::Left, 10.0, 20.0, 1.0),
        ]);

        let converted = authored.convert();
        let mut manager =
            PopulationManager::new(PopulationConfig::default(), converted.network.clone());
        let report = manager.set_sidewalks(authored.sidewalks.clone());

        assert_eq!(
            report,
            SidewalkZoneReport {
                accepted: 2,
                rejected: 7
            }
        );
        assert_eq!(report.accepted, converted.sidewalks.len());
        assert_eq!(report.rejected, converted.report.rejected_sidewalks);
        assert_eq!(manager.sidewalks(), converted.sidewalks.as_slice());

        // Nothing hostile is stored: every kept zone is finite, positive and
        // inside its lane span.
        for zone in manager.sidewalks() {
            assert!(zone.start.is_finite() && zone.end.is_finite() && zone.width.is_finite());
            assert!(zone.width > 0.0 && zone.end > zone.start);
        }
        let clamped = manager
            .sidewalks()
            .iter()
            .find(|zone| zone.id == 8)
            .unwrap();
        assert_eq!(clamped.start, 0.0);
        assert_eq!(clamped.end, 100.0, "over-long span is clamped to the lane");
    }

    #[test]
    fn set_sidewalks_replaces_zones_and_hints_match_conversion() {
        let authored = authored_crossroads();
        let converted = authored.convert();
        let mut manager =
            PopulationManager::new(PopulationConfig::default(), converted.network.clone());

        let report = manager.set_sidewalks(converted.sidewalks.clone());
        assert_eq!(
            report,
            SidewalkZoneReport {
                accepted: 1,
                rejected: 0
            }
        );
        assert_eq!(manager.sidewalks(), converted.sidewalks.as_slice());

        // A valid zone produces the same pedestrian hint on both paths.
        let position = Vec3::new(0.5, 0.0, -30.0);
        let target = Vec3::new(5.0, 0.0, -20.0);
        let from_manager =
            sidewalk_hint_with_zones(&manager.road_network, manager.sidewalks(), position, target)
                .unwrap();
        let from_convert =
            sidewalk_hint_with_zones(&converted.network, &converted.sidewalks, position, target)
                .unwrap();
        assert_eq!(from_manager.point, from_convert.point);
        assert_eq!(from_manager.direction, from_convert.direction);

        // Replacement, not merge: a hostile batch clears the stored zones and
        // the report says what happened.
        let report = manager.set_sidewalks(vec![SidewalkZone {
            id: 1,
            lane_id: 10,
            side: SidewalkSide::Right,
            start: f32::NAN,
            end: 10.0,
            width: 2.0,
        }]);
        assert_eq!(
            report,
            SidewalkZoneReport {
                accepted: 0,
                rejected: 1
            }
        );
        assert!(manager.sidewalks().is_empty());
    }

    #[test]
    fn authored_sidewalk_zone_sets_pedestrian_hint() {
        let mut authored = AuthoredRoadGraph::default();
        authored.nodes.push(AuthoredRoadNode {
            id: 1,
            position: Vec3::ZERO,
            is_intersection: false,
        });
        authored.nodes.push(AuthoredRoadNode {
            id: 2,
            position: Vec3::new(0.0, 0.0, 100.0),
            is_intersection: false,
        });
        authored.lanes.push(AuthoredRoadLane {
            id: 10,
            start_node: 1,
            end_node: 2,
            speed_limit_kmh: 50.0,
            width: 3.5,
        });
        authored.sidewalks.push(SidewalkZone {
            id: 7,
            lane_id: 10,
            side: SidewalkSide::Right,
            start: 0.0,
            end: 100.0,
            width: 4.0,
        });
        authored.sidewalks.push(SidewalkZone {
            id: 8,
            lane_id: 10,
            side: SidewalkSide::Left,
            start: 0.0,
            end: 100.0,
            width: 1.0,
        });

        let converted = authored.convert();
        let target = Vec3::new(0.0, 0.0, 100.0);
        let left = sidewalk_hint_with_zones(
            &converted.network,
            &converted.sidewalks,
            Vec3::new(-0.5, 0.0, 50.0),
            target,
        )
        .unwrap();
        assert!(
            (left.point.x - -(3.5 * 0.5 + 1.0 * 0.5)).abs() < 1.0e-4,
            "left hint {:?}",
            left.point
        );
        let right = sidewalk_hint_with_zones(
            &converted.network,
            &converted.sidewalks,
            Vec3::new(0.5, 0.0, 50.0),
            target,
        )
        .unwrap();
        assert!(
            (right.point.x - (3.5 * 0.5 + 4.0 * 0.5)).abs() < 1.0e-4,
            "right hint {:?}",
            right.point
        );
        // Without zones the old kerb offset is unchanged.
        let fallback =
            sidewalk_hint_with_zones(&converted.network, &[], Vec3::new(0.5, 0.0, 50.0), target)
                .unwrap();
        assert!((fallback.point.x - (3.5 * 0.5 + SIDEWALK_OFFSET)).abs() < 1.0e-4);
    }

    /// What a game-owned ambient list recorded through the callbacks.
    #[derive(Default)]
    struct AmbientList {
        live: BTreeSet<AmbientEntity>,
        spawned: Vec<AmbientEntity>,
        despawned: Vec<AmbientEntity>,
        /// Every entity id ever spawned: an id may never come back.
        ever: BTreeSet<u64>,
        /// Spawn candidates the observer was asked about and refused.
        refused: usize,
    }

    struct SharedObserver {
        list: Rc<RefCell<AmbientList>>,
        refuse: bool,
    }

    impl AmbientPopulationObserver for SharedObserver {
        fn on_spawn(&mut self, spawn: AmbientSpawn<'_>) -> bool {
            if self.refuse {
                self.list.borrow_mut().refused += 1;
                return false;
            }
            let entity = spawn.entity();
            let mut list = self.list.borrow_mut();
            assert!(
                list.ever.insert(entity.id()),
                "an entity id was reused: {entity:?}"
            );
            assert!(
                list.live.insert(entity),
                "spawned a live entity twice: {entity:?}"
            );
            list.spawned.push(entity);
            true
        }

        fn on_despawn(&mut self, entity: AmbientEntity) {
            let mut list = self.list.borrow_mut();
            assert!(
                list.live.remove(&entity),
                "despawned an entity that was not live: {entity:?}"
            );
            list.despawned.push(entity);
        }
    }

    fn shared_observer(refuse: bool) -> (Rc<RefCell<AmbientList>>, SharedObserver) {
        let list = Rc::new(RefCell::new(AmbientList::default()));
        (list.clone(), SharedObserver { list, refuse })
    }

    /// Half width of a vehicle body used by the overlap check (m).
    const VEHICLE_HALF_WIDTH: f32 = 0.875;

    /// Exact separating-axis test between two vehicle rectangles: a half
    /// [`VEHICLE_LENGTH`] box along the heading and [`VEHICLE_HALF_WIDTH`]
    /// across it. Touching edges (the two-way lane offset case) do not count
    /// as an overlap, so this catches real intersections of bodies rather than
    /// flagging perpendicular pass-bys.
    fn vehicles_overlap(a: &AmbientVehicle, b: &AmbientVehicle, network: &RoadNetwork) -> bool {
        let half_length = VEHICLE_LENGTH * 0.5;
        let heading_a = vehicle_heading(a, network);
        let heading_b = vehicle_heading(b, network);
        let right_a = right_of(heading_a);
        let right_b = right_of(heading_b);
        let delta = b.position - a.position;
        for axis in [heading_a, right_a, heading_b, right_b] {
            let extent_a = half_length * heading_a.dot(&axis).abs()
                + VEHICLE_HALF_WIDTH * right_a.dot(&axis).abs();
            let extent_b = half_length * heading_b.dot(&axis).abs()
                + VEHICLE_HALF_WIDTH * right_b.dot(&axis).abs();
            if delta.dot(&axis).abs() >= extent_a + extent_b - 1.0e-3 {
                return false;
            }
        }
        true
    }

    #[test]
    fn crossroads_fixture_spawns_without_overlap_or_deadlock_and_round_trips_ambient_list() {
        let converted = authored_crossroads().convert();
        let config = PopulationConfig {
            spawn_inner_radius: 35.0,
            spawn_outer_radius: 110.0,
            despawn_radius: 140.0,
            max_vehicles: 20,
            max_pedestrians: 20,
        };
        let mut manager = PopulationManager::new(config, converted.network);
        let (list, observer) = shared_observer(false);
        manager.set_observer(Some(Box::new(observer)));

        // Queue two vehicles on every approach so the intersection has real
        // contention while the spawner keeps adding and removing traffic.
        let seeded: Vec<u64> = (1..=8).collect();
        let mut id = 1;
        for lane_id in [10u32, 11, 12, 13] {
            for progress in [5.0f32, 30.0] {
                place_on_lane(&mut manager, id, lane_id, progress, 8.0 + id as f32 * 0.5);
                id += 1;
            }
        }
        // Seeded entities bypass the callbacks, so mirror them in the list.
        for id in &seeded {
            list.borrow_mut().live.insert(AmbientEntity::Vehicle(*id));
        }

        let exit_lanes = [20u32, 21, 22, 23];
        let mut crossed: HashMap<u64, bool> = seeded.iter().map(|id| (*id, false)).collect();
        let mut held: HashMap<(u32, u64), usize> = HashMap::new();

        for step in 0..5400 {
            manager.update(DT, Vec3::ZERO, Vec3::FORWARD);

            // The game-owned list stays exactly in sync with the manager.
            let expected: BTreeSet<AmbientEntity> = manager.ambient_entities().collect();
            let live = list.borrow().live.clone();
            assert_eq!(live, expected, "ambient list diverged at step {step}");

            for i in 0..manager.vehicles.len() {
                for j in (i + 1)..manager.vehicles.len() {
                    assert!(
                        !vehicles_overlap(
                            &manager.vehicles[i],
                            &manager.vehicles[j],
                            &manager.road_network
                        ),
                        "vehicles {} and {} overlap at step {step}",
                        manager.vehicles[i].id,
                        manager.vehicles[j].id
                    );
                }
            }

            let occupants = manager
                .vehicles
                .iter()
                .filter(|vehicle| vehicle.position.length() < INTERSECTION_CELL_RADIUS)
                .count();
            assert!(
                occupants <= 1,
                "{occupants} vehicles in the intersection cell at step {step}"
            );

            // A reservation that never changes holder is a deadlock.
            let mut present = Vec::new();
            for (node, vehicle) in &manager.intersection_reservations {
                let pair = (*node, *vehicle);
                present.push(pair);
                let count = held.entry(pair).or_insert(0);
                *count += 1;
                assert!(*count < 2400, "reservation {pair:?} held for {count} steps");
            }
            held.retain(|pair, _| present.contains(pair));

            for vehicle in &manager.vehicles {
                if exit_lanes.contains(&vehicle.current_lane_id) {
                    if let Some(flag) = crossed.get_mut(&vehicle.id) {
                        *flag = true;
                    }
                }
            }
        }

        assert!(
            crossed.values().all(|crossed| *crossed),
            "a seeded vehicle never crossed: {crossed:?}"
        );
        let list = list.borrow();
        assert!(!list.spawned.is_empty(), "no spawns were observed");
        assert!(!list.despawned.is_empty(), "no despawns were observed");
        for entity in &list.spawned {
            let live = list.live.contains(entity);
            let despawned = list.despawned.contains(entity);
            assert!(
                live ^ despawned,
                "{entity:?} live={live} despawned={despawned}"
            );
        }
    }

    #[test]
    fn refused_spawn_leaves_population_and_id_unchanged() {
        let network = straight_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let (list, observer) = shared_observer(true);
        manager.set_observer(Some(Box::new(observer)));

        let player = Vec3::new(0.0, 0.0, 50.0);
        let id_before = manager.next_entity_id;
        manager.attempt_spawn(player, Vec3::FORWARD);
        manager.attempt_spawn(player, Vec3::FORWARD);

        assert_eq!(manager.vehicle_count(), 0);
        assert_eq!(manager.pedestrian_count(), 0);
        assert_eq!(
            manager.next_entity_id, id_before,
            "a refusal must not consume an id"
        );
        assert!(list.borrow().spawned.is_empty());

        // An accepting observer receives the same ids the refusals proposed.
        let (accepted, observer) = shared_observer(false);
        manager.set_observer(Some(Box::new(observer)));
        manager.attempt_spawn(player, Vec3::FORWARD);
        assert_eq!(manager.vehicle_count(), 1);
        assert_eq!(manager.pedestrian_count(), 1);
        let accepted = accepted.borrow();
        assert_eq!(accepted.spawned[0], AmbientEntity::Vehicle(id_before));
        assert_eq!(
            accepted.spawned[1],
            AmbientEntity::Pedestrian(id_before + 1)
        );
    }

    #[test]
    fn despawn_callbacks_report_every_removal() {
        let network = long_straight_network(2000.0);
        let config = PopulationConfig {
            despawn_radius: 100.0,
            max_vehicles: 1,
            max_pedestrians: 0,
            ..PopulationConfig::default()
        };
        let mut manager = PopulationManager::new(config, network);
        let (list, observer) = shared_observer(false);
        manager.set_observer(Some(Box::new(observer)));

        // Kept: inside the despawn radius and within capacity.
        manager
            .vehicles
            .push(test_vehicle(1, 10, 2, Vec3::new(0.875, 0.0, 10.0), 0.0));
        // Removed by the despawn radius.
        manager
            .vehicles
            .push(test_vehicle(2, 10, 2, Vec3::new(0.875, 0.0, 500.0), 0.0));
        // Removed by capacity eviction: farther from the player than id 1.
        manager
            .vehicles
            .push(test_vehicle(3, 10, 2, Vec3::new(0.875, 0.0, 60.0), 0.0));
        // The seeded entities were added directly, so mirror them in the
        // game-owned list the observer tracks.
        for id in [1u64, 2, 3] {
            list.borrow_mut().live.insert(AmbientEntity::Vehicle(id));
        }

        manager.update(0.0, Vec3::ZERO, Vec3::FORWARD);

        assert_eq!(manager.vehicle_count(), 1);
        assert_eq!(manager.vehicles[0].id, 1);
        let list = list.borrow();
        assert_eq!(
            list.despawned,
            vec![AmbientEntity::Vehicle(2), AmbientEntity::Vehicle(3)]
        );
        let live: BTreeSet<AmbientEntity> = [AmbientEntity::Vehicle(1)].into_iter().collect();
        assert_eq!(list.live, live);
    }

    // --- population-fuzz: deterministic model check of the manager ------
    //
    // A fixed-seed LCG drives a bounded operation sequence (update with
    // finite / NaN / negative / huge dt, player position and forward vector;
    // direct spawn attempt; lane re-registration; sidewalk zone change;
    // observer refusal toggle; capacity change; direct seed) against a
    // reference model of the manager's bookkeeping: live entity ids, each
    // vehicle's lane and f64 progress along it, the per-intersection
    // reservation holder and the game-owned spawn/despawn sets. After every
    // operation the model re-derives those from the manager's public state
    // and the observer callbacks and asserts the documented invariants.
    // The corpus is a pure function of the seed, so a failure reproduces.
    //
    // Lane mutations under live traffic are limited to the same endpoints
    // (speed limit only): the manager documents recovery for degenerate or
    // missing lanes, not re-seating vehicles on a re-aimed lane. Empty lanes
    // are fully re-registered, reversed or removed.
    // ------------------------------------------------------------------

    /// Tolerance for geometry recomputed in f64 from f32 inputs (m).
    const MODEL_EPS: f64 = 1.0e-3;

    fn model_below(state: &mut u64, n: usize) -> usize {
        (lcg_next(state) % n as u64) as usize
    }

    fn model_range(state: &mut u64, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * ((lcg_next(state) % 10_001) as f32 / 10_000.0)
    }

    /// A frame delta from the hostile end of what `update` can receive, with
    /// most draws from the sane range so traffic actually flows.
    fn model_dt(state: &mut u64) -> f32 {
        if model_below(state, 3) != 0 {
            return [1.0 / 60.0, 0.05, 0.016, 0.1, 0.25][model_below(state, 5)];
        }
        match model_below(state, 12) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => -0.5,
            4 => 0.0,
            5 => 1.0e30,
            6 => 1.0e-9,
            7 => 0.25,
            8 => 0.2,
            9 => 1.0 / 60.0,
            10 => f32::MIN_POSITIVE,
            _ => model_range(state, -1.0, 0.3),
        }
    }

    /// A player position from the hostile end of what `update` can receive,
    /// with most draws near the crossroads.
    fn model_player(state: &mut u64) -> Vec3 {
        if model_below(state, 3) != 0 {
            return match model_below(state, 3) {
                0 => Vec3::ZERO,
                _ => Vec3::new(
                    model_range(state, -70.0, 70.0),
                    0.0,
                    model_range(state, -70.0, 70.0),
                ),
            };
        }
        match model_below(state, 12) {
            0 => Vec3::new(f32::NAN, 0.0, model_range(state, -80.0, 80.0)),
            1 => Vec3::new(model_range(state, -80.0, 80.0), 0.0, f32::NAN),
            2 => Vec3::new(f32::NAN, f32::NAN, f32::NAN),
            3 => Vec3::new(3.0e38, 0.0, -3.0e38),
            4 => Vec3::new(-3.0e38, 0.0, 3.0e38),
            5 => Vec3::new(f32::INFINITY, 0.0, 0.0),
            6 => Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
            _ => Vec3::new(
                model_range(state, -120.0, 120.0),
                0.0,
                model_range(state, -120.0, 120.0),
            ),
        }
    }

    fn model_forward(state: &mut u64) -> Vec3 {
        if model_below(state, 2) == 0 {
            return match model_below(state, 4) {
                0 => Vec3::FORWARD,
                1 => Vec3::new(1.0, 0.0, 0.0),
                2 => Vec3::new(0.0, 0.0, -1.0),
                _ => Vec3::new(
                    model_range(state, -1.0, 1.0),
                    0.0,
                    model_range(state, -1.0, 1.0),
                ),
            };
        }
        match model_below(state, 8) {
            0 => Vec3::ZERO,
            1 => Vec3::new(f32::NAN, 0.0, 1.0),
            2 => Vec3::new(1.0e30, 0.0, -1.0e30),
            3 => Vec3::new(0.0, 0.0, -1.0),
            _ => Vec3::new(
                model_range(state, -1.0, 1.0),
                0.0,
                model_range(state, -1.0, 1.0),
            ),
        }
    }

    /// A span / width from the hostile end of what a sidewalk zone can carry.
    fn model_span(state: &mut u64) -> f32 {
        match model_below(state, 8) {
            0 => f32::NAN,
            1 => -5.0,
            2 => 0.0,
            3 => 1.0e9,
            4 => f32::INFINITY,
            5 => f32::MIN_POSITIVE,
            _ => model_range(state, -10.0, 80.0),
        }
    }

    /// One vehicle in the reference model: the lane it is on, its progress
    /// along that lane in f64 and the geometry generation it was measured on.
    #[derive(Clone, Copy)]
    struct ModelVehicle {
        lane: u32,
        progress: f64,
        generation: u64,
    }

    /// Independent reference model of the manager's lane and reservation
    /// bookkeeping. The spawn/despawn sets live in [`AmbientList`].
    #[derive(Default)]
    struct PopulationModel {
        vehicles: BTreeMap<u64, ModelVehicle>,
        lane_generation: HashMap<u32, u64>,
        reservations: BTreeMap<u32, u64>,
    }

    impl PopulationModel {
        fn bump_lane(&mut self, lane_id: u32) {
            *self.lane_generation.entry(lane_id).or_insert(0) += 1;
        }

        fn generation(&self, lane_id: u32) -> u64 {
            self.lane_generation.get(&lane_id).copied().unwrap_or(0)
        }
    }

    /// Corpus counters, asserted at the end so an edit cannot silently stop
    /// exercising an operation.
    #[derive(Default)]
    struct ModelCounts {
        updates: usize,
        positive_updates: usize,
        non_positive_dt: usize,
        hostile_player: usize,
        spawn_attempts: usize,
        refused_spawns: usize,
        seeds: usize,
        lane_writes: usize,
        lane_removals: usize,
        sidewalk_writes: usize,
        sidewalk_accepted: usize,
        sidewalk_rejected: usize,
        refusal_toggles: usize,
        capacity_changes: usize,
        reservation_grants: usize,
        reservation_releases: usize,
        max_vehicles: usize,
        max_pedestrians: usize,
    }

    /// Distance along a lane, its length and the signed lateral offset of
    /// `position`, evaluated independently in f64 from the node positions.
    /// `None` when the lane is missing or has no usable geometry.
    fn model_progress(
        network: &RoadNetwork,
        lane_id: u32,
        position: Vec3,
    ) -> Option<(f64, f64, f64)> {
        let lane = network.lanes.get(&lane_id)?;
        let start = network.nodes.get(&lane.start_node_id)?.position;
        let end = network.nodes.get(&lane.end_node_id)?.position;
        if !is_finite(start) || !is_finite(end) || !is_finite(position) {
            return None;
        }
        let (sx, sy, sz) = (f64::from(start.x), f64::from(start.y), f64::from(start.z));
        let (ex, ey, ez) = (f64::from(end.x), f64::from(end.y), f64::from(end.z));
        let (dx, dy, dz) = (ex - sx, ey - sy, ez - sz);
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        if !length.is_finite() || length <= 1.0e-3 {
            return None;
        }
        let (ux, uy, uz) = (dx / length, dy / length, dz / length);
        let (px, py, pz) = (
            f64::from(position.x) - sx,
            f64::from(position.y) - sy,
            f64::from(position.z) - sz,
        );
        let progress = px * ux + py * uy + pz * uz;
        // Horizontal right-hand side, matching `right_of`.
        let lateral = px * uz - pz * ux;
        Some((progress, length, lateral))
    }

    /// Independent restatement of the documented sidewalk-zone policy.
    fn model_zone(network: &RoadNetwork, zone: &SidewalkZone) -> Option<SidewalkZone> {
        let lane = network.lanes.get(&zone.lane_id)?;
        let start = network.nodes.get(&lane.start_node_id)?.position;
        let end = network.nodes.get(&lane.end_node_id)?.position;
        let length = (end - start).length();
        if !length.is_finite() || length <= 1.0e-3 {
            return None;
        }
        if !zone.start.is_finite() || !zone.end.is_finite() || !zone.width.is_finite() {
            return None;
        }
        if zone.width <= 0.0 || zone.end <= zone.start {
            return None;
        }
        let start = zone.start.max(0.0);
        let end = zone.end.min(length);
        if end <= start {
            return None;
        }
        Some(SidewalkZone {
            id: zone.id,
            lane_id: zone.lane_id,
            side: zone.side,
            start,
            end,
            width: zone.width,
        })
    }

    /// Reservation invariants: the holder of every intersection is a live
    /// vehicle, no vehicle holds two intersections at once, and the holder's
    /// lane still touches the reserved node. Returns the number of grants and
    /// releases since the last call.
    fn check_reservations(
        manager: &PopulationManager,
        model: &mut PopulationModel,
    ) -> (usize, usize) {
        let vehicle_ids: BTreeSet<u64> = manager.vehicles.iter().map(|v| v.id).collect();
        let mut holders = BTreeSet::new();
        let mut current = BTreeMap::new();
        for (node_id, holder) in &manager.intersection_reservations {
            assert!(
                manager
                    .road_network
                    .nodes
                    .get(node_id)
                    .is_some_and(|node| node.is_intersection),
                "reservation for non-intersection node {node_id}"
            );
            assert!(
                vehicle_ids.contains(holder),
                "intersection {node_id} reserved by despawned vehicle {holder}"
            );
            assert!(
                holders.insert(*holder),
                "vehicle {holder} holds more than one intersection"
            );
            let vehicle = manager
                .vehicles
                .iter()
                .find(|vehicle| vehicle.id == *holder)
                .expect("holder is live");
            if let Some(lane) = manager.road_network.lanes.get(&vehicle.current_lane_id) {
                assert!(
                    lane.start_node_id == *node_id || lane.end_node_id == *node_id,
                    "reservation {node_id} held from lane {} which does not touch it",
                    lane.id
                );
            }
            current.insert(*node_id, *holder);
        }
        let grants = current
            .iter()
            .filter(|(node, holder)| model.reservations.get(node) != Some(holder))
            .count();
        let releases = model
            .reservations
            .keys()
            .filter(|node| !current.contains_key(node))
            .count();
        model.reservations = current;
        (grants, releases)
    }

    /// Per-vehicle placement on its lane, recomputed in f64: progress inside
    /// the lane, the documented lane offset, and progress never moving
    /// backwards while the lane geometry is unchanged.
    fn check_lanes(manager: &PopulationManager, model: &mut PopulationModel) {
        let mut seen = BTreeSet::new();
        for vehicle in &manager.vehicles {
            seen.insert(vehicle.id);
            let Some((progress, length, lateral)) = model_progress(
                &manager.road_network,
                vehicle.current_lane_id,
                vehicle.position,
            ) else {
                continue;
            };
            assert!(
                progress >= -MODEL_EPS && progress <= length + MODEL_EPS,
                "vehicle {} off lane {}: progress {progress} / {length}",
                vehicle.id,
                vehicle.current_lane_id
            );
            let lane = &manager.road_network.lanes[&vehicle.current_lane_id];
            let offset = f64::from(lane.lane_offset());
            assert!(
                (lateral - offset).abs() <= 1.0e-2,
                "vehicle {} lateral {lateral} != lane offset {offset} (lane {}, position {:?})",
                vehicle.id,
                vehicle.current_lane_id,
                vehicle.position
            );
            let generation = model.generation(vehicle.current_lane_id);
            if let Some(previous) = model.vehicles.get(&vehicle.id) {
                if previous.lane == vehicle.current_lane_id && previous.generation == generation {
                    assert!(
                        progress >= previous.progress - 1.0e-2,
                        "vehicle {} moved backwards on lane {}: {progress} < {}",
                        vehicle.id,
                        vehicle.current_lane_id,
                        previous.progress
                    );
                }
            }
            model.vehicles.insert(
                vehicle.id,
                ModelVehicle {
                    lane: vehicle.current_lane_id,
                    progress,
                    generation,
                },
            );
        }
        model.vehicles.retain(|id, _| seen.contains(id));
    }

    /// No two vehicles on the same lane closer than the documented bumper
    /// gap, measured along the lane in f64.
    fn check_vehicle_gaps(manager: &PopulationManager) {
        for (index, a) in manager.vehicles.iter().enumerate() {
            for b in manager.vehicles.iter().skip(index + 1) {
                if a.current_lane_id != b.current_lane_id {
                    continue;
                }
                let Some((pa, _, _)) =
                    model_progress(&manager.road_network, a.current_lane_id, a.position)
                else {
                    continue;
                };
                let Some((pb, _, _)) =
                    model_progress(&manager.road_network, b.current_lane_id, b.position)
                else {
                    continue;
                };
                let gap = (pa - pb).abs() - f64::from(VEHICLE_LENGTH);
                assert!(
                    gap >= f64::from(MIN_GAP) - 0.05,
                    "vehicles {} and {} on lane {} are {gap} m apart bumper-to-bumper",
                    a.id,
                    b.id,
                    a.current_lane_id
                );
            }
        }
    }

    /// At most one vehicle inside each intersection cell, like the crossroads
    /// fixture.
    fn check_intersection_cells(manager: &PopulationManager) {
        for node in manager
            .road_network
            .nodes
            .values()
            .filter(|node| node.is_intersection)
        {
            let occupants = manager
                .vehicles
                .iter()
                .filter(|vehicle| {
                    (vehicle.position - node.position).length() < INTERSECTION_CELL_RADIUS
                })
                .count();
            assert!(
                occupants <= 1,
                "intersection {} has {occupants} vehicles inside the cell",
                node.id
            );
        }
    }

    /// Mirrors a directly seeded entity into the game-owned list, exactly like
    /// the callbacks would have.
    fn mirror_seed(list: &Rc<RefCell<AmbientList>>, entity: AmbientEntity) {
        let mut list = list.borrow_mut();
        assert!(
            list.ever.insert(entity.id()),
            "seed id {} reused",
            entity.id()
        );
        assert!(
            list.live.insert(entity),
            "seeded a live entity twice: {entity:?}"
        );
        list.spawned.push(entity);
    }

    /// Full post-operation check: reservations, lanes, gaps, intersection
    /// cells, the callback delta and the population invariants.
    #[allow(clippy::too_many_arguments)]
    fn verify_population(
        label: &str,
        manager: &PopulationManager,
        list: &Rc<RefCell<AmbientList>>,
        model: &mut PopulationModel,
        counts: &mut ModelCounts,
        before_live: &BTreeSet<AmbientEntity>,
        despawned_before: usize,
    ) {
        let (grants, releases) = check_reservations(manager, model);
        counts.reservation_grants += grants;
        counts.reservation_releases += releases;
        check_lanes(manager, model);
        check_vehicle_gaps(manager);
        check_intersection_cells(manager);

        let list = list.borrow();
        let removed: BTreeSet<AmbientEntity> =
            before_live.difference(&list.live).copied().collect();
        let reported_slice = &list.despawned[despawned_before..];
        let reported: BTreeSet<AmbientEntity> = reported_slice.iter().copied().collect();
        assert_eq!(
            reported.len(),
            reported_slice.len(),
            "{label}: a despawn was reported twice"
        );
        assert_eq!(
            reported, removed,
            "{label}: despawn callbacks diverged from the removed entities"
        );

        let mut ids = BTreeSet::new();
        for vehicle in &manager.vehicles {
            assert!(
                ids.insert(vehicle.id),
                "{label}: duplicate id {}",
                vehicle.id
            );
            assert!(
                is_finite(vehicle.position),
                "{label}: vehicle {} position {:?}",
                vehicle.id,
                vehicle.position
            );
            assert!(
                is_finite(vehicle.velocity),
                "{label}: vehicle {} velocity {:?}",
                vehicle.id,
                vehicle.velocity
            );
            assert!(
                vehicle.speed.is_finite() && vehicle.speed >= 0.0,
                "{label}: vehicle {} speed {}",
                vehicle.id,
                vehicle.speed
            );
        }
        for pedestrian in &manager.pedestrians {
            assert!(
                ids.insert(pedestrian.id),
                "{label}: pedestrian id {} collides with another entity",
                pedestrian.id
            );
            assert!(
                is_finite(pedestrian.position),
                "{label}: pedestrian {} position {:?}",
                pedestrian.id,
                pedestrian.position
            );
            assert!(
                is_finite(pedestrian.velocity),
                "{label}: pedestrian {} velocity {:?}",
                pedestrian.id,
                pedestrian.velocity
            );
        }

        let actual: BTreeSet<AmbientEntity> = manager.ambient_entities().collect();
        assert_eq!(
            actual.len(),
            manager.vehicles.len() + manager.pedestrians.len(),
            "{label}: ambient entities repeat"
        );
        assert_eq!(
            actual, list.live,
            "{label}: ambient list diverged from the manager"
        );

        for entity in &list.spawned {
            let live = list.live.contains(entity);
            let despawns = list
                .despawned
                .iter()
                .filter(|other| *other == entity)
                .count();
            assert!(
                (live && despawns == 0) || (!live && despawns == 1),
                "{label}: {entity:?} live={live} despawn callbacks={despawns}"
            );
        }
        for entity in &list.live {
            assert!(
                list.spawned.contains(entity),
                "{label}: {entity:?} is live but was never spawned"
            );
        }
        for entity in &list.despawned {
            assert!(
                !list.live.contains(entity),
                "{label}: {entity:?} was despawned but is still live"
            );
        }
    }

    /// A vehicle removed by the manager must release its intersection
    /// reservation in the same frame. The next `update_vehicles` used to be
    /// the only prune, so a despawned holder kept the intersection locked (and
    /// the table pointed at a dead id) until then.
    #[test]
    fn despawned_reservation_holder_releases_right_of_way() {
        let network = intersection_network();
        let mut manager = PopulationManager::new(PopulationConfig::default(), network);
        let (list, observer) = shared_observer(false);
        manager.set_observer(Some(Box::new(observer)));
        place_on_lane(&mut manager, 1, 10, 90.0, 5.0);
        mirror_seed(&list, AmbientEntity::Vehicle(1));
        manager.intersection_reservations.insert(0, 1);
        manager.config.max_vehicles = 0;

        manager.update(DT, Vec3::ZERO, Vec3::FORWARD);

        assert!(manager.vehicles.is_empty(), "the holder should be evicted");
        assert!(
            manager.intersection_reservations.is_empty(),
            "a despawned vehicle kept the intersection reservation"
        );
        assert_eq!(
            list.borrow().despawned,
            vec![AmbientEntity::Vehicle(1)],
            "the eviction must be reported exactly once"
        );
    }

    #[test]
    fn population_manager_matches_reference_model() {
        const STEPS: usize = 400;

        let mut rng = 0x5EED_2026_0BAD_F00Du64;
        let authored = authored_crossroads();
        let config = PopulationConfig {
            spawn_inner_radius: 35.0,
            spawn_outer_radius: 110.0,
            despawn_radius: 140.0,
            max_vehicles: 6,
            max_pedestrians: 8,
        };
        let mut manager = PopulationManager::from_authored(config, &authored);
        let (list, observer) = shared_observer(false);
        manager.set_observer(Some(Box::new(observer)));
        let mut refuse = false;
        let mut model = PopulationModel::default();
        let mut counts = ModelCounts::default();
        // Queue one vehicle on every approach so the intersection has real
        // contention from the first update.
        for (offset, lane_id) in [10u32, 11, 12, 13].into_iter().enumerate() {
            let id = offset as u64 + 1;
            place_on_lane(&mut manager, id, lane_id, 50.0, 5.0);
            mirror_seed(&list, AmbientEntity::Vehicle(id));
        }
        let mut next_seed_id = 5u64;

        for step in 0..STEPS {
            let before_live: BTreeSet<AmbientEntity> = manager.ambient_entities().collect();
            let despawned_before = list.borrow().despawned.len();
            match model_below(&mut rng, 100) {
                0..=49 => {
                    let dt = model_dt(&mut rng);
                    let player = model_player(&mut rng);
                    let forward = model_forward(&mut rng);
                    manager.update(dt, player, forward);
                    counts.updates += 1;
                    let effective = if dt.is_finite() {
                        dt.clamp(0.0, MAX_FRAME_DT)
                    } else {
                        0.0
                    };
                    if effective > 0.0 {
                        counts.positive_updates += 1;
                    } else {
                        counts.non_positive_dt += 1;
                    }
                    assert!(
                        manager.spawn_timer.is_finite(),
                        "spawn timer poisoned by dt {dt:?}"
                    );
                    if is_finite(player) {
                        assert!(
                            manager.vehicles.len() <= manager.config.max_vehicles,
                            "step {step}: vehicle count {} exceeds capacity {}",
                            manager.vehicles.len(),
                            manager.config.max_vehicles
                        );
                        assert!(
                            manager.pedestrians.len() <= manager.config.max_pedestrians,
                            "step {step}: pedestrian count {} exceeds capacity {}",
                            manager.pedestrians.len(),
                            manager.config.max_pedestrians
                        );
                        let radius = f64::from(manager.config.despawn_radius) + 1.0e-2;
                        for position in manager
                            .vehicles
                            .iter()
                            .map(|vehicle| vehicle.position)
                            .chain(
                                manager
                                    .pedestrians
                                    .iter()
                                    .map(|pedestrian| pedestrian.position),
                            )
                        {
                            let distance = f64::from((position - player).length());
                            assert!(
                                distance <= radius,
                                "step {step}: entity escaped the despawn radius: {distance}"
                            );
                        }
                    } else {
                        counts.hostile_player += 1;
                        let after: BTreeSet<AmbientEntity> = manager.ambient_entities().collect();
                        assert!(
                            after.is_subset(&before_live),
                            "step {step}: a non-finite player position spawned entities"
                        );
                    }
                }
                50..=59 => {
                    if model_below(&mut rng, 4) == 0 {
                        // Restore the authored crossroads so the corpus cannot
                        // erode the graph into one with no way through.
                        for node in &authored.nodes {
                            manager.road_network.add_node(
                                node.id,
                                node.position,
                                node.is_intersection,
                            );
                        }
                        for lane in &authored.lanes {
                            if !manager.road_network.lanes.contains_key(&lane.id) {
                                manager.road_network.add_lane(
                                    lane.id,
                                    lane.start_node,
                                    lane.end_node,
                                    lane.speed_limit_kmh,
                                );
                                model.bump_lane(lane.id);
                            }
                        }
                        counts.lane_writes += 1;
                    } else {
                        let entry = authored.lanes[model_below(&mut rng, authored.lanes.len())];
                        let occupied = manager
                            .vehicles
                            .iter()
                            .any(|vehicle| vehicle.current_lane_id == entry.id);
                        if !manager.road_network.lanes.contains_key(&entry.id) {
                            manager.road_network.add_lane(
                                entry.id,
                                entry.start_node,
                                entry.end_node,
                                entry.speed_limit_kmh,
                            );
                            model.bump_lane(entry.id);
                            counts.lane_writes += 1;
                        } else if occupied {
                            // The line may not move under a vehicle: only the
                            // limit changes, with the endpoints it has right now.
                            let lane = manager.road_network.lanes.get(&entry.id).unwrap();
                            let (start_node, end_node) = (lane.start_node_id, lane.end_node_id);
                            let limit = match model_below(&mut rng, 5) {
                                0 => 0.0,
                                1 => f32::NAN,
                                2 => -10.0,
                                3 => 1.0e30,
                                _ => model_range(&mut rng, 5.0, 80.0),
                            };
                            manager
                                .road_network
                                .add_lane(entry.id, start_node, end_node, limit);
                            counts.lane_writes += 1;
                        } else {
                            match model_below(&mut rng, 4) {
                                0 => {
                                    manager.road_network.lanes.remove(&entry.id);
                                    model.bump_lane(entry.id);
                                    counts.lane_removals += 1;
                                }
                                1 => {
                                    manager.road_network.add_lane(
                                        entry.id,
                                        entry.end_node,
                                        entry.start_node,
                                        entry.speed_limit_kmh,
                                    );
                                    model.bump_lane(entry.id);
                                    counts.lane_writes += 1;
                                }
                                2 => {
                                    // Re-adding a node must keep its lanes.
                                    let node =
                                        authored.nodes[model_below(&mut rng, authored.nodes.len())];
                                    manager.road_network.add_node(
                                        node.id,
                                        node.position,
                                        node.is_intersection,
                                    );
                                    counts.lane_writes += 1;
                                }
                                _ => {
                                    let limit = if model_below(&mut rng, 2) == 0 {
                                        f32::NAN
                                    } else {
                                        model_range(&mut rng, 0.0, 60.0)
                                    };
                                    manager.road_network.add_lane(
                                        entry.id,
                                        entry.start_node,
                                        entry.end_node,
                                        limit,
                                    );
                                    counts.lane_writes += 1;
                                }
                            }
                        }
                    }
                }
                60..=67 => {
                    let lane_ids: Vec<u32> = manager.road_network.lanes.keys().copied().collect();
                    let zones: Vec<SidewalkZone> = (0..1 + model_below(&mut rng, 4))
                        .map(|_| {
                            let lane_id = if lane_ids.is_empty() || model_below(&mut rng, 6) == 0 {
                                9999
                            } else {
                                lane_ids[model_below(&mut rng, lane_ids.len())]
                            };
                            SidewalkZone {
                                id: model_below(&mut rng, 4) as u32,
                                lane_id,
                                side: if model_below(&mut rng, 2) == 0 {
                                    SidewalkSide::Left
                                } else {
                                    SidewalkSide::Right
                                },
                                start: model_span(&mut rng),
                                end: model_span(&mut rng),
                                width: model_span(&mut rng),
                            }
                        })
                        .collect();
                    let expected: Vec<SidewalkZone> = zones
                        .iter()
                        .filter_map(|zone| model_zone(&manager.road_network, zone))
                        .collect();
                    let report = manager.set_sidewalks(zones.clone());
                    assert_eq!(
                        report.accepted + report.rejected,
                        zones.len(),
                        "step {step}: every zone must be accounted for"
                    );
                    assert_eq!(
                        report.accepted,
                        expected.len(),
                        "step {step}: set_sidewalks report diverged"
                    );
                    assert_eq!(
                        manager.sidewalks(),
                        expected.as_slice(),
                        "step {step}: kept sidewalk zones diverged"
                    );
                    counts.sidewalk_writes += 1;
                    counts.sidewalk_accepted += report.accepted;
                    counts.sidewalk_rejected += report.rejected;
                }
                68..=72 => {
                    refuse = !refuse;
                    manager.set_observer(Some(Box::new(SharedObserver {
                        list: list.clone(),
                        refuse,
                    })));
                    counts.refusal_toggles += 1;
                }
                73..=82 => {
                    manager.config.max_vehicles =
                        [0usize, 1, 2, 4, 6, 12, 20][model_below(&mut rng, 7)];
                    manager.config.max_pedestrians =
                        [0usize, 1, 3, 5, 8, 16][model_below(&mut rng, 6)];
                    counts.capacity_changes += 1;
                }
                83..=91 => {
                    let player = model_player(&mut rng);
                    let forward = model_forward(&mut rng);
                    let next_before = manager.next_entity_id;
                    let vehicles_before = manager.vehicles.len();
                    let pedestrians_before = manager.pedestrians.len();
                    let refused_before = list.borrow().refused;
                    manager.attempt_spawn(player, forward);
                    counts.spawn_attempts += 1;
                    if refuse {
                        assert_eq!(
                            manager.next_entity_id, next_before,
                            "step {step}: a refused spawn consumed an id"
                        );
                        assert_eq!(manager.vehicles.len(), vehicles_before);
                        assert_eq!(manager.pedestrians.len(), pedestrians_before);
                    }
                    counts.refused_spawns += list.borrow().refused - refused_before;
                }
                _ => {
                    let id = next_seed_id;
                    if model_below(&mut rng, 2) == 0 {
                        let mut lane_ids: Vec<u32> =
                            manager.road_network.lanes.keys().copied().collect();
                        lane_ids.sort_unstable();
                        // Prefer queueing at the stop line of an approach whose
                        // downstream lane is clear: the next positive update
                        // then has to arbitrate right-of-way.
                        let approach = lane_ids.iter().copied().find(|lane_id| {
                            let Some(lane) = manager.road_network.lanes.get(lane_id) else {
                                return false;
                            };
                            let is_approach = manager
                                .road_network
                                .nodes
                                .get(&lane.end_node_id)
                                .is_some_and(|node| node.is_intersection);
                            if !is_approach || lane.speed_limit_mps() <= 0.0 {
                                return false;
                            }
                            if manager
                                .vehicles
                                .iter()
                                .any(|vehicle| vehicle.current_lane_id == *lane_id)
                            {
                                return false;
                            }
                            choose_next_lane(&manager.road_network, *lane_id).is_some_and(
                                |next_id| {
                                    manager.vehicles.iter().all(|vehicle| {
                                        vehicle.current_lane_id != next_id
                                            || model_progress(
                                                &manager.road_network,
                                                next_id,
                                                vehicle.position,
                                            )
                                            .is_none_or(|(progress, _, _)| {
                                                progress >= f64::from(INTERSECTION_CLEARANCE)
                                            })
                                    })
                                },
                            )
                        });
                        let lane_id =
                            approach.unwrap_or(lane_ids[model_below(&mut rng, lane_ids.len())]);
                        let Some((_, _, length)) = lane_frame(&manager.road_network, lane_id)
                        else {
                            continue;
                        };
                        let progress = if Some(lane_id) == approach {
                            (length - 10.0).max(1.0)
                        } else {
                            model_range(&mut rng, 10.0, (length - 20.0).max(10.0))
                        };
                        let speed = model_range(&mut rng, 0.0, 9.0);
                        let clear = manager.vehicles.iter().all(|vehicle| {
                            vehicle.current_lane_id != lane_id
                                || model_progress(&manager.road_network, lane_id, vehicle.position)
                                    .is_none_or(|(other, _, _)| {
                                        (other - f64::from(progress)).abs()
                                            > f64::from(VEHICLE_LENGTH + MIN_GAP + 1.0)
                                    })
                        });
                        if !clear {
                            continue;
                        }
                        place_on_lane(&mut manager, id, lane_id, progress, speed);
                        mirror_seed(&list, AmbientEntity::Vehicle(id));
                    } else {
                        let position = Vec3::new(
                            model_range(&mut rng, -120.0, 120.0),
                            0.0,
                            model_range(&mut rng, -120.0, 120.0),
                        );
                        let target = position
                            + Vec3::new(
                                model_range(&mut rng, -20.0, 20.0),
                                0.0,
                                model_range(&mut rng, -20.0, 20.0),
                            );
                        manager.pedestrians.push(test_ped(id, position, target));
                        mirror_seed(&list, AmbientEntity::Pedestrian(id));
                    }
                    next_seed_id += 1;
                    counts.seeds += 1;
                }
            }
            verify_population(
                &format!("step {step}"),
                &manager,
                &list,
                &mut model,
                &mut counts,
                &before_live,
                despawned_before,
            );
            counts.max_vehicles = counts.max_vehicles.max(manager.vehicles.len());
            counts.max_pedestrians = counts.max_pedestrians.max(manager.pedestrians.len());
        }

        let list = list.borrow();
        assert!(counts.updates > 0);
        assert!(counts.positive_updates > 0, "no positive dt update");
        assert!(counts.non_positive_dt > 0, "no hostile dt was exercised");
        assert!(counts.hostile_player > 0, "no hostile player position");
        assert!(counts.spawn_attempts > 0);
        assert!(
            counts.refused_spawns > 0,
            "observer refusal must be exercised"
        );
        assert!(!list.despawned.is_empty(), "no despawn was observed");
        assert!(counts.seeds > 0, "no entity was seeded");
        assert!(counts.lane_writes > 0);
        assert!(counts.lane_removals > 0, "no lane was removed");
        assert!(counts.sidewalk_writes > 0);
        assert!(counts.sidewalk_accepted > 0, "no zone was kept");
        assert!(counts.sidewalk_rejected > 0, "no hostile zone was rejected");
        assert!(counts.refusal_toggles > 0);
        assert!(counts.capacity_changes > 0);
        assert!(
            counts.reservation_grants > 0,
            "no intersection was ever reserved"
        );
        assert!(
            counts.reservation_releases > 0,
            "no reservation was ever released"
        );
        println!(
            "population model check: {STEPS} steps, {} updates ({} positive, {} non-positive dt), {} hostile player positions, {} spawn attempts, {} spawns accepted ({} seeded), {} refused, {} despawns, {} lane writes ({} removals), {} sidewalk writes ({} zones kept / {} rejected), {} refusal toggles, {} capacity changes, {} reservation grants / {} releases, max {} vehicles / {} pedestrians",
            counts.updates,
            counts.positive_updates,
            counts.non_positive_dt,
            counts.hostile_player,
            counts.spawn_attempts,
            list.spawned.len() - counts.seeds,
            counts.seeds,
            counts.refused_spawns,
            list.despawned.len(),
            counts.lane_writes,
            counts.lane_removals,
            counts.sidewalk_writes,
            counts.sidewalk_accepted,
            counts.sidewalk_rejected,
            counts.refusal_toggles,
            counts.capacity_changes,
            counts.reservation_grants,
            counts.reservation_releases,
            counts.max_vehicles,
            counts.max_pedestrians,
        );
    }
}
