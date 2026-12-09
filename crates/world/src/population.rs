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

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

/// Closest point on the segment `start..end` to `point`.
fn closest_point_on_segment(point: Vec3, start: Vec3, end: Vec3) -> Vec3 {
    let segment = end - start;
    let length_sq = segment.length_squared();
    if length_sq <= f32::EPSILON {
        return start;
    }
    let t = (point - start).dot(&segment) / length_sq;
    start + segment * t.clamp(0.0, 1.0)
}

/// Horizontal right-hand vector of a travel direction.
fn right_of(direction: Vec3) -> Vec3 {
    Vec3::new(direction.z, 0.0, -direction.x)
}

/// `(start, unit direction, length)` of a lane, or `None` for degenerate lanes.
fn lane_frame(network: &RoadNetwork, lane_id: u32) -> Option<(Vec3, Vec3, f32)> {
    let lane = network.lanes.get(&lane_id)?;
    let start = network.nodes.get(&lane.start_node_id)?.position;
    let end = network.nodes.get(&lane.end_node_id)?.position;
    let delta = end - start;
    let length = delta.length();
    if length <= 1.0e-3 {
        return None;
    }
    Some((start, delta / length, length))
}

/// Deterministic lane choice at a waypoint: lowest id, avoiding a U-turn when
/// another outgoing lane exists.
fn choose_next_lane(network: &RoadNetwork, current_lane_id: u32) -> Option<u32> {
    let lane = network.lanes.get(&current_lane_id)?;
    let node = network.nodes.get(&lane.end_node_id)?;
    let mut candidates = node.connected_lane_ids.clone();
    candidates.sort_unstable();
    candidates.dedup();

    let mut fallback = None;
    let mut forward = Vec::new();
    for id in candidates {
        if let Some(next) = network.lanes.get(&id) {
            if next.end_node_id != lane.start_node_id {
                forward.push(id);
            } else {
                fallback = Some(id);
            }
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
fn deterministic_escape(id: u64, index: usize) -> Vec3 {
    let angle = (id as f32 * 0.618 + index as f32 * 1.37).sin() * std::f32::consts::TAU;
    Vec3::new(angle.cos(), 0.0, angle.sin())
}

/// Distance-based eviction: drops the farthest items until `max` remain.
fn evict_farthest<T>(items: &mut Vec<T>, max: usize, origin: Vec3, position: impl Fn(&T) -> Vec3) {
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
        items.swap_remove(farthest);
    }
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
        self.width * LANE_OFFSET_FRACTION
    }

    /// Speed limit converted to metres per second.
    pub fn speed_limit_mps(&self) -> f32 {
        self.speed_limit_kmh.max(0.0) / 3.6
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

    pub fn add_lane(&mut self, id: u32, start_node: u32, end_node: u32, speed_limit_kmh: f32) {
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
            node.connected_lane_ids.push(id);
        }
    }

    /// Finds the closest road lane to a given point in space.
    ///
    /// Ties are broken by lane id so the result does not depend on the
    /// iteration order of the internal `HashMap`.
    pub fn find_nearest_lane(&self, point: Vec3) -> Option<&RoadLane> {
        let mut best: Option<(f32, u32)> = None;
        for lane in self.lanes.values() {
            if let (Some(start), Some(end)) = (
                self.nodes.get(&lane.start_node_id),
                self.nodes.get(&lane.end_node_id),
            ) {
                let closest = closest_point_on_segment(point, start.position, end.position);
                let dist_sq = (closest - point).length_squared();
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
        self.step(dt, road_network, None, true);
    }

    /// One simulation step with optional leader and right-of-way gating.
    fn step(
        &mut self,
        dt: f32,
        road_network: &RoadNetwork,
        leader: Option<LeaderInfo>,
        may_enter: bool,
    ) {
        let dt = dt.max(0.0);
        let Some((start, direction, length)) = lane_frame(road_network, self.current_lane_id)
        else {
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

        // Car following: brake for the leader, keeping a time headway.
        if let Some(leader) = leader {
            let free = (leader.gap - MIN_GAP).max(0.0);
            let braking_speed = (2.0 * COMFORT_DECEL * free).sqrt();
            let following_speed = leader.speed.max(0.0) + free / HEADWAY;
            target_speed = target_speed.min(braking_speed).min(following_speed);
        }
        target_speed = target_speed.max(0.0);

        let delta_v = target_speed - self.speed;
        let rate = if delta_v >= 0.0 {
            MAX_ACCEL
        } else {
            COMFORT_DECEL
        };
        self.speed = (self.speed + delta_v.clamp(-rate * dt, rate * dt)).max(0.0);

        // Smooth steering toward a look-ahead point on the lane.
        let stop_line = (length - INTERSECTION_STOP_OFFSET).max(0.0);
        let hard_limit = if waiting { stop_line } else { length };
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
        let mut heading = current_heading.lerp(&desired_heading, (STEER_RATE * dt).clamp(0.0, 1.0));
        heading = if heading.length_squared() > 1.0e-6 {
            heading.normalize()
        } else {
            direction
        };

        let new_position = self.position + heading * (self.speed * dt);
        let mut new_progress = (new_position - start).dot(&direction).clamp(0.0, length);

        // Hard stop at the stop line without right-of-way.
        if new_progress > hard_limit {
            new_progress = hard_limit;
            self.speed = 0.0;
        }

        // Hard gap clamp: never pass through the leader.
        if let Some(leader) = leader {
            let max_progress = progress + (leader.gap - MIN_GAP).max(0.0);
            if new_progress > max_progress {
                new_progress = max_progress.max(progress.min(length));
                self.speed = self.speed.min(leader.speed.max(0.0));
            }
        }

        // Keep to the lane offset with a gentle lateral correction.
        let lateral = (new_position - start).dot(&right);
        let corrected_lateral =
            lateral + (target_offset - lateral) * (LANE_KEEP_RATE * dt).clamp(0.0, 1.0);
        self.position = start + direction * new_progress + right * corrected_lateral;
        self.position.y = start.y + direction.y * new_progress;
        self.velocity = heading * self.speed;

        // Waypoint transition.
        if new_progress >= length - WAYPOINT_ARRIVE && may_enter {
            match next_lane_id.and_then(|id| {
                lane_frame(road_network, id)
                    .map(|(next_start, next_dir, next_len)| (id, next_start, next_dir, next_len))
            }) {
                Some((next_id, next_start, next_dir, next_len)) if next_len > WAYPOINT_ARRIVE => {
                    let next_lane = road_network.lanes.get(&next_id);
                    let next_offset = next_lane.map_or(target_offset, RoadLane::lane_offset);
                    let next_target = next_lane.map_or(self.target_node_id, |l| l.end_node_id);
                    let next_limit = next_lane.map_or(speed_limit, RoadLane::speed_limit_mps);
                    self.current_lane_id = next_id;
                    self.target_node_id = next_target;
                    self.position = next_start
                        + next_dir * (WAYPOINT_ARRIVE * 0.25)
                        + right_of(next_dir) * next_offset;
                    self.speed = self.speed.min(next_limit);
                }
                _ => {
                    // Dead end: stop at the end of the lane.
                    self.speed = 0.0;
                    self.velocity = Vec3::ZERO;
                }
            }
        }
    }
}

/// Nearest vehicle ahead of `index`, including one just past the waypoint in
/// the next lane when close to the end of the current lane.
fn leader_for(
    vehicles: &[AmbientVehicle],
    network: &RoadNetwork,
    index: usize,
) -> Option<LeaderInfo> {
    let me = &vehicles[index];
    let (start, direction, length) = lane_frame(network, me.current_lane_id)?;
    let my_progress = (me.position - start).dot(&direction).clamp(0.0, length);
    let mut leader: Option<LeaderInfo> = None;

    let mut consider = |gap: f32, speed: f32| {
        leader = Some(match leader {
            Some(current) if current.gap <= gap => current,
            _ => LeaderInfo { gap, speed },
        });
    };

    for (other_index, other) in vehicles.iter().enumerate() {
        if other_index == index || other.current_lane_id != me.current_lane_id {
            continue;
        }
        let progress = (other.position - start).dot(&direction);
        if progress <= my_progress {
            continue;
        }
        consider(progress - my_progress - VEHICLE_LENGTH, other.speed);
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
                    consider(distance_to_end + progress - VEHICLE_LENGTH, other.speed);
                }
            }
        }
    }

    leader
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
        neighbors: &[Vec3],
        self_index: usize,
        vehicles: &[Vec3],
        sidewalk: Option<SidewalkHint>,
    ) {
        let dt = dt.max(0.0);
        let to_target = self.wander_target - self.position;
        if to_target.length() < PED_ARRIVE_RADIUS {
            let angle = (self.id as f32 * 1.618) * std::f32::consts::PI;
            self.wander_target = self.position
                + Vec3::new(
                    angle.cos() * PED_WANDER_RADIUS,
                    0.0,
                    angle.sin() * PED_WANDER_RADIUS,
                );
        }

        let to_target = self.wander_target - self.position;
        let mut desired = to_target.normalize();

        // Separation from other pedestrians.
        for (index, other) in neighbors.iter().enumerate() {
            if index == self_index {
                continue;
            }
            let away = self.position - *other;
            let distance = away.length();
            let direction = if distance > 1.0e-3 {
                away / distance
            } else {
                deterministic_escape(self.id, index)
            };
            if distance < PED_SEPARATION_RADIUS {
                let strength = (PED_SEPARATION_RADIUS - distance) / PED_SEPARATION_RADIUS;
                desired += direction * (strength * PED_SEPARATION_WEIGHT);
            }
        }

        // Stronger avoidance of vehicles.
        for vehicle in vehicles {
            let away = self.position - *vehicle;
            let distance = away.length();
            if distance < PED_VEHICLE_RADIUS {
                let direction = if distance > 1.0e-3 {
                    away / distance
                } else {
                    deterministic_escape(self.id, 0)
                };
                let strength = (PED_VEHICLE_RADIUS - distance) / PED_VEHICLE_RADIUS;
                desired += direction * (strength * PED_VEHICLE_WEIGHT);
            }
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
            to_target.normalize()
        };
        let heading = if self.velocity.length_squared() > 1.0e-4 {
            self.velocity.normalize()
        } else {
            desired
        };
        let mut heading = heading.lerp(&desired, (PED_TURN_RATE * dt).clamp(0.0, 1.0));
        heading = if heading.length_squared() > 1.0e-6 {
            heading.normalize()
        } else {
            desired
        };

        let speed = if self.is_panicked {
            self.walk_speed * 3.0
        } else {
            self.walk_speed
        };
        self.velocity = heading * speed;
        self.position += self.velocity * dt;
    }

    pub fn trigger_panic(&mut self, threat_source: Vec3) {
        self.is_panicked = true;
        let mut away = self.position - threat_source;
        if away.length_squared() < 1.0e-6 {
            away = deterministic_escape(self.id, 0);
        }
        self.wander_target = self.position + away.normalize() * 30.0;
    }
}

/// Sidewalk hint for the nearest road: the point is on the outer edge of the
/// lane on the pedestrian's current side, the direction follows the lane.
fn sidewalk_hint(network: &RoadNetwork, position: Vec3, target: Vec3) -> Option<SidewalkHint> {
    let lane = network.find_nearest_lane(position)?;
    let (start, direction, length) = lane_frame(network, lane.id)?;
    let progress = (position - start).dot(&direction).clamp(0.0, length);
    let centre = start + direction * progress;
    if (centre - position).length() > SIDEWALK_ATTRACT_RADIUS {
        return None;
    }
    let right = right_of(direction);
    let side = if (position - centre).dot(&right) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let point = centre + right * ((lane.width * 0.5 + SIDEWALK_OFFSET) * side);
    let direction = if (target - position).dot(&direction) >= 0.0 {
        direction
    } else {
        -direction
    };
    Some(SidewalkHint { point, direction })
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
        }
    }

    /// Updates existing ambient entities and spawns/despawns according to proximity.
    pub fn update(&mut self, dt: f32, player_pos: Vec3, player_forward: Vec3) {
        // 1. Update active entities.
        self.update_vehicles(dt);
        self.update_pedestrians(dt);

        // 2. Despawn entities exceeding despawn distance.
        let despawn_dist_sq = self.config.despawn_radius * self.config.despawn_radius;
        self.vehicles
            .retain(|v| (v.position - player_pos).length_squared() <= despawn_dist_sq);
        self.pedestrians
            .retain(|p| (p.position - player_pos).length_squared() <= despawn_dist_sq);

        // 3. Evict by distance if capacity was exceeded (e.g. config changed).
        evict_farthest(
            &mut self.vehicles,
            self.config.max_vehicles,
            player_pos,
            |v| v.position,
        );
        evict_farthest(
            &mut self.pedestrians,
            self.config.max_pedestrians,
            player_pos,
            |p| p.position,
        );

        // 4. Periodic spawning in the forward annulus.
        self.spawn_timer += dt;
        if self.spawn_timer >= 1.0 {
            self.spawn_timer = 0.0;
            self.attempt_spawn(player_pos, player_forward);
        }
    }

    /// Moves every vehicle one step with car following and intersection
    /// right-of-way.
    fn update_vehicles(&mut self, dt: f32) {
        self.release_finished_reservations();
        self.grant_intersection_right_of_way();

        let leaders: Vec<Option<LeaderInfo>> = (0..self.vehicles.len())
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
            vehicle.step(dt, network, leaders[index], may_enter);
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
                    // Still approaching or waiting at the stop line.
                    return true;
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
        let ped_positions: Vec<Vec3> = self.pedestrians.iter().map(|p| p.position).collect();
        let vehicle_positions: Vec<Vec3> = self.vehicles.iter().map(|v| v.position).collect();
        let network = &self.road_network;
        for (index, ped) in self.pedestrians.iter_mut().enumerate() {
            let hint = sidewalk_hint(network, ped.position, ped.wander_target);
            ped.step(dt, &ped_positions, index, &vehicle_positions, hint);
        }
    }

    /// Spawns ambient vehicles and pedestrians in the camera's forward field of interest.
    fn attempt_spawn(&mut self, player_pos: Vec3, player_forward: Vec3) {
        let forward = if player_forward.length_squared() > 1.0e-6 {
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
                    let distance = (closest - player_pos).length();
                    let in_annulus = distance >= self.config.spawn_inner_radius
                        && distance <= self.config.spawn_outer_radius;
                    let clear = self
                        .vehicles
                        .iter()
                        .all(|v| (v.position - closest).length_squared() > 8.0 * 8.0);
                    if in_annulus && clear {
                        if let Some(lane) = self.road_network.lanes.get(&lane_id) {
                            let progress = (closest - start)
                                .dot(&direction)
                                .clamp(0.0, (length - 6.0).max(0.0));
                            // Never materialise inside an intersection box.
                            let near_intersection = self
                                .road_network
                                .nodes
                                .get(&lane.end_node_id)
                                .is_some_and(|n| {
                                    n.is_intersection && progress > length - INTERSECTION_APPROACH
                                })
                                || self
                                    .road_network
                                    .nodes
                                    .get(&lane.start_node_id)
                                    .is_some_and(|n| {
                                        n.is_intersection && progress < INTERSECTION_EXIT
                                    });
                            if !near_intersection {
                                let vehicle_id = self.next_entity_id;
                                self.next_entity_id += 1;
                                let limit = lane.speed_limit_mps();
                                let position = start
                                    + direction * progress
                                    + right_of(direction) * lane.lane_offset();
                                self.vehicles.push(AmbientVehicle {
                                    id: vehicle_id,
                                    position,
                                    velocity: Vec3::ZERO,
                                    speed: limit * 0.5,
                                    target_speed: limit,
                                    current_lane_id: lane_id,
                                    target_node_id: lane.end_node_id,
                                    model_id: (vehicle_id % 5) as u32,
                                });
                            }
                        }
                    }
                }
            }
        }

        // Spawn pedestrian if below capacity.
        if self.pedestrians.len() < self.config.max_pedestrians {
            let ped_id = self.next_entity_id;
            self.next_entity_id += 1;

            let angle = (ped_id as f32 * 0.77).sin() * 0.8; // Bias toward player front
            let lateral_offset = Vec3::new(-forward.z, 0.0, forward.x) * (angle * 25.0);
            let mut spawn_pos =
                player_pos + forward * self.config.spawn_inner_radius + lateral_offset;

            // Snap onto the sidewalk when a road is nearby.
            if let Some(hint) =
                sidewalk_hint(&self.road_network, spawn_pos, spawn_pos + forward * 15.0)
            {
                if (hint.point - spawn_pos).length() < 8.0 {
                    spawn_pos = hint.point;
                }
            }

            let clear = self
                .pedestrians
                .iter()
                .all(|p| (p.position - spawn_pos).length_squared() > 1.0);
            if clear {
                self.pedestrians.push(AmbientPedestrian {
                    id: ped_id,
                    position: spawn_pos,
                    velocity: Vec3::ZERO,
                    wander_target: spawn_pos + forward * 15.0,
                    walk_speed: 1.4,
                    is_panicked: false,
                });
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

    /// Runs a seeded scenario and returns a compact, bit-exact fingerprint.
    fn seeded_run(seed: u64) -> Vec<(u64, u32, u32, u32)> {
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
        manager
            .vehicles
            .iter()
            .map(|v| {
                (
                    v.id,
                    v.position.x.to_bits(),
                    v.position.z.to_bits(),
                    v.current_lane_id,
                )
            })
            .collect()
    }

    #[test]
    fn seeded_simulation_replays_identically() {
        let first = seeded_run(0x5EED_2026);
        let second = seeded_run(0x5EED_2026);
        assert!(!first.is_empty(), "scenario should produce vehicles");
        assert_eq!(first, second, "same seed must produce the same simulation");
    }
}
