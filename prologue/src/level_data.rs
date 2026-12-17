//! Blender-authored level loading (`assets/generated/level.json`).
//!
//! The manifest is optional. When it is missing the caller falls back to
//! [`crate::level::Level::procedural`], so the mission script never branches on
//! which source produced the geometry.
//!
//! Two manifest revisions are read:
//!   * revision 1 (or no `version` field) - one street, the historical format;
//!   * revision 2 - a multi-sector district: per-sector static objects,
//!     colliders and markers, spawn points, interior portals and road/sidewalk
//!     graphs. [`load_from_json`] flattens it into a [`Level`];
//!     [`load_district_from_json`] keeps the sector metadata as a
//!     [`District`].
//!
//! Both revisions also read the top-level `camera_paths` and `vehicle_paths`
//! mission content (camera rails, getaway/enemy/companion routes) through the
//! same helpers: a revision-2 manifest has no sector-scoped equivalent for
//! them, so omitting them keeps the empty defaults while providing them loads
//! exactly as revision 1 does.
//!
//! A revision-2 manifest may additionally declare `interiors`: named,
//! enterable spaces that group sectors and name the doors inside them. They are
//! not part of the flattened [`Level`] or [`District`];
//! [`load_district_with_interiors_from_json`] returns them alongside the
//! district while [`load_from_json`] and [`load_district_from_json`] keep their
//! existing contracts. Revision 1 ignores the field like every other unknown
//! field.
//!
//! Hostile manifests are rejected whole, never partially loaded: an
//! unsupported `version`, overlapping sectors, duplicate sector/marker/spawn/
//! portal/graph-node names, a portal or graph edge that references something
//! absent, and a non-finite (or non-positive) static-object transform are all
//! [`LevelDataError::Manifest`]; an unusable `bounds` envelope is
//! [`LevelDataError::Bounds`]; a static-object `glb` path that is absolute,
//! escapes the assets directory with `..`, or aliases a Windows device/stream
//! is [`LevelDataError::Path`]. Interior declarations add their own whole-
//! manifest rejections (duplicate interior ids, a sector claimed twice, an
//! unknown sector, an interior no portal leads into, and a door that does not
//! resolve to a door collider of its own interior). Revision 1 keeps its
//! historical leniency (unknown fields are ignored, duplicate marker names are
//! kept) because v1 manifests must keep loading exactly as before.

use std::path::{Path, PathBuf};

use ow_asset::json::{parse_json, JsonValue};
use ow_math::{Vec3, Vec4};
use ow_physics::Aabb;

use crate::geom::{self, MeshBuf};
use crate::interiors::{Interior, InteriorDoor, InteriorSet};
use crate::level::{
    geometry_bounds, BoxCollider, CameraKey, CameraPath, ColliderTag, District, Level, LevelSource,
    Marker, MarkerKind, NavEdge, NavGraph, NavNode, Portal, Sector, SpawnKind, SpawnPoint,
    StaticBatch, TextureSlot,
};

/// Why a level manifest could not be loaded.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelDataError {
    /// The manifest declared a `bounds` envelope that cannot be used.
    Bounds(BoundsError),
    /// A manifest-supplied asset path would leave (or alias) the assets root.
    Path(ManifestPathError),
    /// Any other malformed manifest content, with the loader's message.
    Manifest(String),
}

impl From<String> for LevelDataError {
    fn from(message: String) -> Self {
        Self::Manifest(message)
    }
}

impl std::fmt::Display for LevelDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bounds(error) => error.fmt(f),
            Self::Path(error) => error.fmt(f),
            Self::Manifest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LevelDataError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bounds(error) => Some(error),
            Self::Path(error) => Some(error),
            Self::Manifest(_) => None,
        }
    }
}

/// A manifest `bounds` declaration that cannot be used as the level envelope.
///
/// Kept typed rather than folded into an error string so a caller can tell a
/// bad envelope apart from the other manifest errors and inspect both boxes:
/// the one the author declared and the geometry it had to contain.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundsError {
    /// The declared envelope, `(min, max)`.
    pub declared: (Vec3, Vec3),
    /// `(min, max)` union of the level's colliders and static vertices, or
    /// `None` when the manifest carries no finite geometry.
    pub geometry: Option<(Vec3, Vec3)>,
    /// Which rule the declaration broke.
    pub reason: BoundsErrorReason,
}

/// Why a declared manifest envelope was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundsErrorReason {
    /// A component of `min` or `max` is NaN or infinite.
    NonFinite,
    /// `min` is above `max` on at least one axis.
    Inverted,
    /// The envelope does not contain the level geometry.
    TooSmall,
}

impl std::fmt::Display for BoundsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (min, max) = self.declared;
        write!(f, "bounds: declared envelope min {min:?} max {max:?} ")?;
        match self.reason {
            BoundsErrorReason::NonFinite => write!(f, "has a non-finite component"),
            BoundsErrorReason::Inverted => write!(f, "is inverted (min > max on an axis)"),
            BoundsErrorReason::TooSmall => match self.geometry {
                Some((gmin, gmax)) => write!(
                    f,
                    "does not contain the level geometry min {gmin:?} max {gmax:?}"
                ),
                None => write!(f, "does not contain the level geometry"),
            },
        }
    }
}

impl std::error::Error for BoundsError {}

/// A manifest-supplied asset path that cannot be opened safely.
///
/// Kept typed (rather than folded into a message) so a caller can tell a
/// hostile path apart from other manifest errors and inspect the field and the
/// exact value that was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestPathError {
    /// The manifest field that carried the path, e.g. `static_objects[0].glb`.
    pub field: String,
    /// The offending value exactly as the manifest wrote it.
    pub value: String,
    /// Which rule the value broke.
    pub reason: PathErrorReason,
}

/// Why a manifest-supplied asset path was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathErrorReason {
    /// The value names no file (empty, or only `.` components).
    Empty,
    /// Rooted (`/x`, `\x`), drive-qualified (`C:x`) or a UNC/device prefix.
    Absolute,
    /// A `..` component would leave the assets directory.
    ParentTraversal,
    /// A component Windows would reinterpret: an alternate data stream
    /// (`file.glb:stream`), a reserved device name (`NUL`, `COM1`) or a
    /// trailing dot/space that Win32 strips.
    WindowsAlias,
}

impl std::fmt::Display for PathErrorReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "names no file",
            Self::Absolute => "is absolute (rooted, drive-qualified or UNC)",
            Self::ParentTraversal => "contains a '..' parent component",
            Self::WindowsAlias => {
                "has a component Windows would alias (stream, device or trailing dot/space)"
            }
        })
    }
}

impl std::fmt::Display for ManifestPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: '{}' {}", self.field, self.value, self.reason)
    }
}

impl std::error::Error for ManifestPathError {}

impl From<ManifestPathError> for LevelDataError {
    fn from(error: ManifestPathError) -> Self {
        Self::Path(error)
    }
}

/// Loads the Blender-authored manifest at `<assets_root>/generated/level.json`.
///
/// Both manifest revisions are read; a revision-2 district is flattened into
/// one [`Level`] (see [`load_district_from_json`] for the sector metadata).
///
/// Returns `Ok(None)` when no manifest exists. The level's envelope is the
/// exact union of the manifest's colliders and static vertices unless the
/// manifest declares an explicit `bounds` box, which must be finite, ordered
/// and contain that union (see [`LevelDataError::Bounds`]).
pub fn load_from_json(assets_root: &Path) -> Result<Option<Level>, LevelDataError> {
    let Some(root) = read_manifest(assets_root)? else {
        return Ok(None);
    };
    match manifest_version(&root)? {
        2 => Ok(Some(load_v2(&root, assets_root)?.level)),
        _ => Ok(Some(load_v1(&root, assets_root)?)),
    }
}

/// Loads the manifest as a [`District`]: the flattened [`Level`] plus its
/// sectors, spawn points, portals and road/sidewalk graphs.
///
/// A revision-1 manifest is wrapped as one sector named `"street"`, since it
/// predates sectors; its graphs and portal list are empty. A revision-2
/// manifest keeps every sector it declares. Returns `Ok(None)` when no
/// manifest exists.
pub fn load_district_from_json(assets_root: &Path) -> Result<Option<District>, LevelDataError> {
    let Some(root) = read_manifest(assets_root)? else {
        return Ok(None);
    };
    match manifest_version(&root)? {
        2 => Ok(Some(load_v2(&root, assets_root)?)),
        _ => Ok(Some(District::single_sector(
            load_v1(&root, assets_root)?,
            "street",
        ))),
    }
}

/// Loads a district together with its enterable interiors.
///
/// Same manifest and same [`District`] as [`load_district_from_json`], plus
/// the `interiors` declarations of a revision-2 manifest (see
/// [`crate::interiors`]). A revision-1 manifest - or a revision-2 one without
/// `interiors` - yields an empty [`InteriorSet`]; revision 1 keeps ignoring the
/// field exactly as it ignores every unknown field.
///
/// Each declared interior must own at least one existing sector, no sector may
/// belong to two interiors, ids are unique, at least one portal must lead into
/// every interior, and every door must resolve to a `door`/`open_door`
/// collider inside one of that interior's sectors. Any violation rejects the
/// whole manifest, as every other district error does.
pub fn load_district_with_interiors_from_json(
    assets_root: &Path,
) -> Result<Option<(District, InteriorSet)>, LevelDataError> {
    let Some(root) = read_manifest(assets_root)? else {
        return Ok(None);
    };
    match manifest_version(&root)? {
        2 => {
            let district = load_v2(&root, assets_root)?;
            let interiors = parse_interiors(&root, &district)?;
            Ok(Some((district, interiors)))
        }
        _ => Ok(Some((
            District::single_sector(load_v1(&root, assets_root)?, "street"),
            InteriorSet::default(),
        ))),
    }
}

/// Reads `<assets_root>/generated/level.json`, if it exists.
fn read_manifest(assets_root: &Path) -> Result<Option<JsonValue>, LevelDataError> {
    let manifest = assets_root.join("generated").join("level.json");
    if !manifest.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
    let root = parse_json(&text).map_err(|e| format!("{} (offset {})", e.message, e.offset))?;
    Ok(Some(root))
}

/// Manifest revision: an absent `version` is the historical revision 1, and
/// anything but 1 or 2 is rejected rather than guessed.
fn manifest_version(root: &JsonValue) -> Result<u32, LevelDataError> {
    let Some(version) = root.get("version") else {
        return Ok(1);
    };
    let number = version
        .as_f64()
        .ok_or_else(|| "version: expected an integer".to_string())?;
    match number {
        1.0 => Ok(1),
        2.0 => Ok(2),
        other => Err(format!(
            "version: unsupported manifest revision {other} (expected 1 or 2)"
        )
        .into()),
    }
}

/// Validates a manifest-supplied asset path and resolves it under
/// `<assets_root>/generated`.
///
/// Every path the manifest feeds to the filesystem goes through here, in both
/// revisions, before anything is opened: [`validate_manifest_path`] rejects
/// absolute/UNC/drive paths, `..` traversal and Windows alias components, and
/// the joined result is then checked lexically against the base directory as a
/// second line of defence. The manifest is data, so this runs on every host:
/// a manifest authored on Windows (`..\..\x`) must be rejected when a Unix
/// host loads it too, and vice versa.
fn resolve_manifest_asset(
    field: &str,
    value: &str,
    assets_root: &Path,
) -> Result<PathBuf, ManifestPathError> {
    validate_manifest_path(field, value)?;
    let base = assets_root.join("generated");
    let path = base.join(value);
    if !path.starts_with(&base) {
        return Err(ManifestPathError {
            field: field.to_string(),
            value: value.to_string(),
            reason: PathErrorReason::ParentTraversal,
        });
    }
    Ok(path)
}

/// Rejects any manifest path that is not a plain relative path inside the
/// assets directory.
///
/// Both separators are treated as separators on every host, matching how the
/// value is later joined (`\` is a separator on Windows, the target platform of
/// the game). A single leading separator is rooted, two are a UNC/device
/// prefix, and a `letter:` pair is a drive prefix even without a separator
/// after it (`C:foo` is drive-relative). Each remaining component must be a
/// normal name: `..` escapes, and a colon, reserved DOS device name or trailing
/// dot/space would be reinterpreted by Win32 into a different file.
fn validate_manifest_path(field: &str, value: &str) -> Result<(), ManifestPathError> {
    let fail = |reason| ManifestPathError {
        field: field.to_string(),
        value: value.to_string(),
        reason,
    };
    if value.is_empty() {
        return Err(fail(PathErrorReason::Empty));
    }
    if value.starts_with('/') || value.starts_with('\\') {
        return Err(fail(PathErrorReason::Absolute));
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(fail(PathErrorReason::Absolute));
    }
    let mut saw_name = false;
    for component in value.split(['/', '\\']) {
        match component {
            // Redundant separators and current-directory components are
            // harmless once the value is joined.
            "" | "." => continue,
            ".." => return Err(fail(PathErrorReason::ParentTraversal)),
            _ => {}
        }
        // Win32 strips trailing dots and spaces, so `foo.` aliases `foo` and
        // `.. ` aliases `..`; reject the written form rather than resolve a
        // different name than the manifest asked for.
        if component.ends_with('.') || component.ends_with(' ') {
            return Err(fail(PathErrorReason::WindowsAlias));
        }
        // Any colon left is an NTFS alternate-data-stream separator
        // (`file.glb:stream`), which addresses data attached to a file.
        if component.contains(':') {
            return Err(fail(PathErrorReason::WindowsAlias));
        }
        if is_windows_device_name(component) {
            return Err(fail(PathErrorReason::WindowsAlias));
        }
        saw_name = true;
    }
    if !saw_name {
        return Err(fail(PathErrorReason::Empty));
    }
    Ok(())
}

/// `true` for names Windows maps to a DOS device no matter which directory
/// prefixes them (`C:\any\nul` is the null device). The stem before the first
/// dot decides, so `CON.txt` is still `CON`.
fn is_windows_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(bytes[3], b'1'..=b'9')
}

/// Loads a revision-1 manifest: one street.
///
/// Historically the loader starts from [`Level::procedural`] and lets the
/// manifest replace only the parts it authors (colliders and markers replace
/// when non-empty, batches fall back to the procedural build when nothing
/// loaded). That behaviour is pinned by tests and deliberately unchanged.
fn load_v1(root: &JsonValue, assets_root: &Path) -> Result<Level, LevelDataError> {
    let mut level = Level::procedural();
    level.source = LevelSource::Blender;
    level.batches.clear();

    // ---- static objects -> one batch per (mesh, texture slot) ----
    if let Some(objs) = root.get_array("static_objects") {
        for (i, obj) in objs.iter().enumerate() {
            let name = obj.get_str("name").unwrap_or("static").to_string();
            let glb = obj.get_str("glb").unwrap_or("");
            if glb.is_empty() {
                continue;
            }
            let path =
                resolve_manifest_asset(&format!("static_objects[{i}].glb"), glb, assets_root)?;
            if !path.exists() {
                eprintln!("[LEVEL] missing static mesh {}", path.display());
                continue;
            }
            let mesh = read_glb_mesh(&path)?;
            let slot = parse_texture_slot(obj.get_str("texture").unwrap_or("snow"));
            level.batches.push(StaticBatch {
                name: format!("{}_{}", name, i),
                texture: slot,
                mesh,
                metallic: obj.get("metallic").and_then(|v| v.as_f32()).unwrap_or(0.05),
                roughness: obj.get("roughness").and_then(|v| v.as_f32()).unwrap_or(0.85),
                env_mode: obj.get("env_mode").and_then(|v| v.as_i32_local()).unwrap_or(1),
            });
        }
    }

    if level.batches.is_empty() {
        // Manifest existed but had no usable geometry — keep the procedural build.
        let mut fallback = Level::procedural();
        fallback.source = LevelSource::Blender;
        level.batches = fallback.batches;
    }

    // ---- colliders ----
    if let Some(cols) = root.get_array("colliders") {
        let mut v = Vec::with_capacity(cols.len());
        for c in cols {
            v.push(parse_collider(c)?);
        }
        if !v.is_empty() {
            level.colliders = v;
        }
    }

    // ---- bounds ----
    finalize_bounds(&mut level, root)?;

    // The ground heightfield follows the final collider set (procedural or
    // Blender-authored), so collision queries see the same floor everywhere.
    level.rebuild_terrain();

    // ---- markers ----
    if let Some(ms) = root.get_array("markers") {
        let mut v = Vec::with_capacity(ms.len());
        for m in ms {
            v.push(parse_marker(m)?);
        }
        if !v.is_empty() {
            level.markers = v;
        }
    }

    // ---- mission content shared with revision 2 ----
    apply_camera_paths(&mut level, root)?;
    apply_vehicle_paths(&mut level, root)?;

    Ok(level)
}

/// Applies the top-level `camera_paths` array to `level`.
///
/// Shared by both manifest revisions so revision 2 cannot silently lose the
/// mission camera rails. The parse is exactly revision 1's: missing `t`/`fov`
/// take the documented defaults, keys are sorted by time, a path with no keys
/// is skipped, and an empty result leaves the level's existing paths alone.
fn apply_camera_paths(level: &mut Level, root: &JsonValue) -> Result<(), LevelDataError> {
    if let Some(paths) = root.get_array("camera_paths") {
        let mut v = Vec::with_capacity(paths.len());
        for p in paths {
            let name = p.get_str("name").unwrap_or("path").to_string();
            let mut keys = Vec::new();
            if let Some(ks) = p.get_array("keys") {
                for k in ks {
                    keys.push(CameraKey {
                        t: k.get("t").and_then(|x| x.as_f32()).unwrap_or(0.0),
                        pos: vec3_of(k, "pos")?,
                        look: vec3_of(k, "look")?,
                        fov: k.get("fov").and_then(|x| x.as_f32()).unwrap_or(42.0),
                    });
                }
            }
            keys.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
            if !keys.is_empty() {
                v.push(CameraPath { name, keys });
            }
        }
        if !v.is_empty() {
            level.camera_paths = v;
        }
    }
    Ok(())
}

/// Applies the top-level `vehicle_paths` array to `level`.
///
/// Shared by both manifest revisions: `getaway`, `enemy` and `companion`
/// overwrite the matching route and unknown names are ignored, exactly as
/// revision 1 always did.
fn apply_vehicle_paths(level: &mut Level, root: &JsonValue) -> Result<(), LevelDataError> {
    if let Some(vs) = root.get_array("vehicle_paths") {
        for p in vs {
            let name = p.get_str("name").unwrap_or("");
            if let Some(pts) = p.get_array("points") {
                let mut v = Vec::with_capacity(pts.len());
                for pt in pts {
                    v.push(parse_vec3(pt)?);
                }
                match name {
                    "getaway" => level.getaway_path = v,
                    "enemy" => level.enemy_path = v,
                    "companion" => level.companion_route = v,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Revision 2: multi-sector districts
// ---------------------------------------------------------------------------

/// Loads a revision-2 manifest into a [`District`].
///
/// Each sector's content is appended to one flattened [`Level`] in declaration
/// order and the sector records the ranges it owns. Hostile input is rejected
/// whole (see the module docs): duplicate names, portals to a missing sector,
/// graph edges to a missing node, overlapping sector envelopes, non-finite
/// transforms and an unusable declared envelope never load partially.
fn load_v2(root: &JsonValue, assets_root: &Path) -> Result<District, LevelDataError> {
    let mut level = Level::empty();
    level.source = LevelSource::Blender;

    let sector_items = root
        .get_array("sectors")
        .ok_or_else(|| "sectors: expected an array of sector objects".to_string())?;
    if sector_items.is_empty() {
        return Err("sectors: at least one sector is required".to_string().into());
    }

    let mut sectors: Vec<Sector> = Vec::with_capacity(sector_items.len());
    for (si, sector) in sector_items.iter().enumerate() {
        let name = sector
            .get_str("name")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("sectors[{si}]: missing 'name'"))?
            .to_string();
        if sectors.iter().any(|other| other.name == name) {
            return Err(format!("sectors[{si}]: duplicate sector '{name}'").into());
        }

        // ---- per-sector static objects ----
        let batch_start = level.batches.len();
        if let Some(objects) = sector.get_array("static_objects") {
            for (i, object) in objects.iter().enumerate() {
                append_v2_static_object(&mut level, object, assets_root, &name, i)?;
            }
        }

        // ---- per-sector colliders ----
        let collider_start = level.colliders.len();
        if let Some(colliders) = sector.get_array("colliders") {
            for collider in colliders {
                level.colliders.push(parse_collider(collider)?);
            }
        }

        // ---- per-sector markers ----
        let marker_start = level.markers.len();
        if let Some(markers) = sector.get_array("markers") {
            for marker in markers {
                let marker = parse_marker(marker)?;
                if marker.radius <= 0.0 {
                    return Err(format!(
                        "markers: '{}' has a non-positive radius {} (sector '{name}')",
                        marker.name, marker.radius
                    )
                    .into());
                }
                if level
                    .markers
                    .iter()
                    .any(|existing| existing.name == marker.name)
                {
                    return Err(format!(
                        "markers: duplicate marker '{}' (sector '{name}')",
                        marker.name
                    )
                    .into());
                }
                level.markers.push(marker);
            }
        }

        // ---- spawn points and interior portals ----
        let mut spawn_points = Vec::new();
        if let Some(spawns) = sector.get_array("spawn_points") {
            for (i, spawn) in spawns.iter().enumerate() {
                spawn_points.push(parse_spawn_point(spawn, &name, i)?);
            }
        }
        let mut portals = Vec::new();
        if let Some(doorways) = sector.get_array("portals") {
            for (i, portal) in doorways.iter().enumerate() {
                portals.push(parse_portal(portal, &name, i)?);
            }
        }

        let bounds = geometry_bounds(
            &level.colliders[collider_start..],
            &level.batches[batch_start..],
        )
        .map(|(min, max)| Aabb::new(min, max));

        sectors.push(Sector {
            name,
            bounds,
            batches: batch_start..level.batches.len(),
            colliders: collider_start..level.colliders.len(),
            markers: marker_start..level.markers.len(),
            spawn_points,
            portals,
        });
    }

    // ---- name uniqueness and referential integrity ----
    let mut spawn_names: Vec<&str> = Vec::new();
    let mut portal_names: Vec<&str> = Vec::new();
    for sector in &sectors {
        for spawn in &sector.spawn_points {
            if spawn_names.contains(&spawn.name.as_str()) {
                return Err(format!("spawn_points: duplicate spawn point '{}'", spawn.name).into());
            }
            spawn_names.push(&spawn.name);
        }
        for portal in &sector.portals {
            if portal_names.contains(&portal.name.as_str()) {
                return Err(format!("portals: duplicate portal '{}'", portal.name).into());
            }
            portal_names.push(&portal.name);
            if !sectors.iter().any(|other| other.name == portal.target) {
                return Err(format!(
                    "portals: '{}' in sector '{}' targets unknown sector '{}'",
                    portal.name, sector.name, portal.target
                )
                .into());
            }
        }
    }

    // ---- sectors are disjoint spatial partitions ----
    for i in 0..sectors.len() {
        for j in i + 1..sectors.len() {
            if let (Some(a), Some(b)) = (&sectors[i].bounds, &sectors[j].bounds) {
                if strictly_overlaps(a, b) {
                    return Err(format!(
                        "sectors: '{}' and '{}' overlap (sectors must be disjoint; \
                         touching faces are allowed)",
                        sectors[i].name, sectors[j].name
                    )
                    .into());
                }
            }
        }
    }

    // ---- road and sidewalk graphs ----
    let road_graph = parse_nav_graph(root, "road_graph")?;
    let sidewalk_graph = parse_nav_graph(root, "sidewalk_graph")?;

    // ---- mission content shared with revision 1 ----
    // A district that omits them keeps `Level::empty`'s empty defaults; one
    // that provides them parses exactly as a revision-1 manifest does.
    apply_camera_paths(&mut level, root)?;
    apply_vehicle_paths(&mut level, root)?;

    // ---- envelope: geometry-tight unless declared, same contract as v1 ----
    finalize_bounds(&mut level, root)?;
    level.rebuild_terrain();

    Ok(District {
        level,
        sectors,
        road_graph,
        sidewalk_graph,
    })
}

/// Parses the optional `interiors` array of a revision-2 manifest.
///
/// An interior groups existing sectors into one enterable space and names its
/// doors. Sectors are the manifest's own partition, so the rules here only add
/// what an interior needs:
///
/// - `id` is required and unique across the district; `name` defaults to it;
/// - `sectors` is a non-empty list of existing sector names, none repeated and
///   none claimed by another interior (one sector has one interior);
/// - at least one portal must target one of the interior's sectors, otherwise
///   the interior can never be entered;
/// - a door names a sector of its own interior and a collider index inside that
///   sector's collider range, and that collider must be tagged `door` or
///   `open_door`.
///
/// Portals may form cycles (a two-way door is one); the runtime, not the
/// loader, makes each crossing one-shot. Every violation rejects the manifest.
fn parse_interiors(root: &JsonValue, district: &District) -> Result<InteriorSet, LevelDataError> {
    let Some(items) = root.get("interiors") else {
        return Ok(InteriorSet::default());
    };
    let Some(items) = items.as_array() else {
        return Err("interiors: expected an array of interior objects".to_string().into());
    };

    let mut out: Vec<Interior> = Vec::with_capacity(items.len());
    // Sector -> interior id, so one sector cannot belong to two interiors.
    let mut owners: Vec<(String, String)> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let label = format!("interiors[{i}]");
        let JsonValue::Object(pairs) = item else {
            return Err(format!("{label}: expected an object").into());
        };
        for (key, _) in pairs {
            if !matches!(key.as_str(), "id" | "name" | "sectors" | "doors") {
                return Err(format!("{label}: unknown field '{key}'").into());
            }
        }
        let id = item
            .get_str("id")
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("{label}: missing 'id'"))?
            .to_string();
        if out.iter().any(|other| other.id == id) {
            return Err(format!("{label}: duplicate interior id '{id}'").into());
        }
        let name = match item.get_str("name") {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => id.clone(),
        };

        let sector_items = item
            .get_array("sectors")
            .ok_or_else(|| format!("{label}: 'sectors' must be an array of sector names"))?;
        if sector_items.is_empty() {
            return Err(format!("{label}: at least one sector is required").into());
        }
        let mut sectors: Vec<String> = Vec::with_capacity(sector_items.len());
        for (si, sector) in sector_items.iter().enumerate() {
            let sector = sector
                .as_str()
                .map(str::trim)
                .filter(|sector| !sector.is_empty())
                .ok_or_else(|| format!("{label}.sectors[{si}]: expected a sector name"))?;
            if district.sector(sector).is_none() {
                return Err(format!("{label}.sectors[{si}]: unknown sector '{sector}'").into());
            }
            if sectors.iter().any(|known| known == sector) {
                return Err(format!("{label}.sectors[{si}]: duplicate sector '{sector}'").into());
            }
            if let Some((_, owner)) = owners.iter().find(|(named, _)| named == sector) {
                return Err(format!(
                    "{label}.sectors[{si}]: sector '{sector}' already belongs to interior '{owner}'"
                )
                .into());
            }
            owners.push((sector.to_string(), id.clone()));
            sectors.push(sector.to_string());
        }

        let mut doors: Vec<InteriorDoor> = Vec::new();
        if let Some(door_items) = item.get_array("doors") {
            for (di, door) in door_items.iter().enumerate() {
                let door_label = format!("{label}.doors[{di}]");
                let JsonValue::Object(pairs) = door else {
                    return Err(format!("{door_label}: expected an object").into());
                };
                for (key, _) in pairs {
                    if !matches!(key.as_str(), "name" | "sector" | "collider") {
                        return Err(format!("{door_label}: unknown field '{key}'").into());
                    }
                }
                let door_name = door
                    .get_str("name")
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| format!("{door_label}: missing 'name'"))?
                    .to_string();
                if doors.iter().any(|known| known.name == door_name) {
                    return Err(
                        format!("{door_label}: duplicate door '{door_name}' in '{id}'").into(),
                    );
                }
                let sector_name = door
                    .get_str("sector")
                    .map(str::trim)
                    .filter(|sector| !sector.is_empty())
                    .ok_or_else(|| format!("{door_label}: missing 'sector'"))?;
                if !sectors.iter().any(|owned| owned == sector_name) {
                    return Err(format!(
                        "{door_label}: sector '{sector_name}' does not belong to interior '{id}'"
                    )
                    .into());
                }
                let local = door
                    .get("collider")
                    .and_then(|value| value.as_usize())
                    .ok_or_else(|| {
                        format!("{door_label}: 'collider' must be a non-negative integer index")
                    })?;
                let sector = district
                    .sector(sector_name)
                    .expect("the sector was checked against the district above");
                let global = sector
                    .colliders
                    .start
                    .checked_add(local)
                    .filter(|global| *global < sector.colliders.end)
                    .ok_or_else(|| {
                        format!(
                            "{door_label}: collider {local} is outside sector '{sector_name}' ({} colliders)",
                            sector.colliders.len()
                        )
                    })?;
                let collider = district.level.colliders.get(global).ok_or_else(|| {
                    format!(
                        "{door_label}: collider {local} of sector '{sector_name}' is missing from the level"
                    )
                })?;
                if !matches!(collider.tag, ColliderTag::Door | ColliderTag::OpenDoor) {
                    return Err(format!(
                        "{door_label}: collider {local} of sector '{sector_name}' is tagged '{}', not a door",
                        collider.tag.schema_name()
                    )
                    .into());
                }
                doors.push(InteriorDoor {
                    name: door_name,
                    sector: sector_name.to_string(),
                    collider: global,
                });
            }
        }

        if !district
            .portals()
            .any(|(_, portal)| sectors.iter().any(|owned| owned == &portal.target))
        {
            return Err(format!(
                "{label}: no portal leads into interior '{id}' (its sectors are unreachable)"
            )
            .into());
        }

        out.push(Interior {
            id,
            name,
            sectors,
            doors,
        });
    }
    Ok(InteriorSet::from_interiors(out))
}

/// Appends one revision-2 static object, baking its optional `transform`.
///
/// Unlike revision 1, a missing mesh file or name is an error: a district must
/// not silently lose a block. Batch names are `{name}_{index}` with the index
/// inside the sector, so they are unique within a sector (see
/// [`crate::level::Sector`]).
fn append_v2_static_object(
    level: &mut Level,
    object: &JsonValue,
    assets_root: &Path,
    sector: &str,
    index: usize,
) -> Result<(), LevelDataError> {
    let label = format!("sectors[{sector}].static_objects[{index}]");
    let name = object
        .get_str("name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("{label}: missing 'name'"))?;
    let glb = object
        .get_str("glb")
        .filter(|glb| !glb.is_empty())
        .ok_or_else(|| format!("{label}: missing 'glb'"))?;
    let path = resolve_manifest_asset(&format!("{label}.glb"), glb, assets_root)?;
    if !path.exists() {
        return Err(format!("{label}: missing static mesh {}", path.display()).into());
    }
    let mesh = read_glb_mesh(&path).map_err(|e| format!("{label}: {e}"))?;
    let transform = parse_transform(object).map_err(|e| format!("{label}: {e}"))?;
    let mesh = transform.apply(&mesh);
    if let Some(vertex) = mesh
        .verts
        .iter()
        .find(|vertex| !finite_vec3(vertex.position))
    {
        return Err(format!(
            "{label}: transform produced a non-finite vertex at {:?}",
            vertex.position
        )
        .into());
    }

    level.batches.push(StaticBatch {
        name: format!("{}_{}", name, index),
        texture: parse_texture_slot(object.get_str("texture").unwrap_or("snow")),
        mesh,
        metallic: object.get("metallic").and_then(|v| v.as_f32()).unwrap_or(0.05),
        roughness: object.get("roughness").and_then(|v| v.as_f32()).unwrap_or(0.85),
        env_mode: object.get("env_mode").and_then(|v| v.as_i32_local()).unwrap_or(1),
    });
    Ok(())
}

/// Optional placement of a static object inside its sector.
///
/// Parsed from the manifest's `transform` object and baked into the mesh, so
/// the flattened level and its envelope see the placed geometry.
#[derive(Clone, Copy, Debug)]
struct MeshTransform {
    translation: Vec3,
    yaw: f32,
    scale: Vec3,
}

impl Default for MeshTransform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            yaw: 0.0,
            scale: Vec3::ONE,
        }
    }
}

impl MeshTransform {
    /// Returns `mesh` placed by this transform (a clone for the identity).
    fn apply(&self, mesh: &MeshBuf) -> MeshBuf {
        if self.translation == Vec3::ZERO && self.yaw == 0.0 && self.scale == Vec3::ONE {
            return mesh.clone();
        }
        let matrix = geom::trs(self.translation, self.yaw, self.scale);
        let mut placed = MeshBuf::with_capacity(mesh.verts.len(), mesh.indices.len());
        placed.append_transformed(mesh, &matrix, Vec4::ONE);
        placed
    }
}

/// Parses an optional `transform` object: `translation` (vec3), `rotation_y`
/// (radians) and `scale` (a positive number or vec3).
///
/// Unknown fields are rejected so a typo cannot silently leave geometry at the
/// origin; a non-finite component is rejected by [`parse_vec3`]/`as_f32`, and a
/// zero or negative scale is rejected because it collapses or mirrors the mesh.
fn parse_transform(object: &JsonValue) -> Result<MeshTransform, String> {
    let Some(value) = object.get("transform") else {
        return Ok(MeshTransform::default());
    };
    let JsonValue::Object(pairs) = value else {
        return Err("transform: expected an object".into());
    };
    for (key, _) in pairs {
        if !matches!(key.as_str(), "translation" | "rotation_y" | "scale") {
            return Err(format!("transform: unknown field '{key}'"));
        }
    }
    let translation = match value.get("translation") {
        Some(v) => parse_vec3(v).map_err(|e| format!("transform.translation: {e}"))?,
        None => Vec3::ZERO,
    };
    let yaw = match value.get("rotation_y") {
        Some(v) => v
            .as_f32()
            .ok_or("transform.rotation_y: expected a finite number")?,
        None => 0.0,
    };
    let scale = match value.get("scale") {
        Some(v) => match v.as_array() {
            Some(_) => parse_vec3(v).map_err(|e| format!("transform.scale: {e}"))?,
            None => Vec3::splat(
                v.as_f32()
                    .ok_or("transform.scale: expected a finite number")?,
            ),
        },
        None => Vec3::ONE,
    };
    if !(scale.x > 0.0 && scale.y > 0.0 && scale.z > 0.0) {
        return Err("transform.scale: components must be positive".into());
    }
    Ok(MeshTransform {
        translation,
        yaw,
        scale,
    })
}

fn parse_spawn_point(value: &JsonValue, sector: &str, index: usize) -> Result<SpawnPoint, String> {
    let label = format!("sectors[{sector}].spawn_points[{index}]");
    let name = value
        .get_str("name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("{label}: missing 'name'"))?;
    let kind_name = value.get_str("kind").unwrap_or("player");
    let kind = SpawnKind::from_schema_name(kind_name)
        .ok_or_else(|| format!("{label}: unknown spawn kind '{kind_name}'"))?;
    let pos = vec3_of(value, "pos").map_err(|e| format!("{label}: {e}"))?;
    let yaw = match value.get("yaw") {
        Some(v) => v
            .as_f32()
            .ok_or_else(|| format!("{label}: yaw is not a finite number"))?,
        None => 0.0,
    };
    Ok(SpawnPoint {
        name: name.to_string(),
        kind,
        pos,
        yaw,
    })
}

fn parse_portal(value: &JsonValue, sector: &str, index: usize) -> Result<Portal, String> {
    let label = format!("sectors[{sector}].portals[{index}]");
    let name = value
        .get_str("name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("{label}: missing 'name'"))?;
    let from = vec3_of(value, "from").map_err(|e| format!("{label}: {e}"))?;
    let to = vec3_of(value, "to").map_err(|e| format!("{label}: {e}"))?;
    let target = value
        .get_str("target")
        .filter(|target| !target.is_empty())
        .ok_or_else(|| format!("{label}: missing 'target'"))?;
    let radius = match value.get("radius") {
        Some(v) => v
            .as_f32()
            .filter(|radius| *radius > 0.0)
            .ok_or_else(|| format!("{label}: radius must be a positive number"))?,
        None => 1.5,
    };
    Ok(Portal {
        name: name.to_string(),
        from,
        to,
        target: target.to_string(),
        radius,
    })
}

/// Parses a road or sidewalk graph, resolving every edge endpoint by name.
///
/// An edge that names a node the graph does not declare is rejected: a road
/// with a dangling end is an authoring error, not a shorter road.
fn parse_nav_graph(root: &JsonValue, key: &str) -> Result<NavGraph, String> {
    let Some(graph) = root.get(key) else {
        return Ok(NavGraph::default());
    };
    let nodes = graph
        .get_array("nodes")
        .ok_or_else(|| format!("{key}.nodes: expected an array"))?;
    let mut out = NavGraph::default();
    for (i, node) in nodes.iter().enumerate() {
        let name = node
            .get_str("name")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| format!("{key}.nodes[{i}]: missing 'name'"))?;
        if out.nodes.iter().any(|existing| existing.name == name) {
            return Err(format!("{key}.nodes[{i}]: duplicate node '{name}'"));
        }
        let pos = vec3_of(node, "pos").map_err(|e| format!("{key}.nodes[{i}]: {e}"))?;
        out.nodes.push(NavNode {
            name: name.to_string(),
            pos,
        });
    }
    if let Some(edges) = graph.get_array("edges") {
        for (i, edge) in edges.iter().enumerate() {
            let endpoint = |field: &str| -> Result<usize, String> {
                let name = edge
                    .get_str(field)
                    .ok_or_else(|| format!("{key}.edges[{i}]: missing '{field}'"))?;
                out.nodes
                    .iter()
                    .position(|node| node.name == name)
                    .ok_or_else(|| format!("{key}.edges[{i}]: unknown node '{name}'"))
            };
            let from = endpoint("from")?;
            let to = endpoint("to")?;
            if from == to {
                return Err(format!(
                    "{key}.edges[{i}]: self loop on '{}'",
                    out.nodes[from].name
                ));
            }
            let width = match edge.get("width") {
                Some(value) => value
                    .as_f32()
                    .filter(|width| *width > 0.0)
                    .ok_or_else(|| format!("{key}.edges[{i}]: width must be a positive number"))?,
                None => 4.0,
            };
            out.edges.push(NavEdge { from, to, width });
        }
    }
    Ok(out)
}

/// Strict AABB overlap: boxes that only share a face are disjoint.
fn strictly_overlaps(a: &Aabb, b: &Aabb) -> bool {
    a.min.x < b.max.x
        && a.max.x > b.min.x
        && a.min.y < b.max.y
        && a.max.y > b.min.y
        && a.min.z < b.max.z
        && a.max.z > b.min.z
}

fn parse_texture_slot(name: &str) -> TextureSlot {
    match name {
        "bank" | "vault" | "interior" => TextureSlot::Bank,
        "realbank" => TextureSlot::RealBank,
        _ => TextureSlot::Snow,
    }
}

/// Parses one collider box.
///
/// A negative extent is meaningless and inverts the box (min above max), which
/// breaks every overlap and containment test; the magnitude is what the author
/// meant. Wire tag names live in one place - `ColliderTag::schema_name` - and
/// the `level_tests` schema pin holds `level.schema.json` to the same list. An
/// authored `open_door` keeps the door's walkable-but-not-cover behaviour; an
/// unknown name still falls back to `Solid`.
fn parse_collider(c: &JsonValue) -> Result<BoxCollider, String> {
    let center = vec3_of(c, "center")?;
    let half = c
        .get("half_extents")
        .or_else(|| c.get("half"))
        .map(parse_vec3)
        .transpose()?
        .unwrap_or(Vec3::new(0.5, 0.5, 0.5));
    let half = Vec3::new(half.x.abs(), half.y.abs(), half.z.abs());
    let tag = ColliderTag::from_schema_name(c.get_str("tag").unwrap_or("solid"))
        .unwrap_or(ColliderTag::Solid);
    Ok(BoxCollider {
        center,
        half,
        tag,
        // The id is a `u8`; truncating would turn 257 into the vault door's 1
        // and let the mission open the wrong collider.
        id: c
            .get("id")
            .and_then(|x| x.as_u32())
            .and_then(|id| u8::try_from(id).ok())
            .unwrap_or(0),
    })
}

fn parse_marker(m: &JsonValue) -> Result<Marker, String> {
    Ok(Marker {
        name: m.get_str("name").unwrap_or("marker").to_string(),
        kind: parse_marker_kind(m.get_str("kind").unwrap_or("interact")),
        pos: vec3_of(m, "pos")?,
        radius: m.get("radius").and_then(|x| x.as_f32()).unwrap_or(2.0),
        yaw: m.get("yaw").and_then(|x| x.as_f32()).unwrap_or(0.0),
        value: m.get("value").and_then(|x| x.as_f32()).unwrap_or(0.0),
    })
}

fn parse_marker_kind(name: &str) -> MarkerKind {
    match name {
        "pickup" => MarkerKind::Pickup,
        "vehicle" => MarkerKind::Vehicle,
        "trigger" => MarkerKind::Trigger,
        "cop_spawn" => MarkerKind::CopSpawn,
        "waypoint" => MarkerKind::Waypoint,
        _ => MarkerKind::Interact,
    }
}

/// Resolves the level envelope: the exact geometry union by default, or the
/// validated declaration when the manifest has one.
///
/// The procedural envelope describes a level that is not this one: every
/// terrain query is clamped to the bounds (`Level::terrain_height`), the
/// collision fingerprint hashes them and the renderer fits its light volume to
/// them, so keeping that rectangle while replacing the collider set would leave
/// the world inconsistently bounded. `fit_bounds_to_geometry` only ever grows,
/// so it must start from nothing. A declared `bounds` is then an explicit
/// statement about the world's extent: it is validated against the geometry and
/// *is* the envelope (not unioned with it), so an authored margin is honoured
/// as written and can never silently shrink below geometry.
fn finalize_bounds(level: &mut Level, root: &JsonValue) -> Result<(), LevelDataError> {
    level.bounds_min = Vec3::splat(f32::INFINITY);
    level.bounds_max = Vec3::splat(f32::NEG_INFINITY);
    level.fit_bounds_to_geometry();
    // The union of the authored geometry, or `None` when there is nothing
    // finite to fit. Read before a declaration may replace the envelope.
    let geometry = if bounds_are_usable(level.bounds_min, level.bounds_max) {
        Some((level.bounds_min, level.bounds_max))
    } else {
        None
    };
    if let Some((min, max)) = declared_bounds(root)? {
        // An authored `bounds` is an explicit statement about the world's
        // extent: validated against the geometry and then *is* the envelope.
        let (min, max) =
            validate_declared_bounds(min, max, geometry).map_err(LevelDataError::Bounds)?;
        level.bounds_min = min;
        level.bounds_max = max;
    } else if geometry.is_none() {
        // No declaration and no finite collider or vertex at all (nothing to
        // fit): a degenerate envelope at the origin disables terrain cleanly
        // instead of leaving the infinite sentinels above for the renderer to
        // fit a light volume to.
        level.bounds_min = Vec3::ZERO;
        level.bounds_max = Vec3::ZERO;
    }
    Ok(())
}

fn vec3_of(obj: &JsonValue, key: &str) -> Result<Vec3, String> {
    obj.get(key)
        .map(parse_vec3)
        .transpose()
        .map_err(|e| format!("{}: {}", key, e))?
        .ok_or_else(|| format!("missing '{}'", key))
}

fn parse_vec3(v: &JsonValue) -> Result<Vec3, String> {
    let a = v.as_array().ok_or("expected [x, y, z]")?;
    if a.len() < 3 {
        return Err(format!("expected 3 components, found {}", a.len()));
    }
    // A non-numeric or out-of-range component used to be silently read as
    // 0.0, fabricating a coordinate the author never wrote.
    let component = |index: usize| {
        a[index]
            .as_f32()
            .ok_or_else(|| format!("component {index} is not a finite number"))
    };
    Ok(Vec3::new(component(0)?, component(1)?, component(2)?))
}

fn finite_vec3(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn ordered_envelope(min: Vec3, max: Vec3) -> bool {
    min.x <= max.x && min.y <= max.y && min.z <= max.z
}

/// `true` when a fitted envelope is finite and ordered on every axis.
fn bounds_are_usable(min: Vec3, max: Vec3) -> bool {
    finite_vec3(min) && finite_vec3(max) && ordered_envelope(min, max)
}

/// `true` when `outer` (min, max) contains `inner` (min, max) on every axis.
fn contains_box(outer_min: Vec3, outer_max: Vec3, inner_min: Vec3, inner_max: Vec3) -> bool {
    outer_min.x <= inner_min.x
        && outer_min.y <= inner_min.y
        && outer_min.z <= inner_min.z
        && outer_max.x >= inner_max.x
        && outer_max.y >= inner_max.y
        && outer_max.z >= inner_max.z
}

/// Reads the manifest's optional `bounds` envelope.
///
/// Absent means "geometry-tight": the caller keeps the fitted union. A present
/// envelope must be exactly `{ "min": [x, y, z], "max": [x, y, z] }`; unknown
/// keys are rejected so a typo cannot silently mean "no margin".
fn declared_bounds(root: &JsonValue) -> Result<Option<(Vec3, Vec3)>, String> {
    let Some(bounds) = root.get("bounds") else {
        return Ok(None);
    };
    let JsonValue::Object(pairs) = bounds else {
        return Err("bounds: expected an object with 'min' and 'max'".into());
    };
    if let Some((key, _)) = pairs.iter().find(|(key, _)| key != "min" && key != "max") {
        return Err(format!(
            "bounds: unknown field '{key}' (expected only 'min' and 'max')"
        ));
    }
    let min = vec3_for_bounds(bounds, "min")?;
    let max = vec3_for_bounds(bounds, "max")?;
    Ok(Some((min, max)))
}

/// Reads one corner of a declared envelope.
///
/// Uses `as_f64` + a cast instead of the general [`parse_vec3`]: a number that
/// overflows `f32` becomes an infinity here so [`validate_declared_bounds`] can
/// reject it as a non-finite envelope, naming the field, rather than as a
/// generic vector parse error.
fn vec3_for_bounds(obj: &JsonValue, key: &str) -> Result<Vec3, String> {
    let value = obj
        .get(key)
        .ok_or_else(|| format!("bounds: missing '{key}'"))?;
    let a = value
        .as_array()
        .ok_or_else(|| format!("bounds.{key}: expected [x, y, z]"))?;
    if a.len() != 3 {
        return Err(format!(
            "bounds.{key}: expected 3 components, found {}",
            a.len()
        ));
    }
    let component = |index: usize| {
        a[index]
            .as_f64()
            .map(|v| v as f32)
            .ok_or_else(|| format!("bounds.{key}: component {index} is not a number"))
    };
    Ok(Vec3::new(component(0)?, component(1)?, component(2)?))
}

/// Validates a declared envelope against the geometry it must contain.
///
/// Returns the envelope unchanged when it is usable. It becomes the level's
/// bounds *exactly*: it is never unioned with the geometry, so an authored
/// margin is honoured as written. An envelope that is non-finite, inverted or
/// smaller than the geometry is rejected with a typed error carrying both
/// boxes; nothing is silently clamped.
fn validate_declared_bounds(
    declared_min: Vec3,
    declared_max: Vec3,
    geometry: Option<(Vec3, Vec3)>,
) -> Result<(Vec3, Vec3), BoundsError> {
    let declared = (declared_min, declared_max);
    let fail = |reason| BoundsError {
        declared,
        geometry,
        reason,
    };
    if !finite_vec3(declared_min) || !finite_vec3(declared_max) {
        return Err(fail(BoundsErrorReason::NonFinite));
    }
    if !ordered_envelope(declared_min, declared_max) {
        return Err(fail(BoundsErrorReason::Inverted));
    }
    if let Some((geometry_min, geometry_max)) = geometry {
        if !contains_box(declared_min, declared_max, geometry_min, geometry_max) {
            return Err(fail(BoundsErrorReason::TooSmall));
        }
    }
    Ok(declared)
}

fn read_glb_mesh(path: &Path) -> Result<MeshBuf, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    mesh_from_glb(&bytes)
}

/// Builds a draw mesh from GLB bytes.
///
/// Split from [`read_glb_mesh`] so the hostile-input behaviour is testable
/// with synthetic containers instead of files.
fn mesh_from_glb(bytes: &[u8]) -> Result<MeshBuf, String> {
    let loaded = ow_asset::load_glb(bytes).map_err(|e| format!("{:?}", e))?;
    let doc = &loaded.document;
    let mut mesh = MeshBuf::new();

    for md in &doc.meshes {
        for prim in &md.primitives {
            let pos_idx = match prim.positions() {
                Some(i) => i,
                None => continue,
            };
            let positions = match loaded.accessor_f32(pos_idx) {
                Some(v) => v,
                None => continue,
            };
            let vcount = positions.len() / 3;
            // A malformed file can give an attribute accessor a different
            // element count than POSITION; indexing it per position would
            // panic, so short attributes fall back to the defaults below.
            // Non-finite values are rejected the same way: they would poison
            // the shader.
            let all_finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
            let normals = prim
                .normals()
                .and_then(|i| loaded.accessor_f32(i))
                .filter(|normals| normals.len() >= vcount * 3 && all_finite(normals));
            let uvs = prim
                .uvs()
                .and_then(|i| loaded.accessor_f32(i))
                .filter(|uvs| uvs.len() >= vcount * 2 && all_finite(uvs));
            let colors = prim
                .attributes
                .iter()
                .find(|(k, _)| k == "COLOR_0")
                .and_then(|(_, i)| loaded.accessor_f32(*i))
                .filter(|colors| colors.len() >= vcount * 4 && all_finite(colors));

            let base = u32::try_from(mesh.verts.len())
                .map_err(|_| "GLB vertex count overflows 32-bit indices".to_string())?;
            let count = u32::try_from(vcount)
                .map_err(|_| "GLB vertex count overflows 32-bit indices".to_string())?;
            // Every index below is `< count`, so `base + count` fitting means
            // none of the emitted indices can wrap.
            let vertex_end = base
                .checked_add(count)
                .ok_or("GLB vertex count overflows 32-bit indices")?;
            for i in 0..vcount {
                let p = Vec3::new(positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]);
                // A non-finite position would poison the bounds and every
                // transform derived from them, so the file is rejected rather
                // than silently mis-placed.
                if !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite()) {
                    return Err(format!(
                        "GLB POSITION {i} is not finite ({}, {}, {})",
                        p.x, p.y, p.z
                    ));
                }
                let n = normals
                    .as_ref()
                    .map(|nf| Vec3::new(nf[i * 3], nf[i * 3 + 1], nf[i * 3 + 2]))
                    .unwrap_or(Vec3::UP);
                let uv = uvs
                    .as_ref()
                    .map(|uf| ow_math::Vec2::new(uf[i * 2], uf[i * 2 + 1]))
                    .unwrap_or(ow_math::Vec2::ZERO);
                let col = colors
                    .as_ref()
                    .map(|cf| ow_math::Vec4::new(cf[i * 4], cf[i * 4 + 1], cf[i * 4 + 2], cf[i * 4 + 3]))
                    .unwrap_or(ow_math::Vec4::ONE);
                mesh.verts
                    .push(ow_render::mesh::Vertex::new(p).with_normal(n).with_uv(uv).with_color(col));
            }
            if let Some(ii) = prim.indices {
                // A declared index accessor that cannot be decoded (wrong
                // component type, external buffer, truncated data) is a
                // malformed file, not an empty primitive: rejecting matches
                // the index bound below instead of silently drawing nothing.
                let Some(idx) = loaded.accessor_u32(ii) else {
                    return Err(format!(
                        "GLB primitive index accessor {ii} could not be decoded"
                    ));
                };
                // Indices past the primitive's vertices would make the GPU read
                // outside the vertex buffer.
                if let Some(bad) = idx.iter().find(|i| **i >= count) {
                    return Err(format!(
                        "GLB primitive index {bad} exceeds its {vcount} vertices"
                    ));
                }
                mesh.indices.extend(idx.iter().map(|i| i + base));
            } else {
                mesh.indices.extend(base..vertex_end);
            }
        }
    }

    if mesh.verts.is_empty() {
        return Err("GLB had no primitives".into());
    }
    Ok(mesh)
}

/// Small helper: `JsonValue::as_i32` does not exist, so coerce through `as_f64`.
trait AsI32Local {
    fn as_i32_local(&self) -> Option<i32>;
}

impl AsI32Local for JsonValue {
    fn as_i32_local(&self) -> Option<i32> {
        self.as_f64().map(|v| v as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::raycast_level;

    /// Minimal GLB container: a JSON chunk and a BIN chunk, both padded to a
    /// multiple of four bytes.
    fn glb(json: &str, binary: &[u8]) -> Vec<u8> {
        let mut json = json.as_bytes().to_vec();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let mut binary = binary.to_vec();
        while !binary.len().is_multiple_of(4) {
            binary.push(0);
        }
        let total = 12 + 8 + json.len() + 8 + binary.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F534Au32.to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&(binary.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E4942u32.to_le_bytes());
        out.extend_from_slice(&binary);
        out
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn short_attribute_accessors_fall_back_instead_of_panicking() {
        // Three positions but one normal: indexing the normal accessor per
        // position would panic.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":48}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":1,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1}}]}]}"#;
        let binary = floats(&[
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, // positions
            0.5, 0.5, 0.5, // one normal
        ]);

        let mesh = mesh_from_glb(&glb(json, &binary)).expect("the primitive is still usable");
        assert_eq!(mesh.verts.len(), 3);
        assert!(mesh.verts.iter().all(|vertex| vertex.normal == Vec3::UP));
    }

    #[test]
    fn non_finite_positions_are_rejected() {
        // A NaN position would poison every transform derived from the mesh.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":12}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let binary = floats(&[f32::NAN, 0.0, 0.0]);

        match mesh_from_glb(&glb(json, &binary)) {
            Ok(_) => panic!("non-finite positions must be rejected"),
            Err(error) => assert!(error.contains("POSITION"), "{error}"),
        }
    }

    #[test]
    fn out_of_range_indices_are_rejected() {
        // Three positions and the index 9, which no vertex provides: the GPU
        // would read outside the vertex buffer.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":42}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]}"#;
        let mut binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        for index in [0u16, 1, 9] {
            binary.extend_from_slice(&index.to_le_bytes());
        }

        match mesh_from_glb(&glb(json, &binary)) {
            Ok(_) => panic!("out-of-range indices must be rejected"),
            Err(error) => assert!(error.contains("exceeds"), "{error}"),
        }
    }

    #[test]
    fn undecodable_declared_indices_are_rejected() {
        // Indices declared as floats: no unsigned index list can be decoded,
        // so the primitive must be rejected rather than silently dropped.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":24}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":12},{"buffer":0,"byteOffset":12,"byteLength":12}],"accessors":[{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]}"#;
        let mut binary = floats(&[0.0, 0.0, 0.0]);
        binary.extend_from_slice(&floats(&[0.0, 0.0, 0.0]));

        match mesh_from_glb(&glb(json, &binary)) {
            Ok(_) => panic!("undecodable indices must be rejected"),
            Err(error) => assert!(error.contains("index accessor"), "{error}"),
        }
    }

    #[test]
    fn malformed_vec3_components_are_rejected_not_silently_zeroed() {
        // A non-numeric component used to become 0.0, fabricating a coordinate.
        let bad = JsonValue::Array(vec![
            JsonValue::String("x".into()),
            JsonValue::Number(1.0),
            JsonValue::Number(2.0),
        ]);
        let error = parse_vec3(&bad).unwrap_err();
        assert!(error.contains("component 0"), "{error}");

        // A number outside f32's range is not a usable coordinate either.
        let huge = JsonValue::Array(vec![
            JsonValue::Number(1e300),
            JsonValue::Number(1.0),
            JsonValue::Number(2.0),
        ]);
        assert!(parse_vec3(&huge).is_err());
    }

    #[test]
    fn a_valid_indexed_primitive_still_loads() {
        // The hostile-input checks must not reject well-formed geometry.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":42}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]}"#;
        let mut binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        for index in [0u16, 1, 2] {
            binary.extend_from_slice(&index.to_le_bytes());
        }

        let mesh = mesh_from_glb(&glb(json, &binary)).expect("valid primitive");
        assert_eq!(mesh.verts.len(), 3);
        assert_eq!(mesh.indices, vec![0, 1, 2]);
    }

    /// Unique scratch directory removed on drop. `None` when the system temp
    /// directory is unavailable so tests can skip instead of failing.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Option<Self> {
            let path = std::env::temp_dir().join(format!(
                "ferge-level-data-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos()
            ));
            std::fs::create_dir_all(path.join("generated")).ok()?;
            Some(Self(path))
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

    /// A small authored level must get a small envelope. Before the fix the
    /// loader seeded `Level::procedural()`'s already-fitted rectangle
    /// (~440 x 510 m) and `fit_bounds_to_geometry` could only grow it, so this
    /// manifest kept the procedural world while owning two metres of geometry.
    #[test]
    fn an_authored_manifest_is_bounded_by_its_own_geometry() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        // One triangle at the origin corner, inside the collider below.
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        std::fs::write(dir.path().join("generated").join("tiny.glb"), glb(json, &binary)).unwrap();
        let manifest = r#"{
            "version": 1,
            "static_objects": [{"name": "tiny", "glb": "tiny.glb", "texture": "bank"}],
            "colliders": [{"center": [0, 0.5, 0], "half_extents": [2, 0.5, 1]}],
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let level = load_from_json(dir.path()).unwrap().expect("manifest parsed");
        // The collider is the outermost authored thing: (-2, 0, -1)..(2, 1, 1).
        assert_eq!(level.bounds_min, Vec3::new(-2.0, 0.0, -1.0));
        assert_eq!(level.bounds_max, Vec3::new(2.0, 1.0, 1.0));
        assert_ne!(
            level.bounds_min,
            Level::procedural().bounds_min,
            "the authored level inherited the procedural envelope"
        );

        // A ray far outside the authored level finds no ground. The far XZ
        // point sits inside the procedural rectangle, so this is exactly the
        // query the inherited envelope used to consider.
        assert!(
            raycast_level(&level, Vec3::new(40.0, 10.0, 40.0), Vec3::DOWN, 100.0).is_none(),
            "a ray outside the authored level reported ground"
        );
        assert_eq!(level.terrain_height(40.0, 40.0), None);
        // Inside, the same ray still lands on the collider top.
        let hit = raycast_level(&level, Vec3::new(0.0, 10.0, 0.0), Vec3::DOWN, 20.0)
            .expect("the authored collider is still hittable");
        assert!((hit.point.y - 1.0).abs() < 1e-4, "hit at {:?}", hit.point);
    }

    #[test]
    fn collider_extents_and_ids_are_sanitized() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{
            "version": 1,
            "static_objects": [],
            "colliders": [
                {"center": [0, 1, 0], "half_extents": [-2, -1, -3], "tag": "door", "id": 257},
                {"center": [5, 1, 0], "half": [1, 1, 1], "id": 300}
            ],
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let level = load_from_json(dir.path()).unwrap().expect("manifest parsed");
        assert_eq!(
            level.colliders[0].half,
            Vec3::new(2.0, 1.0, 3.0),
            "negative extents must not invert the box"
        );
        assert_eq!(
            level.colliders[0].id, 0,
            "257 must not truncate to the vault door's id 1"
        );
        assert_eq!(level.colliders[0].tag, ColliderTag::Door);
        assert_eq!(level.colliders[1].id, 0);
    }

    #[test]
    fn a_malformed_manifest_is_rejected_instead_of_loading_partial_data() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{
            "version": 1,
            "static_objects": [],
            "colliders": [{"center": ["x", 1, 0], "half_extents": [1, 1, 1]}],
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let error = match load_from_json(dir.path()) {
            Ok(_) => panic!("a malformed manifest must be rejected"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(message.contains("center"), "{message}");
        assert!(message.contains("component 0"), "{message}");
    }

    /// Writes a one-triangle GLB at the origin.
    ///
    /// Tests that need a deterministic geometry union must load at least one
    /// authored mesh: with none, the loader keeps the procedural batches as a
    /// fallback and the union is the procedural world.
    fn write_tiny_mesh(dir: &TempDir) {
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        std::fs::write(
            dir.path().join("generated").join("tiny.glb"),
            glb(json, &binary),
        )
        .unwrap();
    }

    /// Declared envelopes are validated against the geometry and then *are*
    /// the envelope: a margin is honoured as written, never unioned away.
    #[test]
    fn a_declared_bounds_envelope_is_honoured_exactly() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_tiny_mesh(&dir);
        // The floor collider spans (-2, 0, -1)..(2, 1, 1).
        let manifest = r#"{
            "version": 1,
            "static_objects": [{"name": "tiny", "glb": "tiny.glb", "texture": "bank"}],
            "colliders": [{"center": [0, 0.5, 0], "half_extents": [2, 0.5, 1], "tag": "floor"}],
            "bounds": {"min": [-5, -1, -4], "max": [6, 2, 5]},
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let level = load_from_json(dir.path()).unwrap().expect("manifest parsed");
        // Exactly the declared box: not clamped back to the geometry and not
        // widened by the procedural rectangle.
        assert_eq!(level.bounds_min, Vec3::new(-5.0, -1.0, -4.0));
        assert_eq!(level.bounds_max, Vec3::new(6.0, 2.0, 5.0));

        // A box exactly equal to the geometry is valid: containment is
        // inclusive, so the boundary is not an off-by-one rejection.
        let manifest = manifest.replace(
            "\"min\": [-5, -1, -4], \"max\": [6, 2, 5]",
            "\"min\": [-2, 0, -1], \"max\": [2, 1, 1]",
        );
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        let level = load_from_json(dir.path()).unwrap().expect("exact envelope accepted");
        assert_eq!(level.bounds_min, Vec3::new(-2.0, 0.0, -1.0));
        assert_eq!(level.bounds_max, Vec3::new(2.0, 1.0, 1.0));
    }

    /// A declared envelope smaller than the geometry would clip the world: it
    /// is rejected with both boxes in the typed error, not silently grown.
    #[test]
    fn a_declared_bounds_envelope_that_misses_the_geometry_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_tiny_mesh(&dir);
        let manifest = r#"{
            "version": 1,
            "static_objects": [{"name": "tiny", "glb": "tiny.glb", "texture": "bank"}],
            "colliders": [{"center": [0, 0.5, 0], "half_extents": [2, 0.5, 1]}],
            "bounds": {"min": [-1, 0, -1], "max": [2, 1, 1]},
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let error = match load_from_json(dir.path()) {
            Ok(_) => panic!("an envelope smaller than the geometry must be rejected"),
            Err(error) => error,
        };
        let LevelDataError::Bounds(bounds) = error else {
            panic!("expected a bounds error, got {error}");
        };
        assert_eq!(bounds.reason, BoundsErrorReason::TooSmall);
        assert_eq!(
            bounds.declared,
            (Vec3::new(-1.0, 0.0, -1.0), Vec3::new(2.0, 1.0, 1.0))
        );
        assert_eq!(
            bounds.geometry,
            Some((Vec3::new(-2.0, 0.0, -1.0), Vec3::new(2.0, 1.0, 1.0)))
        );
        // The message names the declared box and the geometry, so a log alone
        // explains the rejection.
        let message = bounds.to_string();
        assert!(message.contains("declared envelope"), "{message}");
        assert!(message.contains("-1.0"), "{message}");
        assert!(message.contains("-2.0"), "{message}");
    }

    #[test]
    fn an_inverted_bounds_declaration_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{
            "version": 1,
            "static_objects": [],
            "colliders": [],
            "bounds": {"min": [1, 0, 0], "max": [0, 1, 1]},
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let error = match load_from_json(dir.path()) {
            Ok(_) => panic!("an inverted envelope must be rejected"),
            Err(error) => error,
        };
        let LevelDataError::Bounds(bounds) = error else {
            panic!("expected a bounds error, got {error}");
        };
        assert_eq!(bounds.reason, BoundsErrorReason::Inverted);
        assert!(bounds.to_string().contains("inverted"), "{bounds}");
    }

    #[test]
    fn a_non_finite_bounds_declaration_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        // 1e300 is a valid JSON number but overflows f32: the declaration is
        // rejected as non-finite instead of becoming an infinite envelope.
        let manifest = r#"{
            "version": 1,
            "static_objects": [],
            "colliders": [],
            "bounds": {"min": [1e300, 0, 0], "max": [1, 1, 1]},
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let error = match load_from_json(dir.path()) {
            Ok(_) => panic!("a non-finite envelope must be rejected"),
            Err(error) => error,
        };
        let LevelDataError::Bounds(bounds) = error else {
            panic!("expected a bounds error, got {error}");
        };
        assert_eq!(bounds.reason, BoundsErrorReason::NonFinite);
        assert!(bounds.to_string().contains("non-finite"), "{bounds}");
    }

    /// The declared envelope is the authority on where the level *ends*, not a
    /// promise of ground: a ray just outside the geometry but inside the
    /// declared box still misses, because no floor was authored there.
    #[test]
    fn a_ray_just_outside_the_geometry_respects_the_declared_envelope() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_tiny_mesh(&dir);
        // Floor top y = 1 under x, z in [-2, 2]; the declared envelope
        // reaches x = 10.
        let manifest = r#"{
            "version": 1,
            "static_objects": [{"name": "tiny", "glb": "tiny.glb", "texture": "bank"}],
            "colliders": [{"center": [0, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"}],
            "bounds": {"min": [-10, -1, -10], "max": [10, 2, 10]},
            "markers": []
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let level = load_from_json(dir.path()).unwrap().expect("manifest parsed");
        // x = 3 is inside the declared envelope but outside the floor.
        assert!(level.bounds_min.x <= 3.0 && 3.0 <= level.bounds_max.x);
        assert_eq!(level.terrain_height(3.0, 0.0), None);
        assert!(
            raycast_level(&level, Vec3::new(3.0, 5.0, 0.0), Vec3::DOWN, 20.0).is_none(),
            "the envelope must not manufacture ground outside the geometry"
        );
        // Inside the geometry the same ray lands on the floor.
        let hit = raycast_level(&level, Vec3::new(1.5, 5.0, 0.0), Vec3::DOWN, 20.0)
            .expect("the floor is hittable inside the geometry");
        assert!((hit.point.y - 1.0).abs() < 1e-4, "hit at {:?}", hit.point);
    }

    // -----------------------------------------------------------------------
    // Revision 2: districts
    // -----------------------------------------------------------------------

    /// Writes the two sector GLBs used by the district fixture.
    fn write_district_meshes(dir: &TempDir) {
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        for name in ["west.glb", "east.glb"] {
            std::fs::write(dir.path().join("generated").join(name), glb(json, &binary)).unwrap();
        }
    }

    /// A two-sector district manifest: west around x = -10, east around
    /// x = +10, with one mesh, collider, marker, spawn point and portal each.
    ///
    /// `extra` is spliced in after the sidewalk graph as additional top-level
    /// members; it is empty or starts with a comma.
    fn two_sector_manifest(extra: &str) -> String {
        let base = r#"{
  "version": 2,
  "generator": "test",
  "units": "metres",
  "sectors": [
    {
      "name": "west",
      "static_objects": [
        {"name": "west_mesh", "glb": "west.glb", "texture": "bank", "transform": {"translation": [-20, 0, 0]}}
      ],
      "colliders": [{"center": [-10, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"}],
      "markers": [{"name": "west_marker", "kind": "interact", "pos": [-10, 0, 0]}],
      "spawn_points": [{"name": "player_spawn", "kind": "player", "pos": [-10, 0, 0], "yaw": 1.5}],
      "portals": [{"name": "west_door", "from": [-8, 0, 0], "to": [8, 0, 0], "target": "east", "radius": 1.5}]
    },
    {
      "name": "east",
      "static_objects": [
        {"name": "east_mesh", "glb": "east.glb", "texture": "snow", "transform": {"translation": [20, 0, 0]}}
      ],
      "colliders": [{"center": [10, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"}],
      "markers": [{"name": "east_marker", "kind": "pickup", "pos": [10, 0, 0], "value": 100}],
      "spawn_points": [{"name": "cop_spawn", "kind": "police", "pos": [10, 0, 0]}],
      "portals": [{"name": "east_door", "from": [8, 0, 0], "to": [-8, 0, 0], "target": "west"}]
    }
  ],
  "road_graph": {
    "nodes": [{"name": "jct_w", "pos": [-6, 0, 0]}, {"name": "jct_e", "pos": [6, 0, 0]}],
    "edges": [{"from": "jct_w", "to": "jct_e", "width": 8}]
  },
  "sidewalk_graph": {
    "nodes": [{"name": "walk_w", "pos": [-4, 0, 4]}, {"name": "walk_e", "pos": [4, 0, 4]}],
    "edges": [{"from": "walk_w", "to": "walk_e"}]
  }__EXTRA__
}"#;
        base.replace("__EXTRA__", extra)
    }

    fn load_district_manifest(
        dir: &TempDir,
        manifest: &str,
    ) -> Result<Option<District>, LevelDataError> {
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        load_district_from_json(dir.path())
    }

    /// DoD: a two-sector fixture loads, the bounds fit the geometry, and
    /// per-sector batch lookup works.
    #[test]
    fn a_two_sector_district_fixture_loads() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let district = load_district_manifest(&dir, &two_sector_manifest(""))
            .unwrap()
            .expect("district parsed");

        assert_eq!(district.sectors.len(), 2);
        assert_eq!(district.sectors[0].name, "west");
        assert_eq!(district.sectors[1].name, "east");

        // Per-sector batch lookup: one batch each, named by the sector-local
        // object name and index, and findable through the district.
        let west = district.sector("west").expect("west sector");
        let west_batches = west.batches(&district.level);
        assert_eq!(west_batches.len(), 1);
        assert_eq!(west_batches[0].name, "west_mesh_0");
        assert_eq!(west_batches[0].texture, TextureSlot::Bank);
        assert_eq!(
            district.batch("west", "west_mesh_0").map(|b| b.texture),
            Some(TextureSlot::Bank)
        );
        assert_eq!(
            district.batch("east", "east_mesh_0").map(|b| b.texture),
            Some(TextureSlot::Snow)
        );
        // A batch is not visible through the other sector.
        assert!(district.batch("east", "west_mesh_0").is_none());
        assert_eq!(district.level.batches.len(), 2);

        // The transform is baked: west geometry sits at x = -20, not at 0.
        let west_min = west_batches[0]
            .mesh
            .verts
            .iter()
            .map(|v| v.position.x)
            .fold(f32::INFINITY, f32::min);
        assert!((west_min + 20.0).abs() < 1e-5, "west mesh at x = {west_min}");

        // Bounds fit the geometry: west reaches x = -20..-8, east 8..21, so
        // the district is exactly [-20, 21] x [0, 1] x [-2, 2].
        assert_eq!(district.level.bounds_min, Vec3::new(-20.0, 0.0, -2.0));
        assert_eq!(district.level.bounds_max, Vec3::new(21.0, 1.0, 2.0));
        let west_bounds = west.bounds.expect("west has geometry");
        assert_eq!(west_bounds.min, Vec3::new(-20.0, 0.0, -2.0));
        assert_eq!(west_bounds.max, Vec3::new(-8.0, 1.0, 2.0));

        // Sector queries resolve by geometry envelope; the gap between the
        // sectors belongs to neither.
        assert_eq!(
            district
                .sector_at(Vec3::new(-10.0, 0.0, 0.0))
                .map(|s| s.name.as_str()),
            Some("west")
        );
        assert_eq!(
            district
                .sector_at(Vec3::new(10.0, 0.0, 0.0))
                .map(|s| s.name.as_str()),
            Some("east")
        );
        assert!(district.sector_at(Vec3::new(0.0, 0.0, 0.0)).is_none());

        // Markers keep their sector range and their data.
        assert_eq!(
            district
                .sector("east")
                .unwrap()
                .markers(&district.level)
                .len(),
            1
        );
        assert_eq!(
            district.level.marker("east_marker").map(|m| m.kind),
            Some(MarkerKind::Pickup)
        );

        // Spawn points and portals survive the round trip.
        assert_eq!(district.spawn_points().count(), 2);
        assert_eq!(
            west.spawn_point("player_spawn").map(|s| s.kind),
            Some(SpawnKind::Player)
        );
        assert_eq!(west.portal("west_door").expect("west portal").target, "east");
        assert_eq!(district.portals().count(), 2);

        // Road graph edges resolve to node indices.
        let (junction, _) = district.road_graph.node("jct_w").expect("jct_w");
        assert_eq!(
            district.road_graph.neighbors(junction).collect::<Vec<_>>(),
            vec![(1, 8.0)]
        );
        assert!(district.sidewalk_graph.node("walk_e").is_some());

        // The flattened Level is what `load_from_json` returns; the floor
        // colliders baked terrain inside both sectors but not between them.
        let level = load_from_json(dir.path()).unwrap().expect("level parsed");
        assert_eq!(level.batches.len(), 2);
        assert_eq!(level.terrain_height(-10.0, 0.0), Some(1.0));
        assert_eq!(level.terrain_height(10.0, 0.0), Some(1.0));
        assert_eq!(level.terrain_height(0.0, 0.0), None);
    }

    /// The declared-bounds contract is shared with revision 1: a declaration is
    /// honoured exactly, and one smaller than the geometry is a typed error.
    #[test]
    fn a_district_declared_envelope_is_honoured_and_validated() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);

        let declared = two_sector_manifest(
            r#",
  "bounds": {"min": [-30, -5, -10], "max": [30, 10, 10]}"#,
        );
        let district = load_district_manifest(&dir, &declared)
            .unwrap()
            .expect("declared envelope parsed");
        assert_eq!(district.level.bounds_min, Vec3::new(-30.0, -5.0, -10.0));
        assert_eq!(district.level.bounds_max, Vec3::new(30.0, 10.0, 10.0));

        let too_small = two_sector_manifest(
            r#",
  "bounds": {"min": [-1, -1, -1], "max": [1, 1, 1]}"#,
        );
        let error = match load_district_manifest(&dir, &too_small) {
            Ok(_) => panic!("an envelope smaller than the district must be rejected"),
            Err(error) => error,
        };
        let LevelDataError::Bounds(bounds) = error else {
            panic!("expected a bounds error, got {error}");
        };
        assert_eq!(bounds.reason, BoundsErrorReason::TooSmall);
        assert_eq!(
            bounds.geometry,
            Some((Vec3::new(-20.0, 0.0, -2.0), Vec3::new(21.0, 1.0, 2.0)))
        );
    }

    /// Policy: sectors are disjoint spatial partitions; overlapping geometry
    /// envelopes are a manifest error (touching faces are allowed).
    #[test]
    fn overlapping_sectors_are_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        // East's collider moved onto west's block: the envelopes now overlap.
        let manifest =
            two_sector_manifest("").replace("\"center\": [10, 0.5, 0]", "\"center\": [-10, 0.5, 0]");
        let error = match load_district_manifest(&dir, &manifest) {
            Ok(_) => panic!("overlapping sectors must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("overlap"), "{error}");
    }

    /// Policy: only *strict* overlap is an error. Sectors that share a face
    /// are a normal partition boundary.
    #[test]
    fn touching_sectors_are_allowed() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        // West ends at x = -8; east's collider now starts exactly there.
        let manifest = two_sector_manifest("").replace(
            "\"center\": [10, 0.5, 0], \"half_extents\": [2, 0.5, 2]",
            "\"center\": [-7, 0.5, 0], \"half_extents\": [1, 0.5, 2]",
        );
        let district = load_district_manifest(&dir, &manifest)
            .unwrap()
            .expect("touching sectors are a valid partition");
        assert_eq!(district.sectors.len(), 2);
        assert_eq!(district.sector("west").unwrap().bounds.unwrap().max.x, -8.0);
        assert_eq!(district.sector("east").unwrap().bounds.unwrap().min.x, -8.0);
    }

    /// Policy: a portal must lead to a sector that exists.
    #[test]
    fn a_portal_to_a_missing_sector_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest =
            two_sector_manifest("").replace("\"target\": \"east\"", "\"target\": \"north\"");
        let error = match load_district_manifest(&dir, &manifest) {
            Ok(_) => panic!("a dangling portal must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("unknown sector"), "{error}");
    }

    /// Policy: graph edges name existing nodes.
    #[test]
    fn a_graph_edge_to_a_missing_node_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest =
            two_sector_manifest("").replace("\"to\": \"jct_e\"", "\"to\": \"jct_north\"");
        let error = match load_district_manifest(&dir, &manifest) {
            Ok(_) => panic!("a dangling road edge must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("unknown node"), "{error}");
    }

    /// Policy: marker names are unique across a district (the mission looks
    /// them up by name), unlike revision 1 which keeps duplicates.
    #[test]
    fn duplicate_markers_are_rejected_in_a_district() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest =
            two_sector_manifest("").replace("\"name\": \"east_marker\"", "\"name\": \"west_marker\"");
        let error = match load_district_manifest(&dir, &manifest) {
            Ok(_) => panic!("duplicate markers must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("duplicate marker"), "{error}");
    }

    /// Policy: a transform must be finite and must not collapse or mirror the
    /// mesh.
    #[test]
    fn non_finite_or_degenerate_transforms_are_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        for replacement in [
            "\"translation\": [1e300, 0, 0]",
            "\"rotation_y\": 1e300",
            "\"scale\": 0",
            "\"scale\": [1, -1, 1]",
        ] {
            let manifest = two_sector_manifest("")
                .replace("\"translation\": [20, 0, 0]", replacement);
            let error = match load_district_manifest(&dir, &manifest) {
                Ok(_) => panic!("transform {replacement} must be rejected"),
                Err(error) => error,
            };
            assert!(
                error.to_string().contains("transform"),
                "{replacement}: {error}"
            );
        }
    }

    /// Policy: a revision-2 manifest must declare sectors.
    #[test]
    fn a_v2_manifest_without_sectors_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let error = match load_district_manifest(&dir, r#"{"version": 2, "generator": "test"}"#) {
            Ok(_) => panic!("v2 without sectors must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("sectors"), "{error}");
    }

    /// The same mission content loads identically through both revisions:
    /// revision 2 must not silently lose the v1 camera rails or vehicle
    /// routes. This is the pin for the v2-carry package.
    #[test]
    fn revision_two_carries_camera_and_vehicle_paths_like_revision_one() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let colliders = r#"[
            {"center": [0, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"},
            {"center": [5, 1, 0], "half_extents": [1, 1, 1], "tag": "solid", "id": 7}
        ]"#;
        let markers = r#"[
            {"name": "hint", "kind": "interact", "pos": [0, 1, 0]},
            {"name": "cash", "kind": "pickup", "pos": [1, 1, 0], "value": 10}
        ]"#;
        // Deliberately authored out of order: both revisions sort by `t`.
        let camera_paths = r#"[
            {"name": "cold_open", "keys": [
                {"t": 2.0, "pos": [1, 2, 3], "look": [0, 1, 0], "fov": 50},
                {"t": 0.0, "pos": [0, 2, 3], "look": [0, 1, 0]}
            ]},
            {"name": "police_arrival", "keys": [
                {"t": 0, "pos": [4, 5, 6], "look": [1, 1, 1], "fov": 30}
            ]}
        ]"#;
        let vehicle_paths = r#"[
            {"name": "getaway", "points": [[0, 0, 0], [0, 0, 10]]},
            {"name": "enemy", "points": [[1, 0, 0], [2, 0, 0]]},
            {"name": "companion", "points": [[3, 0, 0], [4, 0, 0]]},
            {"name": "unknown", "points": [[9, 9, 9]]}
        ]"#;

        let v1_manifest = format!(
            r#"{{"version": 1, "colliders": {colliders}, "markers": {markers},
                "camera_paths": {camera_paths}, "vehicle_paths": {vehicle_paths}}}"#
        );
        std::fs::write(dir.path().join("generated").join("level.json"), v1_manifest).unwrap();
        let v1 = load_from_json(dir.path()).unwrap().expect("v1 parsed");

        let v2_manifest = format!(
            r#"{{"version": 2, "sectors": [{{"name": "street",
                "colliders": {colliders}, "markers": {markers}}}],
                "camera_paths": {camera_paths}, "vehicle_paths": {vehicle_paths}}}"#
        );
        std::fs::write(dir.path().join("generated").join("level.json"), v2_manifest).unwrap();
        let v2 = load_district_from_json(dir.path())
            .unwrap()
            .expect("v2 parsed")
            .level;

        // Counts first: v2 appends sector content exactly once.
        assert_eq!(v1.colliders.len(), v2.colliders.len());
        assert_eq!(v1.markers.len(), v2.markers.len());

        // Field-by-field camera path equivalence (no PartialEq on the types).
        assert_eq!(v1.camera_paths.len(), v2.camera_paths.len());
        for (a, b) in v1.camera_paths.iter().zip(&v2.camera_paths) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.keys.len(), b.keys.len(), "{}", a.name);
            for (ka, kb) in a.keys.iter().zip(&b.keys) {
                assert_eq!(ka.t, kb.t, "{}", a.name);
                assert_eq!(ka.pos, kb.pos, "{}", a.name);
                assert_eq!(ka.look, kb.look, "{}", a.name);
                assert_eq!(ka.fov, kb.fov, "{}", a.name);
            }
        }
        assert_eq!(v2.camera_paths[0].name, "cold_open");
        assert_eq!(
            v2.camera_paths[0]
                .keys
                .iter()
                .map(|k| k.t)
                .collect::<Vec<_>>(),
            vec![0.0, 2.0],
            "v2 must sort camera keys by time like v1"
        );

        // Vehicle routes, including the ignored unknown name.
        assert_eq!(v1.getaway_path, v2.getaway_path);
        assert_eq!(v1.enemy_path, v2.enemy_path);
        assert_eq!(v1.companion_route, v2.companion_route);
        assert_eq!(
            v2.getaway_path,
            vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 10.0)]
        );
    }

    /// A district that omits the shared v1 mission content keeps the
    /// documented empty defaults instead of inheriting anything.
    #[test]
    fn a_district_without_shared_content_keeps_empty_defaults() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let district = load_district_manifest(&dir, &two_sector_manifest(""))
            .unwrap()
            .expect("district parsed");
        assert!(district.level.camera_paths.is_empty());
        assert!(district.level.getaway_path.is_empty());
        assert!(district.level.enemy_path.is_empty());
        assert!(district.level.companion_route.is_empty());
    }

    /// The shared content keeps v1's validation in a district: a non-numeric
    /// camera key coordinate is a manifest error, not a silently zeroed point.
    #[test]
    fn a_district_rejects_malformed_shared_content_like_revision_one() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{
            "version": 2,
            "sectors": [{"name": "street"}],
            "camera_paths": [
                {"name": "cold_open", "keys": [
                    {"t": 0, "pos": ["x", 0, 0], "look": [0, 0, 0]}
                ]}
            ]
        }"#;
        let error = match load_district_manifest(&dir, manifest) {
            Ok(_) => panic!("a malformed camera key must be rejected"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(message.contains("pos"), "{message}");
        assert!(message.contains("component 0"), "{message}");
    }

    /// An unknown revision is rejected rather than guessed as revision 1.
    #[test]
    fn an_unknown_manifest_version_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{"version": 3, "static_objects": [], "colliders": [], "markers": []}"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        let error = match load_from_json(dir.path()) {
            Ok(_) => panic!("an unknown version must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("version"), "{error}");
    }

    /// Revision 1 is frozen: no version field is still revision 1, duplicate
    /// marker names are kept (the v2 rules must not leak into v1), and the
    /// district reader wraps the same level as one sector.
    #[test]
    fn revision_one_manifests_keep_their_historical_behaviour() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_tiny_mesh(&dir);
        let manifest = r#"{
            "static_objects": [{"name": "tiny", "glb": "tiny.glb", "texture": "bank"}],
            "colliders": [{"center": [0, 0.5, 0], "half_extents": [2, 0.5, 1]}],
            "markers": [
                {"name": "same", "kind": "interact", "pos": [0, 0, 0]},
                {"name": "same", "kind": "pickup", "pos": [1, 0, 0], "value": 5}
            ]
        }"#;
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();

        let level = load_from_json(dir.path())
            .unwrap()
            .expect("v1 manifest without a version loads");
        assert_eq!(level.markers.len(), 2, "v1 keeps duplicate marker names");
        assert_eq!(level.colliders.len(), 1);
        assert_eq!(level.bounds_min, Vec3::new(-2.0, 0.0, -1.0));
        assert_eq!(level.bounds_max, Vec3::new(2.0, 1.0, 1.0));

        let district = load_district_from_json(dir.path())
            .unwrap()
            .expect("v1 manifest loads as a district");
        assert_eq!(district.sectors.len(), 1);
        assert_eq!(district.sectors[0].name, "street");
        assert_eq!(
            district.sectors[0].batches,
            0..district.level.batches.len()
        );
        assert_eq!(district.sectors[0].markers, 0..2);
        assert!(district.road_graph.is_empty());
        assert_eq!(district.spawn_points().count(), 0);
    }

    // -----------------------------------------------------------------------
    // Manifest path containment
    // -----------------------------------------------------------------------

    /// Minimal JSON string encoding for the path pins: the hostile values are
    /// written raw in Rust, but JSON would read `\` as an escape.
    fn json_str(value: &str) -> String {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn v1_manifest_with_glb(glb: &str) -> String {
        format!(
            r#"{{"version": 1, "static_objects": [{{"name": "x", "glb": {}}}],
                "colliders": [], "markers": []}}"#,
            json_str(glb)
        )
    }

    fn v2_manifest_with_glb(glb: &str) -> String {
        format!(
            r#"{{"version": 2, "sectors": [{{"name": "s",
                "static_objects": [{{"name": "x", "glb": {}}}]}}]}}"#,
            json_str(glb)
        )
    }

    /// Writes `manifest` and loads it, expecting a typed path rejection.
    fn rejected_manifest_path(dir: &TempDir, manifest: &str, district: bool) -> ManifestPathError {
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        let error = if district {
            match load_district_from_json(dir.path()) {
                Ok(_) => panic!("a hostile path must be rejected, not loaded"),
                Err(error) => error,
            }
        } else {
            match load_from_json(dir.path()) {
                Ok(_) => panic!("a hostile path must be rejected, not loaded"),
                Err(error) => error,
            }
        };
        match error {
            LevelDataError::Path(path) => path,
            other => panic!("expected a typed path error, got {other}"),
        }
    }

    /// A manifest `glb` can never read outside `<assets_root>/generated`: both
    /// revisions reject traversal, absolute/drive and UNC values before
    /// opening anything, with a typed error naming the field and the value.
    #[test]
    fn manifest_glb_paths_are_contained_in_both_revisions() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let cases = [
            (r"..\..\secret", PathErrorReason::ParentTraversal),
            (
                r"..\..\..\Windows\win.ini",
                PathErrorReason::ParentTraversal,
            ),
            (r"nested\..\..\secret", PathErrorReason::ParentTraversal),
            ("nested/../../secret", PathErrorReason::ParentTraversal),
            (r"C:\Windows\win.ini", PathErrorReason::Absolute),
            (r"C:secret.glb", PathErrorReason::Absolute),
            (r"\\server\share\secret.glb", PathErrorReason::Absolute),
            ("//server/share/secret.glb", PathErrorReason::Absolute),
            ("/etc/passwd", PathErrorReason::Absolute),
            (r"stream.glb:hidden", PathErrorReason::WindowsAlias),
            (r"nested\NUL", PathErrorReason::WindowsAlias),
            ("nested/COM1.glb", PathErrorReason::WindowsAlias),
            ("nested/trailing. ", PathErrorReason::WindowsAlias),
            (r".. \secret", PathErrorReason::WindowsAlias),
        ];
        for (value, reason) in cases {
            for district in [false, true] {
                let manifest = if district {
                    v2_manifest_with_glb(value)
                } else {
                    v1_manifest_with_glb(value)
                };
                let path = rejected_manifest_path(&dir, &manifest, district);
                assert!(path.field.contains("glb"), "field: {}", path.field);
                assert_eq!(path.value, value);
                assert_eq!(path.reason, reason, "{value}");
                // The rendered error names both the field and the value.
                let message = path.to_string();
                assert!(message.contains("glb"), "{message}");
                assert!(message.contains(value), "{message}");
            }
        }

        // A value that names no file at all is rejected too.
        assert_eq!(
            validate_manifest_path("glb", ".").unwrap_err().reason,
            PathErrorReason::Empty
        );
        assert_eq!(
            validate_manifest_path("glb", "").unwrap_err().reason,
            PathErrorReason::Empty
        );
        // The plain case is accepted.
        assert!(validate_manifest_path("glb", "nested/deep/tiny.glb").is_ok());
    }

    /// The containment check is not a blanket rejection: a nested relative
    /// path under `generated/` still loads in both revisions.
    #[test]
    fn nested_relative_glb_paths_still_load_in_both_revisions() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let nested = dir.path().join("generated").join("nested").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        let json = r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;
        let binary = floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        std::fs::write(nested.join("tiny.glb"), glb(json, &binary)).unwrap();

        let glb_path = "nested/deep/tiny.glb";
        std::fs::write(
            dir.path().join("generated").join("level.json"),
            v1_manifest_with_glb(glb_path),
        )
        .unwrap();
        let level = load_from_json(dir.path())
            .unwrap()
            .expect("v1 nested path loads");
        assert_eq!(level.batches.len(), 1);
        assert_eq!(level.batches[0].name, "x_0");

        std::fs::write(
            dir.path().join("generated").join("level.json"),
            v2_manifest_with_glb(glb_path),
        )
        .unwrap();
        let district = load_district_from_json(dir.path())
            .unwrap()
            .expect("v2 nested path loads");
        assert_eq!(district.level.batches.len(), 1);
        assert_eq!(district.level.batches[0].name, "x_0");
    }

    /// A nested relative path that names a missing file reaches the normal
    /// not-found handling, not a traversal rejection.
    #[test]
    fn missing_nested_glb_paths_are_not_mistaken_for_traversal() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let glb_path = "nested/deep/missing.glb";
        // Revision 1 historically skips a missing mesh and keeps the
        // procedural build; the point is that the path is not rejected.
        std::fs::write(
            dir.path().join("generated").join("level.json"),
            v1_manifest_with_glb(glb_path),
        )
        .unwrap();
        assert!(
            load_from_json(dir.path()).is_ok(),
            "v1 must not reject a nested relative path as traversal"
        );

        // Revision 2 requires every declared mesh, so it reports the file.
        std::fs::write(
            dir.path().join("generated").join("level.json"),
            v2_manifest_with_glb(glb_path),
        )
        .unwrap();
        let error = match load_district_from_json(dir.path()) {
            Ok(_) => panic!("a missing v2 mesh must be reported"),
            Err(error) => error,
        };
        match error {
            LevelDataError::Manifest(message) => {
                assert!(message.contains("missing static mesh"), "{message}");
            }
            other => panic!("expected a missing-mesh error, got {other}"),
        }
    }

    /// The schema is a separate artifact with no compile-time link to the
    /// loader: this pin keeps the v2 vocabulary documented and holds the
    /// spawn-kind enum to `SpawnKind::ALL`.
    #[test]
    fn the_schema_documents_the_v2_district() {
        let schema = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/schema/level.schema.json"
        ))
        .expect("level schema is missing");
        for needle in [
            "\"manifest_v1\"",
            "\"manifest_v2\"",
            "\"const\": 2",
            "\"sectors\"",
            "\"spawn_points\"",
            "\"portals\"",
            "\"road_graph\"",
            "\"sidewalk_graph\"",
            "\"transform\"",
        ] {
            assert!(schema.contains(needle), "schema lost {needle}");
        }

        // Spawn kind enum == SpawnKind::ALL, the same technique as the tag pin.
        let start = schema
            .find("\"enum\": [\"player\"")
            .expect("the spawn kind enum vanished from the schema");
        let rest = &schema[start..];
        let end = rest.find(']').expect("an unterminated enum in the schema");
        let listed: Vec<&str> = rest["\"enum\": [".len()..end]
            .split(',')
            .map(|name| name.trim().trim_matches('"'))
            .filter(|name| !name.is_empty())
            .collect();
        let expected: Vec<&str> = SpawnKind::ALL.iter().map(|kind| kind.schema_name()).collect();
        assert_eq!(listed, expected, "schema and SpawnKind drifted apart");
        for name in &listed {
            assert!(
                SpawnKind::from_schema_name(name).is_some(),
                "the schema offers `{name}` but the loader cannot parse it"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Enterable interiors
    // -----------------------------------------------------------------------

    /// [`two_sector_manifest`] with a door collider in `west` and the
    /// `interiors` array spliced in as top-level content.
    fn interior_manifest(interiors: &str) -> String {
        let base = two_sector_manifest(&format!(r#", "interiors": {interiors}"#));
        let with_door = base.replace(
            r#"{"center": [-10, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"}"#,
            r#"{"center": [-10, 0.5, 0], "half_extents": [2, 0.5, 2], "tag": "floor"},
               {"center": [-8.5, 1, 0], "half_extents": [0.5, 1, 2], "tag": "door", "id": 2}"#,
        );
        assert_ne!(base, with_door, "the fixture collider must be replaced");
        with_door
    }

    fn load_interiors_manifest(
        dir: &TempDir,
        manifest: &str,
    ) -> Result<Option<(District, InteriorSet)>, LevelDataError> {
        std::fs::write(dir.path().join("generated").join("level.json"), manifest).unwrap();
        load_district_with_interiors_from_json(dir.path())
    }

    /// Policy: any interior violation rejects the whole manifest.
    fn rejected_interiors(dir: &TempDir, manifest: &str, needle: &str) {
        let error = match load_interiors_manifest(dir, manifest) {
            Ok(_) => panic!("hostile interiors must be rejected ({needle})"),
            Err(error) => error,
        };
        assert!(error.to_string().contains(needle), "{error}");
    }

    /// DoD: interiors load beside the district and their doors resolve to the
    /// flattened level's collider indices.
    #[test]
    fn a_district_with_interiors_loads_them_with_resolved_doors() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[
                {"id": "bank", "name": "Bank", "sectors": ["west"],
                 "doors": [{"name": "vault", "sector": "west", "collider": 1}]},
                {"id": "annex", "sectors": ["east"]}
            ]"#,
        );
        let (district, interiors) = load_interiors_manifest(&dir, &manifest)
            .unwrap()
            .expect("district with interiors parsed");

        assert_eq!(interiors.len(), 2);
        let bank = interiors.get("bank").expect("bank interior");
        assert_eq!(bank.name, "Bank");
        assert!(bank.owns_sector("west"));
        assert!(!bank.owns_sector("east"));
        assert_eq!(bank.doors.len(), 1);
        // west is the first sector, so its collider 1 is global collider 1.
        assert_eq!(bank.doors[0].sector, "west");
        assert_eq!(bank.doors[0].collider, 1);
        assert_eq!(district.level.colliders[1].tag, ColliderTag::Door);
        // A name is optional and defaults to the id.
        assert_eq!(interiors.get("annex").unwrap().name, "annex");
        assert_eq!(interiors.owner_of_sector("west").unwrap().id, "bank");
        assert_eq!(interiors.owner_of_sector("east").unwrap().id, "annex");
        assert!(interiors.owner_of_sector("street").is_none());
        assert_eq!(interiors.doors().count(), 1);

        // The district-only loader keeps its contract: interiors are metadata
        // it neither returns nor rejects.
        let district_only = load_district_from_json(dir.path())
            .unwrap()
            .expect("district still loads");
        assert_eq!(district_only.sectors.len(), district.sectors.len());
    }

    /// Policy: portal cycles are valid (a two-way door is a cycle); the
    /// runtime, not the loader, makes each crossing one-shot.
    #[test]
    fn portal_cycles_are_valid_and_both_interiors_load() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "westside", "sectors": ["west"]}, {"id": "eastside", "sectors": ["east"]}]"#,
        );
        let (district, interiors) = load_interiors_manifest(&dir, &manifest)
            .unwrap()
            .expect("cycles are a normal two-way door");

        assert_eq!(
            district.sectors[0].portal("west_door").unwrap().target,
            "east"
        );
        assert_eq!(
            district.sectors[1].portal("east_door").unwrap().target,
            "west"
        );
        assert_eq!(interiors.len(), 2);
    }

    #[test]
    fn duplicate_interior_ids_are_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "shop", "sectors": ["west"]}, {"id": "shop", "sectors": ["east"]}]"#,
        );
        rejected_interiors(&dir, &manifest, "duplicate interior id");
    }

    #[test]
    fn an_interior_naming_an_unknown_sector_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(r#"[{"id": "shop", "sectors": ["north"]}]"#);
        rejected_interiors(&dir, &manifest, "unknown sector");
    }

    #[test]
    fn a_sector_cannot_belong_to_two_interiors() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "shop", "sectors": ["west"]}, {"id": "police", "sectors": ["west"]}]"#,
        );
        rejected_interiors(&dir, &manifest, "already belongs to interior");
    }

    /// "Portal to nothing": an interior whose sectors no portal targets can
    /// never be entered.
    #[test]
    fn an_interior_no_portal_leads_into_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(r#"[{"id": "annex", "sectors": ["east"]}]"#)
            .replace(r#""target": "east""#, r#""target": "west""#);
        rejected_interiors(&dir, &manifest, "no portal leads into");
    }

    /// "Door with no interior": a door that names a sector its interior does
    /// not own is rejected, not attached to whatever sector happens to match.
    #[test]
    fn a_door_outside_its_interior_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "bank", "sectors": ["west"],
                 "doors": [{"name": "vault", "sector": "east", "collider": 0}]}]"#,
        );
        rejected_interiors(&dir, &manifest, "does not belong to interior");
    }

    /// A declared door must actually be a door collider.
    #[test]
    fn a_door_naming_a_non_door_collider_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "bank", "sectors": ["west"],
                 "doors": [{"name": "vault", "sector": "west", "collider": 0}]}]"#,
        );
        rejected_interiors(&dir, &manifest, "not a door");
    }

    /// A door index outside its sector's collider range is rejected instead of
    /// silently reading another sector's collider.
    #[test]
    fn a_door_outside_its_sector_range_is_rejected() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = interior_manifest(
            r#"[{"id": "bank", "sectors": ["west"],
                 "doors": [{"name": "vault", "sector": "west", "collider": 99}]}]"#,
        );
        rejected_interiors(&dir, &manifest, "outside sector");
    }

    #[test]
    fn a_non_array_interiors_field_is_rejected_in_a_district() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        write_district_meshes(&dir);
        let manifest = two_sector_manifest(r#", "interiors": 42"#);
        rejected_interiors(&dir, &manifest, "expected an array");
    }

    /// Revision 1 is unchanged: `interiors` is an unknown field it ignores,
    /// and the historical single-sector wrap still comes back.
    #[test]
    fn revision_one_still_ignores_interiors() {
        let Some(dir) = TempDir::new() else {
            return;
        };
        let manifest = r#"{"version": 1, "static_objects": [], "colliders": [], "markers": [],
            "interiors": [{"id": "ignored"}]}"#;
        let (district, interiors) = load_interiors_manifest(&dir, manifest)
            .unwrap()
            .expect("v1 manifest loads");
        assert_eq!(district.sectors.len(), 1);
        assert_eq!(district.sectors[0].name, "street");
        assert!(interiors.is_empty());
    }
}
