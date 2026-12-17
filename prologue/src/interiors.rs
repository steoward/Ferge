//! Enterable interiors and doors for revision-2 districts.
//!
//! A [`District`] describes the world as sectors plus doorways ([`Portal`])
//! between them. This module gives those doorways a runtime and groups sectors
//! into named, enterable *interiors* (a shop, the police station, a safehouse)
//! declared by the manifest.
//!
//! # Data model
//!
//! An [`Interior`] owns one or more district sectors and names the doors inside
//! them. The set is parsed by
//! [`crate::level_data::load_district_with_interiors_from_json`]; a [`District`]
//! alone never sees interiors, so `load_district_from_json` keeps its existing
//! contract.
//!
//! # Runtime
//!
//! [`InteriorSession`] turns the district's portals into one-shot crossings:
//!
//! * a portal triggers only when the player *enters* its radius
//!   (edge-triggered contact), so standing in a doorway does not teleport every
//!   frame;
//! * after a crossing the contact state is recomputed at the arrival point, so
//!   the portal arrived in cannot re-trigger until the player leaves it. Cyclic
//!   portal graphs (the normal two-way door) therefore cannot ping-pong;
//! * crossing into a sector an interior owns makes that interior current;
//!   crossing out clears it.
//!
//! [`InteriorSession::travel`] is the headless convenience: it moves the
//! position to the arrival point and advances a [`WorldStream`], whose sector
//! residency swaps from the sector left behind to the one arrived in (leaving
//! the streaming radius unloads the old chunk; the budget handles the rest). A
//! windowed app should instead call [`InteriorSession::poll`] and keep driving
//! its own streamer from the camera.
//!
//! Doors are ordinary `Door`/`OpenDoor` colliders. [`InteriorSession::set_door`]
//! retags one and calls [`Navigator::sync`], which applies the change to the
//! baked navigation grid incrementally.
//!
//! # Hostile input policy
//!
//! Manifest-level hostile input is rejected whole by the loader (see the
//! module docs of [`crate::level_data`]): a portal to a missing sector, an
//! interior naming a missing sector, an interior no portal leads into,
//! duplicate interior ids, a sector claimed by two interiors, and a door that
//! names a sector its interior does not own (or a collider that is missing or
//! not a door) are all `LevelDataError::Manifest`. Cyclic portals are *valid* -
//! a two-way door is a cycle - and the runtime's one-shot contact policy is
//! what keeps them safe; it is pinned by tests.
//!
//! At runtime a non-finite player position triggers nothing and changes no
//! state, an unusable portal radius never triggers, and unknown interior or
//! door names are typed [`InteriorError`]s.
//!
//! # Wiring
//!
//! The app loop owns the pieces ([`crate::app`], out of this module's scope):
//!
//! * `app.rs`: after the mission moves the player, call
//!   [`InteriorSession::poll`] with the player position and the loaded
//!   [`District`], then apply `transition.arrival` to the player; the existing
//!   stream step then streams from the new camera position. An interaction that
//!   opens a door calls [`InteriorSession::set_door`] with `&mut self.level` and
//!   `self.mission.navigator_mut()`.
//! * `mission.rs`: owns the one [`Navigator`]; a door interaction only needs to
//!   reach it through `navigator_mut()`.
//! * `world_stream.rs`, `navigator.rs`, `render.rs`: no change - interior
//!   sectors are ordinary streaming chunks and a door retag is the existing
//!   incremental navigation path.

use std::collections::BTreeSet;
use std::fmt;

use ow_math::Vec3;

use crate::level::{ColliderTag, District, Level, Portal};
use crate::navigator::{NavSync, Navigator};
use crate::world_stream::WorldStream;

// ---------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------

/// One door of an interior, resolved against the flattened level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteriorDoor {
    /// Unique within its interior; the handle a mission uses to open it.
    pub name: String,
    /// Sector that owns the collider.
    pub sector: String,
    /// Index into [`Level::colliders`].
    pub collider: usize,
}

/// One enterable interior declared by a revision-2 district manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interior {
    /// Unique id across the district, e.g. `"shop"`.
    pub id: String,
    /// Human-readable name; defaults to the id when the manifest omits it.
    pub name: String,
    /// Sectors that hold this interior's geometry, in manifest order.
    pub sectors: Vec<String>,
    /// Doors inside those sectors.
    pub doors: Vec<InteriorDoor>,
}

impl Interior {
    /// Whether `sector` is one of this interior's sectors.
    pub fn owns_sector(&self, sector: &str) -> bool {
        self.sectors.iter().any(|owned| owned == sector)
    }

    /// The door named `name`, if this interior declares it.
    pub fn door(&self, name: &str) -> Option<&InteriorDoor> {
        self.doors.iter().find(|door| door.name == name)
    }
}

/// Every enterable interior a district manifest declares.
///
/// Built by the loader; an empty set means the manifest declared none (the
/// historical case, including every revision-1 manifest).
#[derive(Clone, Debug, Default)]
pub struct InteriorSet {
    interiors: Vec<Interior>,
}

impl InteriorSet {
    /// Wraps already-validated interiors.
    ///
    /// The manifest loader is the validating constructor; this one only stores
    /// what it is given, so hostile manifests must go through
    /// [`crate::level_data::load_district_with_interiors_from_json`].
    pub(crate) fn from_interiors(interiors: Vec<Interior>) -> Self {
        Self { interiors }
    }

    pub fn len(&self) -> usize {
        self.interiors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.interiors.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Interior> {
        self.interiors.iter()
    }

    /// The interior with this id, if declared.
    pub fn get(&self, id: &str) -> Option<&Interior> {
        self.interiors.iter().find(|interior| interior.id == id)
    }

    /// The interior that owns `sector`, if any.
    pub fn owner_of_sector(&self, sector: &str) -> Option<&Interior> {
        self.interiors
            .iter()
            .find(|interior| interior.owns_sector(sector))
    }

    /// The interior whose sector contains `position`, if any.
    ///
    /// Uses [`District::sector_at`], so stacked interiors must be separated in
    /// Y as well as XZ for this to be unambiguous.
    pub fn interior_at(&self, district: &District, position: Vec3) -> Option<&Interior> {
        let sector = district.sector_at(position)?;
        self.owner_of_sector(&sector.name)
    }

    /// Every door of every interior, with its owning interior.
    pub fn doors(&self) -> impl Iterator<Item = (&Interior, &InteriorDoor)> {
        self.interiors
            .iter()
            .flat_map(|interior| interior.doors.iter().map(move |door| (interior, door)))
    }
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// What one portal crossing did.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalTransition {
    /// Name of the portal that triggered.
    pub portal: String,
    /// Arrival point on the far side (the portal's `to`).
    pub arrival: Vec3,
    /// Sector the arrival point belongs to (the portal's `target`).
    pub target_sector: String,
    /// Interior entered, if the target sector belongs to one.
    pub interior: Option<String>,
    /// Interior the player was in before the crossing.
    pub previous: Option<String>,
}

/// Result of retagging one door and re-syncing navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorUpdate {
    /// Index into [`Level::colliders`].
    pub collider: usize,
    /// Whether the tag actually changed (a no-op reports `false`).
    pub changed: bool,
    /// What [`Navigator::sync`] reported for the retag.
    pub nav: NavSync,
}

/// Why a runtime interior or door lookup failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InteriorError {
    /// No interior declares this id.
    UnknownInterior(String),
    /// The interior exists but declares no door with this name.
    UnknownDoor { interior: String, door: String },
    /// The resolved collider no longer exists in the level.
    MissingCollider {
        interior: String,
        door: String,
        collider: usize,
    },
}

impl fmt::Display for InteriorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownInterior(id) => write!(f, "unknown interior '{id}'"),
            Self::UnknownDoor { interior, door } => {
                write!(f, "interior '{interior}' has no door '{door}'")
            }
            Self::MissingCollider {
                interior,
                door,
                collider,
            } => write!(
                f,
                "door '{door}' of interior '{interior}' points at missing collider {collider}"
            ),
        }
    }
}

impl std::error::Error for InteriorError {}

/// Per-player state of the interior system: which interior is current and
/// which portals are in contact.
///
/// The session never moves the player by itself and owns no streamer or
/// navigator; it reports a [`PortalTransition`] the caller applies, and
/// [`Self::travel`] is the headless convenience that does the move and the
/// stream update for a caller without a camera.
#[derive(Clone, Debug)]
pub struct InteriorSession {
    set: InteriorSet,
    current: Option<String>,
    /// Portals in contact at the last poll, by name. A portal triggers only
    /// when it appears here for the first time.
    inside: BTreeSet<String>,
    crossings: u64,
}

impl InteriorSession {
    pub fn new(set: InteriorSet) -> Self {
        Self {
            set,
            current: None,
            inside: BTreeSet::new(),
            crossings: 0,
        }
    }

    /// The interior definitions this session runs.
    pub fn set(&self) -> &InteriorSet {
        &self.set
    }

    /// The interior the last crossing entered, or `None` outside one.
    pub fn current(&self) -> Option<&Interior> {
        self.current.as_deref().and_then(|id| self.set.get(id))
    }

    /// Id of [`Self::current`].
    pub fn current_id(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// Number of portal crossings performed.
    pub fn crossings(&self) -> u64 {
        self.crossings
    }

    /// Checks `position` against every portal and reports a crossing.
    ///
    /// A portal triggers only on the transition from outside to inside its
    /// radius. The nearest newly contacted portal wins (ties by name), the
    /// arrival point is not moved anywhere, and the contact state is refreshed
    /// at the arrival point so a cyclic pair of portals cannot bounce the
    /// player back on the next poll.
    ///
    /// A non-finite position returns `None` and changes nothing.
    pub fn poll(&mut self, position: Vec3, district: &District) -> Option<PortalTransition> {
        if !position_is_finite(position) {
            return None;
        }
        let mut contacts: Vec<(f32, &Portal)> = district
            .portals()
            .map(|(_, portal)| portal)
            .filter(|portal| portal_contains(portal, position))
            .map(|portal| (portal_distance(portal, position), portal))
            .collect();
        contacts.sort_by(|(da, a), (db, b)| da.total_cmp(db).then_with(|| a.name.cmp(&b.name)));

        let trigger = contacts
            .iter()
            .map(|(_, portal)| *portal)
            .find(|portal| !self.inside.contains(&portal.name));
        let Some(trigger) = trigger else {
            self.inside = contacts
                .iter()
                .map(|(_, portal)| portal.name.clone())
                .collect();
            return None;
        };

        let previous = self.current.clone();
        let interior = self
            .set
            .owner_of_sector(&trigger.target)
            .map(|owned| owned.id.clone());
        self.current = interior.clone();
        self.crossings = self.crossings.saturating_add(1);
        let transition = PortalTransition {
            portal: trigger.name.clone(),
            arrival: trigger.to,
            target_sector: trigger.target.clone(),
            interior,
            previous,
        };
        self.refresh_contacts(trigger.to, district);
        Some(transition)
    }

    /// [`Self::poll`], then moves `position` to the arrival point and advances
    /// `stream` from it with zero velocity and `frame`.
    ///
    /// The caller still drains the stream's requests: the app's queue is the
    /// consumer, so swallowing them here would hide load/unload work. A
    /// windowed caller with a real camera should call [`Self::poll`] and drive
    /// its own streamer instead of using this.
    pub fn travel(
        &mut self,
        position: &mut Vec3,
        district: &District,
        stream: &mut WorldStream,
        frame: u64,
    ) -> Option<PortalTransition> {
        let transition = self.poll(*position, district)?;
        *position = transition.arrival;
        stream.update(transition.arrival, Vec3::ZERO, frame);
        Some(transition)
    }

    /// Opens or closes one door, retags its collider and re-syncs navigation.
    ///
    /// Opening sets [`ColliderTag::OpenDoor`], closing sets
    /// [`ColliderTag::Door`]; both are incremental for [`Navigator::sync`]
    /// because the collider keeps its geometry. A door already in the requested
    /// state reports `changed: false` and leaves the navigator untouched
    /// ([`NavSync::Unchanged`]).
    pub fn set_door(
        &mut self,
        interior: &str,
        door: &str,
        open: bool,
        level: &mut Level,
        nav: &mut Navigator,
    ) -> Result<DoorUpdate, InteriorError> {
        let door = self.resolve_door(interior, door)?;
        let wanted = if open {
            ColliderTag::OpenDoor
        } else {
            ColliderTag::Door
        };
        let Some(collider) = level.colliders.get_mut(door.collider) else {
            return Err(InteriorError::MissingCollider {
                interior: interior.to_string(),
                door: door.name.clone(),
                collider: door.collider,
            });
        };
        if collider.tag == wanted {
            return Ok(DoorUpdate {
                collider: door.collider,
                changed: false,
                nav: NavSync::Unchanged,
            });
        }
        collider.tag = wanted;
        let nav = nav.sync(level);
        Ok(DoorUpdate {
            collider: door.collider,
            changed: true,
            nav,
        })
    }

    /// Whether a door is currently open (`OpenDoor`), closed (`Door`) or no
    /// longer a door (`None`, or a missing interior/door/collider).
    pub fn door_is_open(&self, interior: &str, door: &str, level: &Level) -> Option<bool> {
        let door = self.set.get(interior)?.door(door)?;
        match level.colliders.get(door.collider)?.tag {
            ColliderTag::Door => Some(false),
            ColliderTag::OpenDoor => Some(true),
            _ => None,
        }
    }

    fn resolve_door(&self, interior: &str, door: &str) -> Result<&InteriorDoor, InteriorError> {
        let interior = self
            .set
            .get(interior)
            .ok_or_else(|| InteriorError::UnknownInterior(interior.to_string()))?;
        interior
            .door(door)
            .ok_or_else(|| InteriorError::UnknownDoor {
                interior: interior.id.clone(),
                door: door.to_string(),
            })
    }

    /// Recomputes portal contact at `position`, without triggering.
    fn refresh_contacts(&mut self, position: Vec3, district: &District) {
        self.inside = if position_is_finite(position) {
            district
                .portals()
                .map(|(_, portal)| portal)
                .filter(|portal| portal_contains(portal, position))
                .map(|portal| portal.name.clone())
                .collect()
        } else {
            BTreeSet::new()
        };
    }
}

fn portal_contains(portal: &Portal, position: Vec3) -> bool {
    portal.radius.is_finite()
        && portal.radius > 0.0
        && portal_distance(portal, position) <= portal.radius
}

fn portal_distance(portal: &Portal, position: Vec3) -> f32 {
    (portal.from - position).length()
}

fn position_is_finite(position: Vec3) -> bool {
    position.x.is_finite() && position.y.is_finite() && position.z.is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_data::load_district_with_interiors_from_json;
    use crate::navigator::{FollowStatus, NavAgent, PathCursor};
    use ow_world::navigation::NavBakeConfig;
    use ow_world::streaming::{
        ChunkLod, SectorId, StreamRequest, StreamingBudget, StreamingConfig,
    };
    use std::path::{Path, PathBuf};

    /// Unique scratch directory removed on drop.
    ///
    /// Creation failure is fatal on purpose: a test that returned early when
    /// the temp directory is unavailable would pass without exercising
    /// anything, which is worse than a red run.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ferge-interiors-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("the system clock is before the Unix epoch")
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join("generated")).unwrap_or_else(|error| {
                panic!(
                    "a temp dir is required for this test: cannot create {}: {error}",
                    path.display()
                )
            });
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn load(dir: &TempDir, manifest: &str) -> (District, InteriorSession) {
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        let (district, set) = load_district_with_interiors_from_json(dir.path())
            .unwrap()
            .expect("fixture manifest loads");
        (district, InteriorSession::new(set))
    }

    fn find_portal<'a>(district: &'a District, name: &str) -> &'a Portal {
        district
            .portals()
            .find(|(_, portal)| portal.name == name)
            .map(|(_, portal)| portal)
            .unwrap_or_else(|| panic!("fixture has no portal '{name}'"))
    }

    /// Everything within `radius` metres, no velocity anticipation.
    fn tight_config(radius: f32) -> StreamingConfig {
        StreamingConfig {
            sector_size: 100.0,
            high_lod_radius: radius,
            medium_lod_radius: radius,
            low_lod_radius: radius,
            max_streaming_radius: radius,
            velocity_anticipation_seconds: 0.0,
        }
    }

    /// Three interiors strung far apart along +X so each lives in its own
    /// 100 m streaming sector: entering one must unload the street sector.
    const STREAMING_MANIFEST: &str = r#"{
      "version": 2,
      "sectors": [
        {"name": "street",
         "colliders": [{"center": [50, 0.5, 0], "half_extents": [10, 0.5, 5], "tag": "floor"}],
         "portals": [
           {"name": "to_shop", "from": [44, 0, 0], "to": [350, 0, 0], "target": "shop", "radius": 1.0},
           {"name": "to_police", "from": [50, 0, 0], "to": [650, 0, 0], "target": "police", "radius": 1.0},
           {"name": "to_safehouse", "from": [56, 0, 0], "to": [950, 0, 0], "target": "safehouse", "radius": 1.0}
         ]},
        {"name": "shop",
         "colliders": [
           {"center": [350, 0.5, 0], "half_extents": [4, 0.5, 4], "tag": "floor"},
           {"center": [350, 1, 3.5], "half_extents": [4, 1, 0.25], "tag": "door", "id": 2}
         ],
         "portals": [{"name": "shop_out", "from": [350, 0, 0], "to": [44, 0, 0], "target": "street", "radius": 1.0}]},
        {"name": "police",
         "colliders": [
           {"center": [650, 0.5, 0], "half_extents": [4, 0.5, 4], "tag": "floor"},
           {"center": [650, 1, 3.5], "half_extents": [4, 1, 0.25], "tag": "door", "id": 3}
         ],
         "portals": [{"name": "police_out", "from": [650, 0, 0], "to": [50, 0, 0], "target": "street", "radius": 1.0}]},
        {"name": "safehouse",
         "colliders": [
           {"center": [950, 0.5, 0], "half_extents": [4, 0.5, 4], "tag": "floor"},
           {"center": [950, 1, 3.5], "half_extents": [4, 1, 0.25], "tag": "door", "id": 4}
         ],
         "portals": [{"name": "safehouse_out", "from": [950, 0, 0], "to": [56, 0, 0], "target": "street", "radius": 1.0}]}
      ],
      "interiors": [
        {"id": "shop", "name": "Corner Shop", "sectors": ["shop"],
         "doors": [{"name": "front", "sector": "shop", "collider": 1}]},
        {"id": "police", "name": "Police Station", "sectors": ["police"],
         "doors": [{"name": "front", "sector": "police", "collider": 1}]},
        {"id": "safehouse", "name": "Safehouse", "sectors": ["safehouse"],
         "doors": [{"name": "front", "sector": "safehouse", "collider": 1}]}
      ]
    }"#;

    /// DoD: every interior is entered through its portal, the streamer swaps
    /// the street sector for the interior one, and the arrival portal is
    /// latched so the two-way cycle cannot bounce the player straight back.
    #[test]
    fn entering_each_interior_swaps_the_streamed_sectors() {
        let dir = TempDir::new();
        let (district, mut session) = load(&dir, STREAMING_MANIFEST);
        let mut stream = WorldStream::new(tight_config(120.0), StreamingBudget::default());
        stream.register_level(&district.level);

        let street = SectorId::new(0, 0);
        let mut position = Vec3::new(50.0, 0.0, 0.0);
        stream.update(position, Vec3::ZERO, 1);
        assert!(
            stream.is_resident(street),
            "the street sector starts resident"
        );
        stream.drain_requests();

        let mut frame = 2;
        for (entrance, interior, exit) in [
            ("to_shop", "shop", "shop_out"),
            ("to_police", "police", "police_out"),
            ("to_safehouse", "safehouse", "safehouse_out"),
        ] {
            let entrance = find_portal(&district, entrance);
            let exit = find_portal(&district, exit);

            position = entrance.from;
            let transition = session
                .travel(&mut position, &district, &mut stream, frame)
                .unwrap_or_else(|| panic!("{interior}: the entrance portal must trigger"));
            frame += 1;
            assert_eq!(transition.interior.as_deref(), Some(interior));
            assert_eq!(transition.previous, None);
            assert_eq!(position, entrance.to);

            let interior_chunk = stream.sector_of(entrance.to);
            assert_ne!(interior_chunk, street, "the fixture must span sectors");
            assert!(
                stream.is_resident(interior_chunk),
                "{interior}: the arrived sector is resident"
            );
            assert!(
                !stream.is_resident(street),
                "{interior}: the street sector must unload"
            );
            let requests = stream.drain_requests();
            assert!(
                requests.contains(&StreamRequest::Load {
                    id: interior_chunk,
                    lod: ChunkLod::High,
                }),
                "{interior}: expected a load of {interior_chunk:?}, got {requests:?}"
            );
            assert!(
                requests.contains(&StreamRequest::Unload { id: street }),
                "{interior}: expected an unload of {street:?}, got {requests:?}"
            );

            // The two-way door is a cycle: the arrival sits on the other
            // portal, which must stay latched until the player leaves it.
            assert_eq!(exit.from, position, "the fixture is a true two-way door");
            assert!(
                session.poll(position, &district).is_none(),
                "{interior}: the arrival portal must not re-trigger"
            );

            // Stepping away re-arms it; coming back crosses to the street.
            assert!(session
                .poll(Vec3::new(position.x, position.y, 10.0), &district)
                .is_none());
            position = exit.from;
            let back = session
                .travel(&mut position, &district, &mut stream, frame)
                .unwrap_or_else(|| panic!("{interior}: the exit portal must trigger"));
            frame += 1;
            assert_eq!(
                back.interior, None,
                "{interior}: leaving clears the interior"
            );
            assert_eq!(back.previous.as_deref(), Some(interior));
            assert_eq!(position, exit.to);
            assert!(stream.is_resident(street), "{interior}: the street reloads");
            assert!(
                !stream.is_resident(interior_chunk),
                "{interior}: the interior sector unloads"
            );
            // And the street-side portal is latched in turn.
            assert!(
                session.poll(position, &district).is_none(),
                "{interior}: the street arrival must not re-trigger"
            );
        }
    }

    /// A compact district for navigation: a shop front room and a back room
    /// split by a wall whose only gap is a `door` collider.
    const NAV_MANIFEST: &str = r#"{
      "version": 2,
      "sectors": [
        {"name": "street",
         "colliders": [{"center": [0, 0.5, 0], "half_extents": [5, 0.5, 5], "tag": "floor"}],
         "portals": [{"name": "street_to_shop", "from": [0, 0, -3], "to": [12, 0, -2], "target": "shop", "radius": 1.0}]},
        {"name": "shop",
         "colliders": [
           {"center": [15, 0.5, 0], "half_extents": [5, 0.5, 5], "tag": "floor"},
           {"center": [11.5, 1, 0], "half_extents": [1.5, 1, 0.5], "tag": "solid"},
           {"center": [17.5, 1, 0], "half_extents": [2.5, 1, 0.5], "tag": "solid"},
           {"center": [14, 1, 0], "half_extents": [1, 1, 0.5], "tag": "door", "id": 1}
         ],
         "portals": [{"name": "shop_to_street", "from": [18, 0, -2], "to": [0, 0, 2], "target": "street", "radius": 1.0}]}
      ],
      "interiors": [
        {"id": "shop", "name": "Shop", "sectors": ["shop"],
         "doors": [{"name": "back", "sector": "shop", "collider": 3}]}
      ]
    }"#;

    fn nav_config() -> NavBakeConfig {
        NavBakeConfig {
            cell_size: 1.0,
            agent_radius: 0.35,
            ..NavBakeConfig::default()
        }
    }

    /// Walks a ped to `goal` with the navigator and returns where it stopped.
    fn walk(nav: &mut Navigator, from: Vec3, goal: Vec3) -> Vec3 {
        let path = nav
            .find_path(from, goal)
            .unwrap_or_else(|| panic!("no path {from:?} -> {goal:?}"));
        let mut cursor = PathCursor::new();
        let mut agent = NavAgent::ped(from, 0.0);
        for _ in 0..600 {
            match nav.follow(&path, &mut cursor, &mut agent, crate::FIXED_DT) {
                FollowStatus::Arrived => return agent.position,
                FollowStatus::Moving => {}
                other => panic!("unexpected follow status {other:?}"),
            }
        }
        panic!("ped did not reach {goal:?} (stuck at {:?})", agent.position);
    }

    /// DoD: a door opening updates the navigation grid incrementally, and the
    /// back room it seals becomes reachable - and sealed again when it closes.
    #[test]
    fn a_door_opening_updates_the_nav_grid() {
        let dir = TempDir::new();
        let (mut district, mut session) = load(&dir, NAV_MANIFEST);
        let mut nav = Navigator::new(&district.level, nav_config());
        let front = Vec3::new(12.0, 0.0, -2.0);
        let back = Vec3::new(16.0, 0.0, 3.0);

        assert!(
            nav.find_path(front, back).is_none(),
            "the closed door seals the back room"
        );

        let update = session
            .set_door("shop", "back", true, &mut district.level, &mut nav)
            .expect("the declared door resolves");
        assert!(update.changed);
        assert!(
            matches!(update.nav, NavSync::Incremental { updated_cells } if updated_cells > 0),
            "expected an incremental update, got {:?}",
            update.nav
        );
        assert_eq!(
            session.door_is_open("shop", "back", &district.level),
            Some(true)
        );
        assert!(
            nav.find_path(front, back).is_some(),
            "the opened door connects the rooms"
        );

        // A second open request is a no-op that does not touch the bake.
        let generation = nav.generation();
        let again = session
            .set_door("shop", "back", true, &mut district.level, &mut nav)
            .expect("the declared door resolves");
        assert!(!again.changed);
        assert_eq!(again.nav, NavSync::Unchanged);
        assert_eq!(nav.generation(), generation);

        let closed = session
            .set_door("shop", "back", false, &mut district.level, &mut nav)
            .expect("the declared door resolves");
        assert!(closed.changed);
        assert!(matches!(closed.nav, NavSync::Incremental { .. }));
        assert!(
            nav.find_path(front, back).is_none(),
            "closing the door seals the back room again"
        );
    }

    /// DoD: a smoke run walks the ped from the street through the shop's
    /// entrance portal and back out through the exit.
    #[test]
    fn a_smoke_run_walks_into_the_shop_and_back_out() {
        let dir = TempDir::new();
        let (district, mut session) = load(&dir, NAV_MANIFEST);
        let mut nav = Navigator::new(&district.level, nav_config());

        let entrance = find_portal(&district, "street_to_shop");
        let mut position = walk(&mut nav, Vec3::new(3.0, 0.0, -3.0), entrance.from);
        let entered = session
            .poll(position, &district)
            .expect("standing in the entrance doorway crosses it");
        assert_eq!(entered.interior.as_deref(), Some("shop"));
        assert_eq!(session.current_id(), Some("shop"));

        let exit = find_portal(&district, "shop_to_street");
        position = walk(&mut nav, entered.arrival, exit.from);
        let left = session
            .poll(position, &district)
            .expect("standing in the exit doorway crosses it");
        assert_eq!(left.interior, None);
        assert_eq!(left.previous.as_deref(), Some("shop"));
        assert_eq!(session.current(), None);
        assert_eq!(session.crossings(), 2);
    }

    /// Hostile runtime input: a non-finite position triggers nothing and
    /// leaves the current interior untouched.
    #[test]
    fn a_non_finite_position_never_crosses_or_changes_state() {
        let dir = TempDir::new();
        let (district, mut session) = load(&dir, NAV_MANIFEST);
        for position in [
            Vec3::new(f32::NAN, 0.0, 0.0),
            Vec3::new(0.0, f32::INFINITY, 0.0),
            Vec3::new(0.0, 0.0, f32::NEG_INFINITY),
        ] {
            assert!(session.poll(position, &district).is_none());
        }
        assert_eq!(session.current(), None);
        assert_eq!(session.crossings(), 0);

        // Unknown names are typed errors, never a silent no-op.
        let mut level = district.level.clone();
        let mut nav = Navigator::new(&level, nav_config());
        assert_eq!(
            session.set_door("nowhere", "back", true, &mut level, &mut nav),
            Err(InteriorError::UnknownInterior("nowhere".into()))
        );
        assert_eq!(
            session.set_door("shop", "nowhere", true, &mut level, &mut nav),
            Err(InteriorError::UnknownDoor {
                interior: "shop".into(),
                door: "nowhere".into(),
            })
        );
    }
}
