//! Game-side navigation for the Prologue: bake once, query, steer, invalidate.
//!
//! [`Navigator`] wraps [`ow_world::navigation`] for the game:
//!
//! * **Bake from the level** - [`Navigator::new`] rasterises [`Level`] bounds,
//!   terrain and colliders into a walkable [`NavGrid`] through `NavBaker`.
//!   `Floor` colliders are ground, not obstacles (the terrain heightfield
//!   already carries them). `Solid` colliders always block. A closed `Door`
//!   blocks and an `OpenDoor` does not, so the vault is shut to navigation
//!   until the mission opens it.
//! * **Queries for every agent** - [`Navigator::find_path`] returns a smoothed
//!   [`Path`]. Cops and peds share one grid, baked at the widest agent radius;
//!   per-kind differences live in the steering profiles on [`NavAgent`].
//! * **Following** - [`Navigator::follow`] advances a [`PathCursor`] and steers
//!   a [`NavAgent`] toward the active waypoint with a bounded turn rate. Yaw 0
//!   faces +Z and forward is `(sin yaw, 0, cos yaw)`, the same convention as
//!   `actors::forward` and the vehicle sim.
//! * **Invalidation** - every bake carries a generation. [`Navigator::sync`]
//!   compares the level against the baked state: an unchanged level costs
//!   nothing, a door tag flip is applied incrementally through
//!   `NavBaker::set_obstacle_enabled`, and any other collider/terrain/bounds
//!   change re-bakes. A [`Path`] from an older generation is stale, and
//!   [`Navigator::follow`] refuses to move an agent along it.
//!
//! # Hostile input policy
//!
//! One policy, pinned by the tests:
//!
//! * Non-finite query positions are rejected, never repaired into cell 0:
//!   [`Navigator::find_path`] returns `None`.
//! * An unreachable goal returns `None`; callers keep their previous plan.
//! * A zero agent radius is valid and simply does not dilate obstacles.
//! * A degenerate (or empty) level bakes a single walkable cell instead of
//!   panicking; a fully blocked grid has no path.
//! * A non-finite agent pose stops steering ([`FollowStatus::Idle`]); a
//!   poisoned value never reaches the position.
//! * A stale path never moves an agent ([`FollowStatus::Stale`]).

use ow_math::Vec3;
use ow_physics::{Heightfield, AABB};
use ow_world::navigation::{NavBakeConfig, NavBaker, NavGrid, NavObstacleId, NavPath, NavScratch};

use crate::level::{BoxCollider, ColliderTag, Level};

/// Outcome of [`Navigator::sync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavSync {
    /// The level matches the bake; the grid was not touched.
    Unchanged,
    /// Door state changed and the affected cells were re-evaluated.
    Incremental {
        /// Cells that crossed between walkable and blocked.
        ///
        /// This is a diagnostic, never a change signal: opening a door whose
        /// cells another obstacle still covers reports `0`, yet the bake
        /// advanced (the generation bumped and older paths are stale). Use
        /// [`NavSync::changed`] to decide whether to invalidate paths.
        updated_cells: usize,
    },
    /// Colliders, terrain or bounds changed; the whole grid was re-baked.
    Rebaked,
}

impl NavSync {
    /// Whether the navigation state changed (and older paths are stale).
    pub fn changed(self) -> bool {
        !matches!(self, NavSync::Unchanged)
    }
}

/// A path returned by [`Navigator::find_path`], tagged with the bake it was
/// planned on.
#[derive(Clone, Debug)]
pub struct Path {
    inner: NavPath,
    generation: u64,
}

impl Path {
    /// Smoothed world-space waypoints, start first.
    pub fn points(&self) -> &[Vec3] {
        &self.inner.points
    }

    /// Raw cell corridor before smoothing.
    pub fn cells(&self) -> &[(usize, usize)] {
        &self.inner.cells
    }

    /// Total length of the smoothed polyline.
    pub fn length(&self) -> f32 {
        self.inner.length
    }

    /// Traversal cost accumulated by A*, including cell costs and portals.
    pub fn cost(&self) -> f32 {
        self.inner.cost
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn destination(&self) -> Option<Vec3> {
        self.inner.destination()
    }

    /// Bake generation this path was planned on.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Kinematic state steered along a [`Path`] by [`Navigator::follow`].
#[derive(Clone, Copy, Debug)]
pub struct NavAgent {
    /// Feet position; `y` is carried untouched (the game grounds actors).
    pub position: Vec3,
    /// Heading in radians: 0 faces +Z, increasing toward +X.
    pub yaw: f32,
    /// Cruise speed in world units per second.
    pub max_speed: f32,
    /// Turn limit in radians per second.
    pub max_turn_rate: f32,
    /// Distance at which a waypoint counts as reached.
    pub arrive_radius: f32,
}

impl NavAgent {
    /// A running cop profile: fast, tight turns, generous arrival radius.
    pub fn cop(position: Vec3, yaw: f32) -> Self {
        Self {
            position,
            yaw,
            max_speed: 4.6,
            max_turn_rate: 7.5,
            arrive_radius: 0.5,
        }
    }

    /// A walking ped profile: slow, loose turns, tight arrival radius.
    pub fn ped(position: Vec3, yaw: f32) -> Self {
        Self {
            position,
            yaw,
            max_speed: 1.6,
            max_turn_rate: 4.5,
            arrive_radius: 0.35,
        }
    }
}

/// Per-agent progress along a [`Path`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathCursor {
    waypoint: usize,
}

impl PathCursor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Index of the waypoint the agent is currently heading for.
    pub fn waypoint(&self) -> usize {
        self.waypoint
    }

    /// Restart from the first waypoint (call when assigning a new path).
    pub fn reset(&mut self) {
        self.waypoint = 0;
    }
}

/// Where a [`Navigator::follow`] step left an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowStatus {
    /// Moved toward the current waypoint.
    Moving,
    /// Reached the end of the path; the agent is inside the arrival radius.
    Arrived,
    /// The path was baked against an older level state; nothing moved.
    Stale,
    /// No usable path or agent state; nothing moved.
    Idle,
}

/// Level state the current bake reflects, for cheap change detection.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LevelKey {
    /// Bit patterns of bounds min/max X and Z (Y does not affect the bake).
    bounds: [u32; 4],
    /// Terrain content signature, or 0 when there is no terrain.
    terrain: u64,
    terrain_present: bool,
}

/// One collider as registered with the baker, so tag flips can be applied
/// incrementally without a re-bake.
#[derive(Clone, Copy)]
struct TrackedCollider {
    center: Vec3,
    half: Vec3,
    id: u8,
    tag: ColliderTag,
    /// Obstacle handle for `Solid`/`Door`/`OpenDoor` registrations.
    handle: Option<NavObstacleId>,
    /// Whether the registered obstacle is currently enabled (blocking).
    enabled: bool,
}

impl TrackedCollider {
    /// Geometry and script id; a change here invalidates the whole bake.
    fn geometry_matches(&self, collider: &BoxCollider) -> bool {
        self.center == collider.center && self.half == collider.half && self.id == collider.id
    }
}

/// Baked level navigation with generation-tagged paths.
///
/// One navigator owns one bake, so a query needs `&mut self` for its reusable
/// scratch buffers. Agents keep their own [`PathCursor`].
pub struct Navigator {
    baker: NavBaker,
    config: NavBakeConfig,
    scratch: NavScratch,
    key: LevelKey,
    tracked: Vec<TrackedCollider>,
    generation: u64,
    last_updated_cells: usize,
}

impl Navigator {
    /// Bakes `level` with `config` (which is sanitised by the baker).
    ///
    /// # Panics
    ///
    /// Panics when the baked grid exceeds `config.max_cells` or overflows
    /// `usize`, exactly like `NavBaker::bake`: raise the budget or fix the
    /// level bounds deliberately instead of getting a silently truncated grid.
    pub fn new(level: &Level, config: NavBakeConfig) -> Self {
        let config = config.sanitized();
        let (baker, tracked) = bake_level(level, config);
        Self {
            baker,
            config,
            scratch: NavScratch::default(),
            key: level_key(level),
            tracked,
            generation: 1,
            last_updated_cells: 0,
        }
    }

    /// Bakes `level` with [`NavBakeConfig::default`].
    pub fn from_level(level: &Level) -> Self {
        Self::new(level, NavBakeConfig::default())
    }

    /// The sanitised configuration in use.
    pub fn config(&self) -> NavBakeConfig {
        self.config
    }

    /// The baked grid (read-only).
    pub fn grid(&self) -> &NavGrid {
        self.baker.grid()
    }

    /// Bake generation; bumps on every re-bake or applied door change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Cells that crossed between walkable and blocked during the last
    /// incremental door update (0 after a bake).
    ///
    /// A door flip that leaves every cell blocked by another obstacle reports
    /// `0` even though it was applied; use [`NavSync::changed`] or
    /// [`Self::generation`] to detect that the bake moved.
    pub fn last_updated_cells(&self) -> usize {
        self.last_updated_cells
    }

    /// Brings the bake up to date with `level`.
    ///
    /// Call this after a door opens/closes or any collider, terrain or bounds
    /// change. Door tag flips (`Door` <-> `OpenDoor`) are incremental; every
    /// other change re-bakes. Either way, paths from before the change become
    /// stale.
    ///
    /// Every door flip is applied to the grid even when the reported
    /// `updated_cells` is `0`: the baker keeps per-cell obstacle hit counts, so
    /// opening a door that another obstacle still covers changes the counts
    /// without changing walkability. The count only feeds
    /// [`Self::last_updated_cells`] and [`NavSync::Incremental`]; it never
    /// decides whether the flip is applied.
    pub fn sync(&mut self, level: &Level) -> NavSync {
        let key = level_key(level);
        let geometry_changed = level.colliders.len() != self.tracked.len()
            || level
                .colliders
                .iter()
                .zip(&self.tracked)
                .any(|(collider, tracked)| !tracked.geometry_matches(collider));
        if key != self.key || geometry_changed {
            self.rebake(level);
            return NavSync::Rebaked;
        }

        let mut updates: Vec<(NavObstacleId, bool)> = Vec::new();
        for (collider, tracked) in level.colliders.iter().zip(&self.tracked) {
            if collider.tag == tracked.tag {
                continue;
            }
            match (tracked.handle, obstacle_enabled(collider.tag)) {
                (Some(handle), Some(want)) => {
                    if want != tracked.enabled {
                        updates.push((handle, want));
                    }
                }
                // A `Floor` entering or leaving the obstacle set needs a bake.
                _ => {
                    self.rebake(level);
                    return NavSync::Rebaked;
                }
            }
        }

        // Tags may have changed without changing the grid (for example
        // `Solid` -> `Door`, both blocking): refresh them, but do not
        // invalidate paths for a no-op.
        for (collider, tracked) in level.colliders.iter().zip(self.tracked.iter_mut()) {
            tracked.tag = collider.tag;
            tracked.enabled = obstacle_enabled(collider.tag).unwrap_or(false);
        }
        if updates.is_empty() {
            return NavSync::Unchanged;
        }

        // Apply each flip first and read the count afterwards: the baker
        // updates its per-cell hit counts even when no cell crosses between
        // covered and uncovered, so a 0 count must never gate the work.
        let mut cells = 0;
        for (handle, want) in updates {
            let applied = self.baker.set_obstacle_enabled(handle, want);
            debug_assert!(applied, "a tracked obstacle handle must stay registered");
            if applied {
                cells += self.baker.last_updated_cells();
            }
        }
        self.generation = self.generation.wrapping_add(1);
        self.last_updated_cells = cells;
        NavSync::Incremental {
            updated_cells: cells,
        }
    }

    /// Plans a path between two world positions.
    ///
    /// Blocked endpoints snap up to four cells away (the underlying grid's
    /// documented tolerance). Non-finite positions are rejected and the goal
    /// must be reachable; both return `None`.
    pub fn find_path(&mut self, start: Vec3, goal: Vec3) -> Option<Path> {
        let inner = self
            .baker
            .grid()
            .find_path_with(start, goal, &mut self.scratch)?;
        Some(Path {
            inner,
            generation: self.generation,
        })
    }

    /// A* over cells, returning the smoothed corridor.
    pub fn find_path_cells(&mut self, start: (usize, usize), goal: (usize, usize)) -> Option<Path> {
        let inner = self
            .baker
            .grid()
            .find_path_cells_with(start, goal, &mut self.scratch)?;
        Some(Path {
            inner,
            generation: self.generation,
        })
    }

    /// Whether `path` was planned on the current bake.
    pub fn path_is_current(&self, path: &Path) -> bool {
        path.generation == self.generation
    }

    /// Nearest walkable cell centre to `point`, tolerating points inside walls.
    pub fn nearest_walkable(&self, point: Vec3) -> Option<Vec3> {
        let grid = self.baker.grid();
        let (x, z) = grid.cell_at(point)?;
        let (x, z) = grid.nearest_walkable((x, z), 8)?;
        Some(grid.world_of(x, z))
    }

    /// Steers `agent` one step along `path` and advances `cursor`.
    ///
    /// The agent turns toward the active waypoint at most
    /// [`NavAgent::max_turn_rate`] radians per second and walks forward at
    /// [`NavAgent::max_speed`] (turning in place when the waypoint is behind),
    /// slowing down on the final leg so it settles inside
    /// [`NavAgent::arrive_radius`]. `position.y` is never touched.
    ///
    /// Hostile state never moves anything: a non-finite pose returns
    /// [`FollowStatus::Idle`], a stale path returns [`FollowStatus::Stale`],
    /// and a non-finite or non-positive `dt` reports the current status
    /// without integrating.
    pub fn follow(
        &self,
        path: &Path,
        cursor: &mut PathCursor,
        agent: &mut NavAgent,
        dt: f32,
    ) -> FollowStatus {
        if !self.path_is_current(path) {
            return FollowStatus::Stale;
        }
        let points = &path.inner.points;
        if points.is_empty() {
            return FollowStatus::Idle;
        }
        if !position_is_finite(agent.position) || !agent.yaw.is_finite() {
            return FollowStatus::Idle;
        }
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let arrive = if agent.arrive_radius.is_finite() {
            agent.arrive_radius.max(0.01)
        } else {
            0.35
        };

        let last = points.len() - 1;
        let mut index = cursor.waypoint.min(last);
        while index < last && xz_distance(agent.position, points[index]) <= arrive {
            index += 1;
        }
        cursor.waypoint = index;

        let target = points[index];
        let dx = target.x - agent.position.x;
        let dz = target.z - agent.position.z;
        let dist = dx.hypot(dz);
        if index == last && dist <= arrive {
            return FollowStatus::Arrived;
        }
        if dt == 0.0 || dist <= f32::EPSILON {
            return FollowStatus::Moving;
        }

        let turn = wrap_angle(dx.atan2(dz) - agent.yaw);
        let max_turn = agent.max_turn_rate.max(0.0) * dt;
        agent.yaw = wrap_angle(agent.yaw + turn.clamp(-max_turn, max_turn));

        let max_speed = if agent.max_speed.is_finite() {
            agent.max_speed.max(0.0)
        } else {
            0.0
        };
        let speed = if turn.abs() > std::f32::consts::FRAC_PI_2 {
            // The waypoint is behind: turn in place instead of orbiting it.
            0.0
        } else if index == last {
            max_speed * (dist / (arrive * 4.0)).clamp(0.25, 1.0)
        } else {
            max_speed
        };
        let step = (speed * dt).min(dist);
        agent.position.x += agent.yaw.sin() * step;
        agent.position.z += agent.yaw.cos() * step;
        FollowStatus::Moving
    }

    fn rebake(&mut self, level: &Level) {
        let (baker, tracked) = bake_level(level, self.config);
        self.baker = baker;
        self.tracked = tracked;
        self.key = level_key(level);
        self.generation = self.generation.wrapping_add(1);
        self.last_updated_cells = 0;
    }
}

/// Whether a collider with `tag` is registered with the baker, and if so
/// whether the obstacle blocks. `Floor` is ground the terrain already covers.
fn obstacle_enabled(tag: ColliderTag) -> Option<bool> {
    match tag {
        ColliderTag::Solid | ColliderTag::Door => Some(true),
        ColliderTag::Floor => None,
        ColliderTag::OpenDoor => Some(false),
    }
}

fn collider_aabb(collider: &BoxCollider) -> AABB {
    AABB::new(collider.min(), collider.max())
}

fn level_key(level: &Level) -> LevelKey {
    LevelKey {
        bounds: [
            level.bounds_min.x.to_bits(),
            level.bounds_min.z.to_bits(),
            level.bounds_max.x.to_bits(),
            level.bounds_max.z.to_bits(),
        ],
        terrain: level
            .terrain
            .as_ref()
            .map_or(0, |terrain| terrain.signature()),
        terrain_present: level.terrain.is_some(),
    }
}

/// A flat ground plane covering the level bounds, used only when the level
/// has no terrain: navigation should not become impossible just because a
/// level never baked a heightfield.
fn flat_field(level: &Level) -> Heightfield {
    let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
    let min_x = finite(level.bounds_min.x).min(finite(level.bounds_max.x));
    let max_x = finite(level.bounds_min.x).max(finite(level.bounds_max.x));
    let min_z = finite(level.bounds_min.z).min(finite(level.bounds_max.z));
    let max_z = finite(level.bounds_min.z).max(finite(level.bounds_max.z));
    let span = (max_x - min_x).max(max_z - min_z).max(1.0);
    Heightfield::flat(Vec3::new(min_x, 0.0, min_z), 2, span, 0.0)
}

/// Bakes the level and registers every collider, returning the baker and the
/// per-collider tracking records.
fn bake_level(level: &Level, config: NavBakeConfig) -> (NavBaker, Vec<TrackedCollider>) {
    let fallback;
    let field = match &level.terrain {
        Some(terrain) => terrain.heightfield(),
        None => {
            fallback = flat_field(level);
            &fallback
        }
    };
    let mut baker = NavBaker::bake(AABB::new(level.bounds_min, level.bounds_max), config, field);

    let mut tracked = Vec::with_capacity(level.colliders.len());
    for collider in &level.colliders {
        let enabled = obstacle_enabled(collider.tag);
        let handle = match enabled {
            Some(enabled) => {
                let id = baker.add_obstacle(collider_aabb(collider));
                if !enabled {
                    // An already opened door is registered but disabled, so a
                    // later re-close stays incremental.
                    baker.set_obstacle_enabled(id, false);
                }
                Some(id)
            }
            None => None,
        };
        tracked.push(TrackedCollider {
            center: collider.center,
            half: collider.half,
            id: collider.id,
            tag: collider.tag,
            handle,
            enabled: enabled.unwrap_or(false),
        });
    }
    (baker, tracked)
}

fn position_is_finite(position: Vec3) -> bool {
    position.x.is_finite() && position.y.is_finite() && position.z.is_finite()
}

fn xz_distance(a: Vec3, b: Vec3) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

/// Wraps an angle into `[-PI, PI)`; a non-finite angle becomes 0.
fn wrap_angle(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::GroundField;

    fn test_config() -> NavBakeConfig {
        NavBakeConfig {
            cell_size: 1.0,
            agent_radius: 0.35,
            ..NavBakeConfig::default()
        }
    }

    /// A 28 x 20 metre flat district with `colliders`; starts from the shipped
    /// level so new `Level` fields keep compiling here.
    fn fixture_level(colliders: Vec<BoxCollider>) -> Level {
        let mut level = Level::procedural();
        level.bounds_min = Vec3::new(-2.0, -2.0, -2.0);
        level.bounds_max = Vec3::new(26.0, 6.0, 18.0);
        level.colliders = colliders;
        level.set_terrain(Some(GroundField::new(Heightfield::flat(
            Vec3::new(-2.0, 0.0, -2.0),
            31,
            1.0,
            0.0,
        ))));
        level
    }

    fn solid(min: Vec3, max: Vec3) -> BoxCollider {
        BoxCollider::solid((min + max) * 0.5, (max - min) * 0.5)
    }

    fn tagged(min: Vec3, max: Vec3, tag: ColliderTag, id: u8) -> BoxCollider {
        BoxCollider {
            center: (min + max) * 0.5,
            half: (max - min) * 0.5,
            tag,
            id,
        }
    }

    /// Asserts the incrementally maintained grid equals a fresh bake of
    /// `level`: same shape and the same blocked/cost state on every cell.
    fn assert_matches_rebake(nav: &Navigator, level: &Level) {
        let fresh = Navigator::new(level, test_config());
        let (incremental, rebaked) = (nav.grid(), fresh.grid());
        assert_eq!(
            (
                incremental.width(),
                incremental.height(),
                incremental.cell_size()
            ),
            (rebaked.width(), rebaked.height(), rebaked.cell_size()),
            "grid shape drifted from a full rebake"
        );
        assert_eq!(incremental.origin(), rebaked.origin());
        for z in 0..incremental.height() {
            for x in 0..incremental.width() {
                assert_eq!(
                    incremental.is_blocked(x, z),
                    rebaked.is_blocked(x, z),
                    "cell ({x}, {z}) walkability drifted from a full rebake"
                );
                assert_eq!(
                    incremental.cost(x, z),
                    rebaked.cost(x, z),
                    "cell ({x}, {z}) cost drifted from a full rebake"
                );
            }
        }
    }

    /// Street-side start and vault-side goal, with the bank wall between them.
    const STREET: Vec3 = Vec3::new(2.0, 0.0, 8.0);
    const VAULT: Vec3 = Vec3::new(22.0, 0.0, 8.0);

    /// The bank wall on x = 12..13 with a 2 m vault doorway at z = 7..9.
    fn bank_fixture(door_tag: ColliderTag) -> Level {
        fixture_level(vec![
            solid(Vec3::new(12.0, 0.0, 0.0), Vec3::new(13.0, 4.0, 7.0)),
            solid(Vec3::new(12.0, 0.0, 9.0), Vec3::new(13.0, 4.0, 16.0)),
            tagged(
                Vec3::new(12.0, 0.0, 7.0),
                Vec3::new(13.0, 4.0, 9.0),
                door_tag,
                1,
            ),
        ])
    }

    #[test]
    fn street_cop_paths_around_the_bank_wall_and_through_the_opened_vault_door() {
        let level = bank_fixture(ColliderTag::Door);
        let mut nav = Navigator::new(&level, test_config());
        let door_cells: Vec<(usize, usize)> =
            [Vec3::new(12.5, 0.0, 7.5), Vec3::new(12.5, 0.0, 8.5)]
                .iter()
                .filter_map(|point| nav.grid().cell_at(*point))
                .collect();
        assert_eq!(door_cells.len(), 2, "fixture must line up with the grid");

        let closed = nav
            .find_path(STREET, VAULT)
            .expect("a route around the wall");
        assert!(
            closed.cells().iter().all(|cell| !door_cells.contains(cell)),
            "the closed vault door was crossed: {:?}",
            closed.cells()
        );
        assert!(
            closed.cells().iter().any(|&(_, z)| z <= 1 || z >= 18),
            "the closed-door path must round the bank wall: {:?}",
            closed.cells()
        );

        // Opening the vault door is an incremental update, not a re-bake.
        let mut opened = level.clone();
        opened.colliders[2].tag = ColliderTag::OpenDoor;
        assert_eq!(
            nav.sync(&opened),
            NavSync::Incremental { updated_cells: 2 },
            "only the two door cells change"
        );
        assert!(nav.grid().is_walkable(door_cells[0].0, door_cells[0].1));

        // The pre-open path is stale and must not steer the cop.
        assert!(!nav.path_is_current(&closed));
        let mut cursor = PathCursor::new();
        let mut cop = NavAgent::cop(STREET, std::f32::consts::FRAC_PI_2);
        let before = cop.position;
        assert_eq!(
            nav.follow(&closed, &mut cursor, &mut cop, 1.0 / 60.0),
            FollowStatus::Stale
        );
        assert_eq!(cop.position, before);

        let open = nav
            .find_path(STREET, VAULT)
            .expect("through the opened door");
        assert!(
            open.cells().iter().any(|cell| door_cells.contains(cell)),
            "the opened door was not used: {:?}",
            open.cells()
        );
        assert!(open.cost() < closed.cost(), "the doorway must be shorter");
    }

    /// A door opening under another obstacle changes no walkable cell, so the
    /// diagnostic count is 0 - but the flip must still be applied. Once the
    /// other obstacle leaves, the already-open door is what keeps the doorway
    /// passable, and closing it blocks the doorway again.
    #[test]
    fn a_door_opening_under_another_obstacle_is_still_applied() {
        let mut level = bank_fixture(ColliderTag::Door);
        // A crate fills exactly the doorway box, so every door cell is shared.
        level.colliders.push(tagged(
            Vec3::new(12.0, 0.0, 7.0),
            Vec3::new(13.0, 4.0, 9.0),
            ColliderTag::Solid,
            2,
        ));
        let mut nav = Navigator::new(&level, test_config());
        let door_cells: Vec<(usize, usize)> =
            [Vec3::new(12.5, 0.0, 7.5), Vec3::new(12.5, 0.0, 8.5)]
                .iter()
                .filter_map(|point| nav.grid().cell_at(*point))
                .collect();
        assert_eq!(door_cells.len(), 2, "fixture must line up with the grid");

        // Opening the door: the crate still blocks every doorway cell.
        let generation = nav.generation();
        level.colliders[2].tag = ColliderTag::OpenDoor;
        let opened = nav.sync(&level);
        assert_eq!(opened, NavSync::Incremental { updated_cells: 0 });
        assert!(opened.changed(), "a 0 count must not read as no change");
        assert!(nav.generation() > generation, "the bake still advanced");
        for &(x, z) in &door_cells {
            assert!(!nav.grid().is_walkable(x, z), "the crate still blocks");
        }
        let around = nav
            .find_path(STREET, VAULT)
            .expect("a route around the wall");
        assert!(around.cells().iter().all(|cell| !door_cells.contains(cell)));

        // Removing the crate re-bakes: the already-open door now connects.
        level.colliders.pop();
        assert_eq!(nav.sync(&level), NavSync::Rebaked);
        let through = nav
            .find_path(STREET, VAULT)
            .expect("through the opened door");
        assert!(
            through.cells().iter().any(|cell| door_cells.contains(cell)),
            "the opened door was not used: {:?}",
            through.cells()
        );

        // Closing the door blocks the doorway again, incrementally.
        level.colliders[2].tag = ColliderTag::Door;
        assert_eq!(nav.sync(&level), NavSync::Incremental { updated_cells: 2 });
        for &(x, z) in &door_cells {
            assert!(!nav.grid().is_walkable(x, z));
        }
        assert!(
            nav.find_path(STREET, VAULT).is_some(),
            "still a route around"
        );
        assert_matches_rebake(&nav, &level);
    }

    /// A sequence of overlapping door toggles, including flips whose count is
    /// 0, must leave the incremental grid identical to a full rebake at every
    /// step: hit counts have to chain across the masked flips.
    #[test]
    fn overlapping_door_toggles_match_a_full_rebake() {
        let pile = (Vec3::new(4.0, 0.0, 4.0), Vec3::new(8.0, 4.0, 8.0));
        let mut level = fixture_level(vec![
            tagged(pile.0, pile.1, ColliderTag::Door, 1),
            tagged(pile.0, pile.1, ColliderTag::Door, 2),
            tagged(pile.0, pile.1, ColliderTag::Door, 3),
            // A fourth door overlapping the pile's far corner.
            tagged(
                Vec3::new(6.0, 0.0, 6.0),
                Vec3::new(10.0, 4.0, 10.0),
                ColliderTag::Door,
                4,
            ),
        ]);
        let mut nav = Navigator::new(&level, test_config());

        let flips = [
            (0, ColliderTag::OpenDoor), // masked by doors 2 and 3
            (1, ColliderTag::OpenDoor), // masked by door 3
            (2, ColliderTag::OpenDoor), // the pile finally clears
            (3, ColliderTag::OpenDoor), // the overlapping door opens too
            (0, ColliderTag::Door),
            (1, ColliderTag::Door),
            (2, ColliderTag::Door),
            (0, ColliderTag::OpenDoor),
            (1, ColliderTag::OpenDoor),
            (3, ColliderTag::Door),
            (2, ColliderTag::OpenDoor),
            (3, ColliderTag::OpenDoor),
        ];
        let mut counts = Vec::new();
        for (index, tag) in flips {
            level.colliders[index].tag = tag;
            let sync = nav.sync(&level);
            let NavSync::Incremental { updated_cells } = sync else {
                panic!("a real tag flip must stay incremental, got {sync:?}");
            };
            counts.push(updated_cells);
            assert_matches_rebake(&nav, &level);
        }
        assert_eq!(
            &counts[..3],
            &[0, 0, 12],
            "the masked flips cross no walkable cell until the last cover leaves"
        );
    }

    #[test]
    fn stale_path_after_a_collider_change_is_never_followed() {
        let mut level = bank_fixture(ColliderTag::OpenDoor);
        let mut nav = Navigator::new(&level, test_config());
        let path = nav.find_path(STREET, VAULT).expect("the door is open");
        assert!(nav.path_is_current(&path));

        // A new wall across the street invalidates the bake.
        level
            .colliders
            .push(solid(Vec3::new(4.0, 0.0, -2.0), Vec3::new(5.0, 4.0, 18.0)));
        assert_eq!(nav.sync(&level), NavSync::Rebaked);
        assert!(!nav.path_is_current(&path));

        let mut cursor = PathCursor::new();
        let mut cop = NavAgent::cop(STREET, 0.0);
        let before = cop.position;
        assert_eq!(
            nav.follow(&path, &mut cursor, &mut cop, 1.0 / 60.0),
            FollowStatus::Stale
        );
        assert_eq!(cop.position, before);

        assert!(
            nav.find_path(STREET, VAULT).is_none(),
            "the new wall cuts every route"
        );
    }

    #[test]
    fn sync_is_a_no_op_until_the_level_changes() {
        let level = bank_fixture(ColliderTag::Door);
        let mut nav = Navigator::new(&level, test_config());
        let generation = nav.generation();
        assert_eq!(nav.sync(&level), NavSync::Unchanged);
        assert_eq!(nav.generation(), generation);
        assert!(!NavSync::Unchanged.changed());
    }

    #[test]
    fn follow_consumes_waypoints_and_arrives() {
        let level = fixture_level(Vec::new());
        let mut nav = Navigator::new(&level, test_config());
        let start = Vec3::new(2.0, 0.0, 8.0);
        let goal = Vec3::new(10.0, 0.0, 8.0);
        let path = nav.find_path(start, goal).expect("open street");
        let mut cursor = PathCursor::new();
        let mut cop = NavAgent::cop(start, std::f32::consts::FRAC_PI_2);

        let mut arrived = false;
        for _ in 0..600 {
            match nav.follow(&path, &mut cursor, &mut cop, 1.0 / 60.0) {
                FollowStatus::Arrived => {
                    arrived = true;
                    break;
                }
                FollowStatus::Moving => {}
                other => panic!("unexpected follow status {other:?}"),
            }
        }
        assert!(arrived, "the cop did not reach the goal in 10 s");
        assert!(cop.position.x > start.x, "the cop must move toward +X");
        assert!(
            xz_distance(cop.position, goal) <= cop.arrive_radius + 1.0e-3,
            "arrived outside the radius: {:?}",
            cop.position
        );
        assert_eq!(cursor.waypoint(), path.points().len() - 1);

        // Zero time reports without moving.
        let before = cop.position;
        assert_eq!(
            nav.follow(&path, &mut cursor, &mut cop, 0.0),
            FollowStatus::Arrived
        );
        assert_eq!(cop.position, before);
    }

    #[test]
    fn hostile_inputs_follow_the_documented_policy() {
        let level = bank_fixture(ColliderTag::OpenDoor);
        let mut nav = Navigator::new(&level, test_config());

        // Non-finite query positions are rejected, never snapped to cell 0.
        assert!(nav
            .find_path(STREET, Vec3::new(f32::NAN, 0.0, 8.0))
            .is_none());
        assert!(nav
            .find_path(Vec3::new(2.0, 0.0, f32::INFINITY), VAULT)
            .is_none());

        // Zero agent radius is valid and does not dilate obstacles.
        let mut bare = Navigator::new(
            &level,
            NavBakeConfig {
                agent_radius: 0.0,
                ..test_config()
            },
        );
        assert!(bare.find_path(STREET, VAULT).is_some());

        // A degenerate level bakes one cell instead of panicking.
        let mut empty = fixture_level(Vec::new());
        empty.bounds_min = Vec3::ZERO;
        empty.bounds_max = Vec3::ZERO;
        let mut tiny = Navigator::new(&empty, test_config());
        assert_eq!((tiny.grid().width(), tiny.grid().height()), (1, 1));
        assert!(tiny
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(0.5, 0.0, 0.5))
            .is_some());
        assert!(tiny
            .find_path(Vec3::new(0.5, 0.0, 0.5), Vec3::new(9.5, 0.0, 9.5))
            .is_none());

        // A fully blocked grid has no walkable cell at all.
        let blocked = fixture_level(vec![solid(
            Vec3::new(-10.0, -1.0, -10.0),
            Vec3::new(40.0, 4.0, 30.0),
        )]);
        let mut walled = Navigator::new(&blocked, test_config());
        assert!(walled.find_path(STREET, VAULT).is_none());

        // A poisoned agent is never moved; the path itself stays valid.
        let path = nav.find_path(STREET, VAULT).expect("open door");
        let mut cursor = PathCursor::new();
        let mut poisoned = NavAgent::cop(Vec3::new(f32::NAN, 0.0, 8.0), 0.0);
        assert_eq!(
            nav.follow(&path, &mut cursor, &mut poisoned, 1.0 / 60.0),
            FollowStatus::Idle
        );
        assert!(
            poisoned.position.x.is_nan(),
            "the pose is never repaired in place"
        );
    }

    #[test]
    fn cop_and_ped_profiles_are_finite_and_ordered() {
        let cop = NavAgent::cop(Vec3::ZERO, 0.0);
        let ped = NavAgent::ped(Vec3::ZERO, 0.0);
        assert!(cop.max_speed > ped.max_speed);
        for agent in [cop, ped] {
            assert!(agent.max_speed.is_finite() && agent.max_speed > 0.0);
            assert!(agent.max_turn_rate.is_finite() && agent.max_turn_rate > 0.0);
            assert!(agent.arrive_radius.is_finite() && agent.arrive_radius > 0.0);
        }
    }

    #[test]
    fn path_queries_are_deterministic() {
        let level = bank_fixture(ColliderTag::Door);
        let mut a = Navigator::new(&level, test_config());
        let mut b = Navigator::new(&level, test_config());
        let first = a.find_path(STREET, VAULT).expect("around the wall");
        let again = a.find_path(STREET, VAULT).expect("around the wall");
        let other = b.find_path(STREET, VAULT).expect("around the wall");
        for path in [&again, &other] {
            assert_eq!(first.cells(), path.cells());
            assert_eq!(first.points(), path.points());
            assert_eq!(first.cost(), path.cost());
            assert_eq!(first.length(), path.length());
        }
    }

    #[test]
    fn procedural_level_bakes_and_routes_from_the_street_into_the_bank() {
        let level = Level::procedural();
        let mut nav = Navigator::from_level(&level);
        assert!(nav.grid().width() > 100 && nav.grid().height() > 100);

        let street = Vec3::new(0.0, 0.0, -20.0);
        let lobby = Vec3::new(0.0, 0.0, 10.0);
        let path = nav
            .find_path(street, lobby)
            .expect("street to lobby through the bank entrance");
        assert!(path.length() > 20.0);
        assert!(nav.nearest_walkable(street).is_some());

        // The vault stays shut until the mission opens the door.
        assert!(nav.find_path(lobby, Vec3::new(0.0, 0.0, 40.0)).is_none());
    }
}
