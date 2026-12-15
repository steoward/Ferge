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

/// Returns `Ok(None)` when no manifest exists.
pub fn load_from_json(assets_root: &Path) -> Result<Option<Level>, String> {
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
            let half = c
                .get("half_extents")
                .or_else(|| c.get("half"))
                .map(parse_vec3)
                .transpose()?
                .unwrap_or(Vec3::new(0.5, 0.5, 0.5));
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
                id: c.get("id").and_then(|x| x.as_u32()).unwrap_or(0) as u8,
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
    // the world inconsistently bounded. Grow them to contain the authored
    // geometry.
    level.fit_bounds_to_geometry();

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
    Ok(Vec3::new(
        a[0].as_f32().unwrap_or(0.0),
        a[1].as_f32().unwrap_or(0.0),
        a[2].as_f32().unwrap_or(0.0),
    ))
}

fn read_glb_mesh(path: &Path) -> Result<MeshBuf, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let loaded = ow_asset::load_glb(&bytes).map_err(|e| format!("{:?}", e))?;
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
            let normals = prim.normals().and_then(|i| loaded.accessor_f32(i));
            let uvs = prim.uvs().and_then(|i| loaded.accessor_f32(i));
            let colors = prim
                .attributes
                .iter()
                .find(|(k, _)| k == "COLOR_0")
                .and_then(|(_, i)| loaded.accessor_f32(*i));

            let vcount = positions.len() / 3;
            let base = mesh.verts.len() as u32;
            for i in 0..vcount {
                let p = Vec3::new(positions[i * 3], positions[i * 3 + 1], positions[i * 3 + 2]);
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
                if let Some(idx) = loaded.accessor_u32(ii) {
                    mesh.indices.extend(idx.iter().map(|i| i + base));
                }
            } else {
                mesh.indices.extend((0..vcount as u32).map(|i| i + base));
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
