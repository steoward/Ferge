//! Blender-authored level loading (`assets/generated/level.json`).
//!
//! The manifest is optional. When it is missing the caller falls back to
//! [`crate::level::Level::procedural`], so the mission script never branches on
//! which source produced the geometry.

use std::path::Path;

use ow_asset::json::{parse_json, JsonValue};
use ow_math::Vec3;

use crate::geom::MeshBuf;
use crate::level::{
    BoxCollider, CameraKey, CameraPath, ColliderTag, Level, LevelSource, Marker, MarkerKind,
    StaticBatch, TextureSlot,
};

/// Why a level manifest could not be loaded.
#[derive(Clone, Debug, PartialEq)]
pub enum LevelDataError {
    /// The manifest declared a `bounds` envelope that cannot be used.
    Bounds(BoundsError),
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
            Self::Manifest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LevelDataError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Bounds(error) => Some(error),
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

/// Loads the Blender-authored manifest at `<assets_root>/generated/level.json`.
///
/// Returns `Ok(None)` when no manifest exists. The level's envelope is the
/// exact union of the manifest's colliders and static vertices unless the
/// manifest declares an explicit `bounds` box, which must be finite, ordered
/// and contain that union (see [`LevelDataError::Bounds`]).
pub fn load_from_json(assets_root: &Path) -> Result<Option<Level>, LevelDataError> {
    let manifest = assets_root.join("generated").join("level.json");
    if !manifest.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
    let root = parse_json(&text).map_err(|e| format!("{} (offset {})", e.message, e.offset))?;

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
            let path = assets_root.join("generated").join(glb);
            if !path.exists() {
                eprintln!("[LEVEL] missing static mesh {}", path.display());
                continue;
            }
            let mesh = read_glb_mesh(&path)?;
            let slot = match obj.get_str("texture").unwrap_or("snow") {
                "bank" | "vault" | "interior" => TextureSlot::Bank,
                "realbank" => TextureSlot::RealBank,
                _ => TextureSlot::Snow,
            };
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
            let center = vec3_of(c, "center")?;
            // A negative extent is meaningless and inverts the box (min above
            // max), which breaks every overlap and containment test; the
            // magnitude is what the author meant.
            let half = c
                .get("half_extents")
                .or_else(|| c.get("half"))
                .map(parse_vec3)
                .transpose()?
                .unwrap_or(Vec3::new(0.5, 0.5, 0.5));
            let half = Vec3::new(half.x.abs(), half.y.abs(), half.z.abs());
            // Wire names live in one place — `ColliderTag::schema_name` — and the
            // `level_tests` schema pin holds `level.schema.json` to the same list.
            // An authored `open_door` keeps the door's walkable-but-not-cover
            // behaviour; an unknown name still falls back to `Solid`.
            let tag = ColliderTag::from_schema_name(c.get_str("tag").unwrap_or("solid"))
                .unwrap_or(ColliderTag::Solid);
            v.push(BoxCollider {
                center,
                half,
                tag,
                // The id is a `u8`; truncating would turn 257 into the vault
                // door's 1 and let the mission open the wrong collider.
                id: c
                    .get("id")
                    .and_then(|x| x.as_u32())
                    .and_then(|id| u8::try_from(id).ok())
                    .unwrap_or(0),
            });
        }
        if !v.is_empty() {
            level.colliders = v;
        }
    }

    // ---- bounds ----
    // The procedural envelope describes a level that is not this one: every
    // terrain query is clamped to the bounds (`Level::terrain_height`), the
    // collision fingerprint hashes them and the renderer fits its light volume
    // to them, so keeping that rectangle while replacing the collider set left
    // the world inconsistently bounded. `fit_bounds_to_geometry` only ever
    // grows, so it must start from nothing: `Level::procedural()` is a source
    // of defaults here, not of the world's extent.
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
    if let Some((min, max)) = declared_bounds(&root)? {
        // An authored `bounds` is an explicit statement about the world's
        // extent: it is validated against the geometry and then *is* the
        // envelope (not unioned with it), so an authored margin is honoured
        // as written and can never silently shrink below geometry.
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

    // The ground heightfield follows the final collider set (procedural or
    // Blender-authored), so collision queries see the same floor everywhere.
    level.rebuild_terrain();

    // ---- markers ----
    if let Some(ms) = root.get_array("markers") {
        let mut v = Vec::with_capacity(ms.len());
        for m in ms {
            let name = m.get_str("name").unwrap_or("marker").to_string();
            let kind = match m.get_str("kind").unwrap_or("interact") {
                "pickup" => MarkerKind::Pickup,
                "vehicle" => MarkerKind::Vehicle,
                "trigger" => MarkerKind::Trigger,
                "cop_spawn" => MarkerKind::CopSpawn,
                "waypoint" => MarkerKind::Waypoint,
                _ => MarkerKind::Interact,
            };
            v.push(Marker {
                name,
                kind,
                pos: vec3_of(m, "pos")?,
                radius: m.get("radius").and_then(|x| x.as_f32()).unwrap_or(2.0),
                yaw: m.get("yaw").and_then(|x| x.as_f32()).unwrap_or(0.0),
                value: m.get("value").and_then(|x| x.as_f32()).unwrap_or(0.0),
            });
        }
        if !v.is_empty() {
            level.markers = v;
        }
    }

    // ---- camera paths ----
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

    // ---- navigation paths ----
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

    Ok(Some(level))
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
}
