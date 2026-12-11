//! Parses glTF 2.0 documents (both the `.gltf` JSON form and the binary `.glb`
//! container) into [`GltfDocument`], and reads typed data out of the binary
//! bufferViews.

use crate::glb::{
    bin_payload, json_payload, read_glb_chunks, GlbError,
};
use crate::json::{parse_json, JsonValue};
use crate::model::*;

/// Where loading failed.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadError {
    Container(String),
    Json(String),
    MissingMember { member: &'static str, index: usize },
    #[allow(dead_code)]
    InvalidValue { member: &'static str, index: usize, reason: String },
    Unsupported(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Container(m) => write!(f, "container error: {}", m),
            LoadError::Json(m) => write!(f, "JSON error: {}", m),
            LoadError::MissingMember { member, index } => {
                write!(f, "element {} is missing required member '{}'", index, member)
            }
            LoadError::InvalidValue { member, index, reason } => write!(
                f,
                "element {} has an invalid '{}': {}",
                index, member, reason
            ),
            LoadError::Unsupported(m) => write!(f, "unsupported: {}", m),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<GlbError> for LoadError {
    fn from(e: GlbError) -> Self {
        LoadError::Container(e.to_string())
    }
}

impl From<crate::json::JsonError> for LoadError {
    fn from(e: crate::json::JsonError) -> Self {
        LoadError::Json(e.to_string())
    }
}

/// A loaded model: the parsed document plus the binary payload it indexes into.
#[derive(Clone)]
pub struct LoadedModel {
    pub document: GltfDocument,
    /// The GLB BIN chunk, or empty for a `.gltf` file with external buffers.
    pub binary: Vec<u8>,
}

// The derived `Debug` would print the whole binary payload; a multi-megabyte
// buffer dump in a log line is never useful.
impl std::fmt::Debug for LoadedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedModel")
            .field("document", &self.document)
            .field("binary_len", &self.binary.len())
            .finish()
    }
}

/// Loads a GLB container.
pub fn load_glb(bytes: &[u8]) -> Result<LoadedModel, LoadError> {
    let (_, chunks) = read_glb_chunks(bytes)?;
    let json = json_payload(bytes, &chunks)?;
    let binary = bin_payload(bytes, &chunks).to_vec();

    let document = parse_document(json, &binary)?;
    Ok(LoadedModel { document, binary })
}

/// Loads the JSON side of a `.gltf` file. The binary payload must be supplied
/// separately; external buffer URIs are not fetched.
pub fn load_gltf_from_bytes(
    json: &str,
    binary: Vec<u8>,
) -> Result<LoadedModel, LoadError> {
    let document = parse_document(json, &binary)?;
    Ok(LoadedModel { document, binary })
}

fn parse_document(json: &str, binary: &[u8]) -> Result<GltfDocument, LoadError> {
    let root = parse_json(json)?;

    let asset = parse_asset(root.get_object("asset"))?;

    let mut buffers = Vec::new();
    if let Some(items) = root.get_array("buffers") {
        for b in items {
            buffers.push(GltfBuffer {
                byte_length: b.get_usize("byteLength", 0),
                uri: b.get_str("uri").map(|s| s.to_string()),
            });
        }
    }

    let mut buffer_views = Vec::new();
    if let Some(items) = root.get_array("bufferViews") {
        for (i, v) in items.iter().enumerate() {
            buffer_views.push(GltfBufferView {
                buffer: v
                    .get("buffer")
                    .and_then(JsonValue::as_usize)
                    .ok_or(LoadError::MissingMember { member: "buffer", index: i })?,
                byte_offset: v.get_usize("byteOffset", 0),
                byte_length: v
                    .get("byteLength")
                    .and_then(JsonValue::as_usize)
                    .ok_or(LoadError::MissingMember { member: "byteLength", index: i })?,
                byte_stride: v.get("byteStride").and_then(JsonValue::as_usize),
            });
        }
    }

    let mut accessors = Vec::new();
    if let Some(items) = root.get_array("accessors") {
        for (i, a) in items.iter().enumerate() {
            let component_type = a
                .get("componentType")
                .and_then(JsonValue::as_u32)
                .and_then(ComponentType::from_code)
                .ok_or(LoadError::MissingMember {
                    member: "componentType",
                    index: i,
                })?;
            let type_name = a
                .get_str("type")
                .ok_or(LoadError::MissingMember { member: "type", index: i })?;
            let accessor_type = AccessorType::from_name(type_name).ok_or_else(|| {
                LoadError::InvalidValue {
                    member: "type",
                    index: i,
                    reason: format!("unknown accessor type '{}'", preview(type_name)),
                }
            })?;

            accessors.push(GltfAccessor {
                buffer_view: a.get("bufferView").and_then(JsonValue::as_usize),
                byte_offset: a.get_usize("byteOffset", 0),
                component_type,
                normalized: a.get("normalized").and_then(JsonValue::as_bool).unwrap_or(false),
                count: a
                    .get("count")
                    .and_then(JsonValue::as_usize)
                    .ok_or(LoadError::MissingMember { member: "count", index: i })?,
                accessor_type,
                min: a.get_array("min").map(|v| v.to_vec()).unwrap_or_default().iter().filter_map(JsonValue::as_f64).collect(),
                max: a.get_array("max").map(|v| v.to_vec()).unwrap_or_default().iter().filter_map(JsonValue::as_f64).collect(),
            });
        }
    }

    validate_buffer_layout(&buffers, &buffer_views, &accessors, binary.len())?;

    let mut materials = Vec::new();
    if let Some(items) = root.get_array("materials") {
        for m in items {
            let mut material = GltfMaterial {
                name: m.get_str("name").map(|s| s.to_string()),
                double_sided: m.get("doubleSided").and_then(JsonValue::as_bool).unwrap_or(false),
                ..Default::default()
            };

            if let Some(base_color) = m.get_array("baseColorFactor") {
                if base_color.len() == 4 {
                    material.base_color_factor = [
                        base_color[0].as_f32().unwrap_or(1.0),
                        base_color[1].as_f32().unwrap_or(1.0),
                        base_color[2].as_f32().unwrap_or(1.0),
                        base_color[3].as_f32().unwrap_or(1.0),
                    ];
                }
            }
            if let Some(mr) = m.get_object("pbrMetallicRoughness") {
                material.metallic_factor = mr.get("metallicFactor").and_then(JsonValue::as_f32).unwrap_or(1.0);
                material.roughness_factor = mr.get("roughnessFactor").and_then(JsonValue::as_f32).unwrap_or(1.0);
                if let Some(bc) = mr.get_array("baseColorFactor") {
                    if bc.len() == 4 {
                        material.base_color_factor = [
                            bc[0].as_f32().unwrap_or(1.0),
                            bc[1].as_f32().unwrap_or(1.0),
                            bc[2].as_f32().unwrap_or(1.0),
                            bc[3].as_f32().unwrap_or(1.0),
                        ];
                    }
                }
                material.base_color_texture = mr
                    .get_object("baseColorTexture")
                    .and_then(|t| t.get("index"))
                    .and_then(JsonValue::as_usize);
            }
            materials.push(material);
        }
    }

    let mut textures = Vec::new();
    if let Some(items) = root.get_array("textures") {
        for t in items {
            textures.push(GltfTexture {
                source: t.get("source").and_then(JsonValue::as_usize).unwrap_or(0),
                name: t.get_str("name").map(|s| s.to_string()),
            });
        }
    }

    let mut meshes = Vec::new();
    if let Some(items) = root.get_array("meshes") {
        for m in items {
            let mut primitives = Vec::new();
            if let Some(prim_items) = m.get_array("primitives") {
                for (i, p) in prim_items.iter().enumerate() {
                    let attrs = p
                        .get("attributes")
                        .and_then(JsonValue::object_pairs)
                        .map(|pairs| {
                            pairs
                                .iter()
                                .filter_map(|(k, v)| v.as_usize().map(|idx| (k.clone(), idx)))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();

                    let positions_accessor = attrs
                        .iter()
                        .find(|(k, _)| k == "POSITION")
                        .map(|(_, v)| *v)
                        .ok_or(LoadError::MissingMember {
                            member: "attributes.POSITION",
                            index: i,
                        })?;
                    let _ = positions_accessor;

                    primitives.push(GltfPrimitive {
                        attributes: attrs,
                        indices: p.get("indices").and_then(JsonValue::as_usize),
                        material: p.get("material").and_then(JsonValue::as_usize),
                        mode: p.get("mode").and_then(JsonValue::as_u32).unwrap_or(4),
                    });
                }
            }
            meshes.push(GltfMesh {
                name: m.get_str("name").map(|s| s.to_string()),
                primitives,
            });
        }
    }

    let mut skins = Vec::new();
    if let Some(items) = root.get_array("skins") {
        for s in items {
            skins.push(GltfSkin {
                name: s.get_str("name").map(|s| s.to_string()),
                inverse_bind_matrices: s.get("inverseBindMatrices").and_then(JsonValue::as_usize),
                joints: s
                    .get_array("joints")
                    .map(|v| v.iter().filter_map(JsonValue::as_usize).collect())
                    .unwrap_or_default(),
                skeleton_root: s.get("skeleton").and_then(JsonValue::as_usize),
            });
        }
    }

    let mut nodes = Vec::new();
    if let Some(items) = root.get_array("nodes") {
        for n in items {
            let mut trs = NodeTrs {
                translation: n
                    .get_array("translation")
                    .map(read_vec3)
                    .unwrap_or([0.0, 0.0, 0.0]),
                rotation: n
                    .get_array("rotation")
                    .map(read_vec4)
                    .unwrap_or([0.0, 0.0, 0.0, 1.0]),
                scale: n
                    .get_array("scale")
                    .map(read_vec3)
                    .unwrap_or([1.0, 1.0, 1.0]),
            };
            // glTF's quaternion convention is (x, y, z, w), which matches.
            if trs.rotation == [0.0, 0.0, 0.0, 1.0] {
                trs.rotation = [0.0, 0.0, 0.0, 1.0];
            }

            let matrix = n.get_array("matrix").map(read_mat4);

            nodes.push(GltfNode {
                name: n.get_str("name").map(|s| s.to_string()),
                mesh: n.get("mesh").and_then(JsonValue::as_usize),
                skin: n.get("skin").and_then(JsonValue::as_usize),
                camera: n.get("camera").and_then(JsonValue::as_usize),
                children: n
                    .get_array("children")
                    .map(|v| v.iter().filter_map(JsonValue::as_usize).collect())
                    .unwrap_or_default(),
                trs,
                matrix,
            });
        }
    }

    let mut animations = Vec::new();
    if let Some(items) = root.get_array("animations") {
        for a in items {
            let mut samplers = Vec::new();
            if let Some(sampler_items) = a.get_array("samplers") {
                for (i, s) in sampler_items.iter().enumerate() {
                    let interp_name = s.get_str("interpolation").unwrap_or("LINEAR");
                    let interpolation = Interpolation::from_name(interp_name).ok_or_else(|| {
                        LoadError::InvalidValue {
                            member: "interpolation",
                            index: i,
                            reason: preview(interp_name),
                        }
                    })?;
                    samplers.push(GltfAnimationSampler {
                        input: s
                            .get("input")
                            .and_then(JsonValue::as_usize)
                            .ok_or(LoadError::MissingMember { member: "input", index: i })?,
                        output: s
                            .get("output")
                            .and_then(JsonValue::as_usize)
                            .ok_or(LoadError::MissingMember { member: "output", index: i })?,
                        interpolation,
                    });
                }
            }

            let mut channels = Vec::new();
            if let Some(channel_items) = a.get_array("channels") {
                for (i, c) in channel_items.iter().enumerate() {
                    let path_name = c
                        .get_object("target")
                        .and_then(|t| t.get_str("path"))
                        .ok_or(LoadError::MissingMember {
                            member: "channels[].target.path",
                            index: i,
                        })?;
                    let target_path = TargetPath::from_name(path_name).ok_or_else(|| {
                        LoadError::InvalidValue {
                            member: "target.path",
                            index: i,
                            reason: preview(path_name),
                        }
                    })?;
                    channels.push(GltfAnimationChannel {
                        sampler: c
                            .get("sampler")
                            .and_then(JsonValue::as_usize)
                            .ok_or(LoadError::MissingMember { member: "sampler", index: i })?,
                        target_node: c
                            .get_object("target")
                            .and_then(|t| t.get("node"))
                            .and_then(JsonValue::as_usize),
                        target_path,
                    });
                }
            }

            animations.push(GltfAnimation {
                name: a.get_str("name").map(|s| s.to_string()),
                samplers,
                channels,
            });
        }
    }

    let mut scenes = Vec::new();
    if let Some(items) = root.get_array("scenes") {
        for s in items {
            scenes.push(GltfScene {
                nodes: s
                    .get_array("nodes")
                    .map(|v| v.iter().filter_map(JsonValue::as_usize).collect())
                    .unwrap_or_default(),
            });
        }
    }

    let _ = binary;

    Ok(GltfDocument {
        asset,
        scene: root.get("scene").and_then(JsonValue::as_usize),
        scenes,
        nodes,
        meshes,
        accessors,
        buffer_views,
        buffers,
        materials,
        textures,
        skins,
        animations,
    })
}

fn parse_asset(asset: Option<&JsonValue>) -> Result<GltfAsset, LoadError> {
    let asset = asset.ok_or(LoadError::MissingMember {
        member: "asset",
        index: 0,
    })?;
    let version = asset
        .get_str("version")
        .ok_or(LoadError::MissingMember {
            member: "asset.version",
            index: 0,
        })?
        .to_string();

    // Only glTF 2.0 is supported; 1.0 uses a completely different layout.
    if !version.starts_with("2.") {
        return Err(LoadError::Unsupported(format!(
            "glTF version {} (only 2.x is supported)",
            preview(&version)
        )));
    }

    Ok(GltfAsset {
        version,
        generator: asset.get_str("generator").map(|s| s.to_string()),
        copyright: asset.get_str("copyright").map(|s| s.to_string()),
    })
}

/// Truncates attacker-controlled text before it is embedded in an error.
fn preview(text: &str) -> String {
    const MAX: usize = 64;
    if text.len() <= MAX {
        return text.to_string();
    }
    let mut end = MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Rejects a document whose declared buffer layout cannot be indexed safely.
///
/// This turns hostile or truncated glTF into a typed [`LoadError`] instead of
/// letting a later accessor read overflow or pre-allocate from an unchecked
/// `count`.
fn validate_buffer_layout(
    buffers: &[GltfBuffer],
    buffer_views: &[GltfBufferView],
    accessors: &[GltfAccessor],
    binary_len: usize,
) -> Result<(), LoadError> {
    for (i, view) in buffer_views.iter().enumerate() {
        let buffer = buffers.get(view.buffer).ok_or(LoadError::InvalidValue {
            member: "bufferViews.buffer",
            index: i,
            reason: format!(
                "buffer index {} is out of range ({} declared)",
                view.buffer,
                buffers.len()
            ),
        })?;
        let end = view
            .byte_offset
            .checked_add(view.byte_length)
            .ok_or(LoadError::InvalidValue {
                member: "bufferViews",
                index: i,
                reason: "byteOffset + byteLength overflows usize".to_string(),
            })?;
        // The BIN chunk is the data actually readable for a uri-less buffer,
        // and real exporters understate `byteLength` (Mixamo declares
        // 1,892,964 for a 1,977,764-byte chunk). Validate against what exists,
        // never more: an external buffer has no BIN data, so its declaration
        // stands on its own.
        let available = if view.buffer == 0 && buffer.uri.is_none() {
            // The BIN chunk is the data actually readable for a uri-less
            // buffer, and real exporters understate `byteLength` (Mixamo
            // declares 1,892,964 for a 1,977,764-byte chunk), so the
            // declaration bounds nothing in either direction. Overstated
            // lengths are rejected too: a layout the decoder can only return
            // `None` for is a silent degradation, not a valid load.
            binary_len
        } else {
            buffer.byte_length
        };
        if end > available {
            return Err(LoadError::InvalidValue {
                member: "bufferViews",
                index: i,
                reason: format!(
                    "byte range {}..{} exceeds the buffer's available length {} (declared {})",
                    view.byte_offset, end, available, buffer.byte_length
                ),
            });
        }
    }

    for (i, accessor) in accessors.iter().enumerate() {
        let length = accessor.checked_byte_length().ok_or(LoadError::InvalidValue {
            member: "accessors.count",
            index: i,
            reason: "count * component count * component size overflows usize".to_string(),
        })?;
        if let Some(view_index) = accessor.buffer_view {
            let view = buffer_views
                .get(view_index)
                .ok_or(LoadError::InvalidValue {
                    member: "accessors.bufferView",
                    index: i,
                    reason: format!(
                        "bufferView index {} is out of range ({} declared)",
                        view_index,
                        buffer_views.len()
                    ),
                })?;
            let end = accessor
                .byte_offset
                .checked_add(length)
                .ok_or(LoadError::InvalidValue {
                    member: "accessors.byteOffset",
                    index: i,
                    reason: "byteOffset + byte length overflows usize".to_string(),
                })?;
            if end > view.byte_length {
                return Err(LoadError::InvalidValue {
                    member: "accessors",
                    index: i,
                    reason: format!(
                        "byte range {}..{} exceeds the bufferView's byteLength {}",
                        accessor.byte_offset, end, view.byte_length
                    ),
                });
            }
        }
    }
    Ok(())
}

fn read_f32(bytes: &[u8], at: usize) -> Option<f32> {
    let end = at.checked_add(4)?;
    let slice = bytes.get(at..end)?;
    Some(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(2)?;
    let slice = bytes.get(at..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let slice = bytes.get(at..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_vec3(array: &[JsonValue]) -> [f32; 3] {
    [
        array.first().and_then(JsonValue::as_f32).unwrap_or(0.0),
        array.get(1).and_then(JsonValue::as_f32).unwrap_or(0.0),
        array.get(2).and_then(JsonValue::as_f32).unwrap_or(0.0),
    ]
}

fn read_vec4(array: &[JsonValue]) -> [f32; 4] {
    [
        array.first().and_then(JsonValue::as_f32).unwrap_or(0.0),
        array.get(1).and_then(JsonValue::as_f32).unwrap_or(0.0),
        array.get(2).and_then(JsonValue::as_f32).unwrap_or(0.0),
        array.get(3).and_then(JsonValue::as_f32).unwrap_or(0.0),
    ]
}

fn read_mat4(array: &[JsonValue]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = array.get(i).and_then(JsonValue::as_f32).unwrap_or(0.0);
    }
    if out[15] == 0.0 {
        out[15] = 1.0;
    }
    out
}

impl LoadedModel {
    /// Reads raw bytes for accessor `index`, honouring its bufferView offset
    /// and its own byteOffset.
    pub fn accessor_bytes(&self, index: usize) -> Option<&[u8]> {
        let accessor = self.document.accessors.get(index)?;
        let view = self.document.buffer_views.get(accessor.buffer_view?)?;
        // `binary` is the GLB BIN chunk, i.e. buffer 0. Views into any other
        // buffer are external files this loader never fetches.
        if view.buffer != 0 {
            return None;
        }
        let buffer = self.binary.as_slice();

        let start = view.byte_offset.checked_add(accessor.byte_offset)?;
        let length = accessor.checked_byte_length()?;
        let end = start.checked_add(length)?;
        buffer.get(start..end)
    }

    /// Decodes accessor `index` into `f32` components.
    ///
    /// Integer component types are converted to floats. `normalized` accessors
    /// are scaled into the unit range, which is what the glTF spec demands for
    /// `POSITION`, `NORMAL` and `JOINTS_0` data.
    pub fn accessor_f32(&self, index: usize) -> Option<Vec<f32>> {
        let accessor = self.document.accessors.get(index)?;
        let raw = self.accessor_bytes(index)?;

        let components = accessor.checked_total_components()?;
        // Reserve at most what the backing bytes can actually supply: a
        // hostile `count` must not pre-allocate gigabytes.
        let mut out = Vec::with_capacity(components.min(raw.len()));

        match accessor.component_type {
            ComponentType::Float => {
                for c in 0..components {
                    out.push(read_f32(raw, c.checked_mul(4)?)?);
                }
            }
            ComponentType::UnsignedByte => {
                let divisor = if accessor.normalized { 255.0 } else { 1.0 };
                for c in 0..components {
                    out.push(*raw.get(c)? as f32 / divisor);
                }
            }
            ComponentType::Byte => {
                let divisor = if accessor.normalized { 127.0 } else { 1.0 };
                for c in 0..components {
                    out.push((*raw.get(c)? as i8) as f32 / divisor);
                }
            }
            ComponentType::UnsignedShort => {
                let divisor = if accessor.normalized { 65535.0 } else { 1.0 };
                for c in 0..components {
                    out.push(read_u16(raw, c.checked_mul(2)?)? as f32 / divisor);
                }
            }
            ComponentType::Short => {
                let divisor = if accessor.normalized { 32767.0 } else { 1.0 };
                for c in 0..components {
                    out.push((read_u16(raw, c.checked_mul(2)?)? as i16) as f32 / divisor);
                }
            }
            ComponentType::UnsignedInt => {
                for c in 0..components {
                    out.push(read_u32(raw, c.checked_mul(4)?)? as f32);
                }
            }
        }

        Some(out)
    }

    /// Decodes accessor `index` as `u32` indices.
    ///
    /// Returns `None` if the accessor is not an unsigned integer type or if
    /// the backing bytes are truncated (no partial index list).
    pub fn accessor_u32(&self, index: usize) -> Option<Vec<u32>> {
        let accessor = self.document.accessors.get(index)?;
        let raw = self.accessor_bytes(index)?;
        let count = accessor.count;
        let mut out = Vec::with_capacity(count.min(raw.len()));

        match accessor.component_type {
            ComponentType::UnsignedByte => {
                for c in 0..count {
                    out.push(*raw.get(c)? as u32);
                }
            }
            ComponentType::UnsignedShort => {
                for c in 0..count {
                    out.push(read_u16(raw, c.checked_mul(2)?)? as u32);
                }
            }
            ComponentType::UnsignedInt => {
                for c in 0..count {
                    out.push(read_u32(raw, c.checked_mul(4)?)?);
                }
            }
            _ => return None,
        }
        Some(out)
    }

    /// Decodes accessor `index` as `u16` joint indices.
    ///
    /// Returns `None` if the accessor is not an unsigned integer type or if
    /// the backing bytes are truncated.
    pub fn accessor_joints(&self, index: usize) -> Option<Vec<u16>> {
        let accessor = self.document.accessors.get(index)?;
        let raw = self.accessor_bytes(index)?;
        let total = accessor.checked_total_components()?;
        let mut out = Vec::with_capacity(total.min(raw.len()));

        match accessor.component_type {
            ComponentType::UnsignedByte => {
                for c in 0..total {
                    out.push(*raw.get(c)? as u16);
                }
            }
            ComponentType::UnsignedShort => {
                for c in 0..total {
                    out.push(read_u16(raw, c.checked_mul(2)?)?);
                }
            }
            _ => return None,
        }
        Some(out)
    }

    /// The document's default scene roots, or all nodes if no scene is declared.
    pub fn scene_roots(&self) -> Vec<usize> {
        let roots = self.document.scene_roots();
        if roots.is_empty() {
            (0..self.document.nodes.len()).collect()
        } else {
            roots.to_vec()
        }
    }

    /// Total number of triangles across every primitive.
    pub fn triangle_count(&self) -> usize {
        self.document.total_triangle_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wraps one accessor/bufferView/buffer into the smallest valid document.
    fn document_with(accessor: &str, view: &str, buffer: &str) -> String {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[{buffer}],"bufferViews":[{view}],"accessors":[{accessor}]}}"#
        )
    }

    fn single_accessor_model(accessor: GltfAccessor, binary: Vec<u8>) -> LoadedModel {
        let document = GltfDocument {
            asset: GltfAsset::default(),
            scene: None,
            scenes: Vec::new(),
            nodes: Vec::new(),
            meshes: Vec::new(),
            accessors: vec![accessor],
            buffer_views: vec![GltfBufferView {
                buffer: 0,
                byte_offset: 0,
                byte_length: binary.len(),
                byte_stride: None,
            }],
            buffers: vec![GltfBuffer {
                byte_length: binary.len(),
                uri: None,
            }],
            materials: Vec::new(),
            textures: Vec::new(),
            skins: Vec::new(),
            animations: Vec::new(),
        };
        LoadedModel { document, binary }
    }

    fn accessor(
        component_type: ComponentType,
        accessor_type: AccessorType,
        count: usize,
        byte_offset: usize,
    ) -> GltfAccessor {
        GltfAccessor {
            buffer_view: Some(0),
            byte_offset,
            component_type,
            normalized: false,
            count,
            accessor_type,
            min: Vec::new(),
            max: Vec::new(),
        }
    }

    #[test]
    fn rejects_an_accessor_larger_than_its_buffer_view() {
        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":8}"#,
            r#"{"byteLength":8}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 8]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "accessors", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn rejects_a_buffer_view_larger_than_its_buffer() {
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":4,"byteLength":8}"#,
            r#"{"byteLength":8}"#,
        );
        assert!(load_gltf_from_bytes(&json, vec![0; 8]).is_err());
    }

    #[test]
    fn buffer_zero_is_bounded_by_the_binary_payload_not_the_declaration() {
        // Understated declaration (real exporters do this): the supplied BIN
        // bytes are the real bound, so a view reaching into them loads.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":3,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":12}"#,
            r#"{"byteLength":8}"#,
        );
        let model = load_gltf_from_bytes(&json, vec![1; 16]).expect("BIN bytes bound buffer 0");
        assert_eq!(model.binary.len(), 16);

        // Overstated declaration: a view past the supplied bytes is a typed
        // error, not a load whose accessor can only return None.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":4,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":50,"byteLength":4}"#,
            r#"{"byteLength":100}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![1; 8]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn rejects_a_buffer_view_with_an_out_of_range_buffer_index() {
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
            r#"{"buffer":7,"byteLength":1}"#,
            r#"{"byteLength":1}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 1]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews.buffer", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn hostile_accessor_count_is_a_typed_error_not_a_panic() {
        // 1e300 used to saturate to usize::MAX, and `count * components * size`
        // then overflowed (panic in debug, wrap in release).
        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":1e300,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteLength":4}"#,
            r#"{"byteLength":4}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 4]).unwrap_err();
        assert!(matches!(err, LoadError::MissingMember { member: "count", .. }), "{err:?}");
    }

    #[test]
    fn accessor_byte_ranges_use_checked_arithmetic() {
        // A hand-built document can carry an offset no JSON number reaches;
        // `start + length` used to overflow and panic.
        let model = single_accessor_model(
            accessor(ComponentType::UnsignedByte, AccessorType::Scalar, 1, usize::MAX),
            vec![1, 2, 3, 4],
        );
        assert_eq!(model.accessor_bytes(0), None);
        assert_eq!(model.accessor_f32(0), None);
    }

    #[test]
    fn accessors_into_external_buffers_are_not_served_from_the_binary_chunk() {
        let mut model = single_accessor_model(
            accessor(ComponentType::UnsignedByte, AccessorType::Scalar, 1, 0),
            vec![1, 2, 3, 4],
        );
        assert_eq!(model.accessor_bytes(0), Some(&[1u8][..]));
        model.document.buffer_views[0].buffer = 1;
        assert_eq!(model.accessor_bytes(0), None);
    }

    #[test]
    fn truncated_index_accessors_return_none_instead_of_partial_data() {
        let model = single_accessor_model(
            accessor(ComponentType::UnsignedShort, AccessorType::Scalar, 3, 0),
            vec![0, 0, 1, 0], // only two of the three u16 elements
        );
        assert_eq!(model.accessor_u32(0), None);
        assert_eq!(model.accessor_joints(0), None);
    }

    #[test]
    fn error_messages_truncate_hostile_names() {
        let version = format!("1.{}", "9".repeat(10_000));
        let json = format!(r#"{{"asset":{{"version":"{version}"}}}}"#);
        let err = load_gltf_from_bytes(&json, Vec::new()).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("glTF version"), "{message}");
        assert!(message.len() < 200, "error message leaked {} bytes", message.len());
    }
}
