//! Parses glTF 2.0 documents (both the `.gltf` JSON form and the binary `.glb`
//! container) into [`GltfDocument`], and reads typed data out of the binary
//! bufferViews.
//!
//! Supported layouts: tightly packed accessors, interleaved accessors that
//! declare `bufferView.byteStride` (element `i` is read at
//! `byteOffset + i * byteStride`, with matrix columns padded to 4 bytes), and
//! accessors into buffer 0, which is backed by the supplied binary payload.
//!
//! Not supported, by design:
//! - External buffers (`uri` on a buffer): the URI is never fetched. Only the
//!   supplied binary payload is decoded, as buffer 0; an accessor into any
//!   other buffer returns `None`.
//! - Sparse accessors (`sparse`): the substitution is not implemented, so a
//!   document that declares one is rejected with [`LoadError::Unsupported`].
//!   Decoding it as dense would not be a graceful degradation: the base data of
//!   a sparse accessor is all zeros where the sparse indices put nothing, so a
//!   sparse POSITION accessor would load as a collapsed mesh instead of failing.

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
///
/// `binary` is the backing store for buffer 0 (whether or not that buffer
/// declares a `uri`): callers that resolved an external buffer themselves pass
/// its bytes here. Views into any other buffer are never decoded.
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
        for (i, b) in items.iter().enumerate() {
            buffers.push(GltfBuffer {
                byte_length: optional_usize(b, "byteLength", "buffers.byteLength", i)?,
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
                byte_offset: optional_usize(v, "byteOffset", "bufferViews.byteOffset", i)?,
                byte_length: v
                    .get("byteLength")
                    .and_then(JsonValue::as_usize)
                    .ok_or(LoadError::MissingMember { member: "byteLength", index: i })?,
                byte_stride: optional_usize_member(
                    v,
                    "byteStride",
                    "bufferViews.byteStride",
                    i,
                )?,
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

            // Sparse substitution is not implemented, and decoding it as dense is
            // not a safe fallback: where the sparse indices put nothing the base
            // data is zeros, so a sparse POSITION accessor would load as a mesh
            // collapsed onto the origin. Fail loudly instead of rendering that.
            if a.get_object("sparse").is_some() {
                return Err(LoadError::Unsupported(format!(
                    "sparse accessor {i}: substitution is not implemented"
                )));
            }

            accessors.push(GltfAccessor {
                buffer_view: a.get("bufferView").and_then(JsonValue::as_usize),
                byte_offset: optional_usize(a, "byteOffset", "accessors.byteOffset", i)?,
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
                extras: GltfMaterialExtras::from_json(m.get("extras")),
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

                    // Only triangle lists are decoded. Every consumer builds
                    // triangles from the index buffer in threes, so a strip, fan,
                    // line or point primitive would be drawn from unrelated
                    // corners: the asset loads, the counts are plausible, and the
                    // geometry is wrong. Reject the mode instead.
                    let mode = p.get("mode").and_then(JsonValue::as_u32).unwrap_or(4);
                    if mode != 4 {
                        return Err(LoadError::InvalidValue {
                            member: "primitives.mode",
                            index: i,
                            reason: format!("mode {mode} is not a triangle list (4)"),
                        });
                    }

                    primitives.push(GltfPrimitive {
                        attributes: attrs,
                        indices: p.get("indices").and_then(JsonValue::as_usize),
                        material: p.get("material").and_then(JsonValue::as_usize),
                        mode,
                    });
                }
            }
            meshes.push(GltfMesh {
                name: m.get_str("name").map(|s| s.to_string()),
                primitives,
                target_names: morph_target_names(m),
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

    // Buffer 0 is the supplied binary payload, so the returned document must
    // describe that payload: exporters routinely understate `byteLength`
    // (Mixamo declares 1,892,964 for a 1,977,764-byte chunk), and every view
    // was validated against the payload, not the declaration.
    if let Some(buffer) = buffers.first_mut() {
        buffer.byte_length = binary.len();
    }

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

/// Morph-target names a mesh authors, in target order.
///
/// glTF 2.0 defines no core member for these names. The specification's
/// morph-target implementation note documents the `mesh.extras.targetNames`
/// convention (an array of strings, one per primitive target), which is what
/// most tools export; some exporters put the same array on each primitive, so
/// that is the fallback when the mesh authors none. Entries are kept
/// positional: a non-string entry becomes an empty name instead of shifting
/// the entries after it onto the wrong targets.
fn morph_target_names(mesh: &JsonValue) -> Vec<String> {
    fn read(owner: &JsonValue) -> Option<Vec<String>> {
        let names = owner.get_object("extras")?.get_array("targetNames")?;
        Some(
            names
                .iter()
                .map(|name| name.as_str().unwrap_or_default().to_string())
                .collect(),
        )
    }

    if let Some(names) = read(mesh) {
        if !names.is_empty() {
            return names;
        }
    }
    if let Some(primitives) = mesh.get_array("primitives") {
        for primitive in primitives {
            if let Some(names) = read(primitive) {
                if !names.is_empty() {
                    return names;
                }
            }
        }
    }
    Vec::new()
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

/// Reads an optional non-negative integer member, defaulting to `0` only when
/// the member is absent.
///
/// glTF makes these members optional, but a member that is *present* and not a
/// non-negative integer is a document error: silently defaulting it to zero
/// would make the loader read from offset 0 while the document says something
/// else, with no signal to the caller.
fn optional_usize(
    value: &JsonValue,
    key: &str,
    member: &'static str,
    index: usize,
) -> Result<usize, LoadError> {
    match value.get(key) {
        None => Ok(0),
        Some(raw) => raw.as_usize().ok_or_else(|| LoadError::InvalidValue {
            member,
            index,
            reason: format!("expected a non-negative integer, found {}", json_kind(raw)),
        }),
    }
}

/// Like [`optional_usize`], but keeps the member optional.
fn optional_usize_member(
    value: &JsonValue,
    key: &str,
    member: &'static str,
    index: usize,
) -> Result<Option<usize>, LoadError> {
    match value.get(key) {
        None => Ok(None),
        Some(raw) => raw
            .as_usize()
            .map(Some)
            .ok_or_else(|| LoadError::InvalidValue {
                member,
                index,
                reason: format!("expected a non-negative integer, found {}", json_kind(raw)),
            }),
    }
}

/// Short, bounded description of a JSON value for error messages.
fn json_kind(value: &JsonValue) -> &'static str {
    match value {
        JsonValue::Null => "null",
        JsonValue::Bool(_) => "a boolean",
        JsonValue::Number(_) => "a number that is not a non-negative integer",
        JsonValue::String(_) => "a string",
        JsonValue::Array(_) => "an array",
        JsonValue::Object(_) => "an object",
    }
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
    for (i, buffer) in buffers.iter().enumerate() {
        // glTF requires every buffer except the GLB BIN chunk (buffer 0) to be
        // external, i.e. to carry a `uri`. This loader never fetches uris, so an
        // uri-less buffer `n != 0` could load and then never decode - reject it
        // now instead of returning a model whose accessors are permanently
        // `None`.
        if i != 0 && buffer.uri.is_none() {
            return Err(LoadError::InvalidValue {
                member: "buffers.uri",
                index: i,
                reason: "a buffer other than buffer 0 requires a uri".to_string(),
            });
        }
    }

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
        // Buffer 0 is backed by the supplied binary payload: the BIN chunk for
        // a GLB, or whatever the caller resolved for a `.gltf`. That payload
        // is the only readable data, and real exporters understate
        // `byteLength` (Mixamo declares 1,892,964 for a 1,977,764-byte chunk),
        // so the declaration bounds nothing in either direction. Overstated
        // lengths are rejected too: a layout the decoder can only return
        // `None` for is a silent degradation, not a valid load. External
        // buffers (index != 0) have no payload here, so their declaration
        // stands on its own.
        let available = if view.buffer == 0 {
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
            // An interleaved view spaces elements `byteStride` apart, so only
            // the last element's bytes have to fit after `(count - 1)` strides
            // - not `count` contiguous elements. The spec's other stride rules
            // (multiple of 4, at most 252) are authoring constraints, not
            // decoding ones; only overlap and partial components are rejected.
            let span = match view.byte_stride {
                None => length,
                Some(stride) => {
                    let element_size =
                        accessor.checked_element_size().ok_or(LoadError::InvalidValue {
                            member: "accessors.count",
                            index: i,
                            reason: "element size overflows usize".to_string(),
                        })?;
                    let component_size = accessor.component_type.size_in_bytes();
                    if stride < element_size {
                        return Err(LoadError::InvalidValue {
                            member: "bufferViews.byteStride",
                            index: view_index,
                            reason: format!(
                                "byteStride {} is smaller than accessor {}'s element size {}",
                                stride, i, element_size
                            ),
                        });
                    }
                    if stride % component_size != 0 {
                        return Err(LoadError::InvalidValue {
                            member: "bufferViews.byteStride",
                            index: view_index,
                            reason: format!(
                                "byteStride {} is not a multiple of accessor {}'s component size {}",
                                stride, i, component_size
                            ),
                        });
                    }
                    accessor.checked_span(Some(stride)).ok_or(LoadError::InvalidValue {
                        member: "accessors.byteOffset",
                        index: i,
                        reason: "byteOffset + interleaved span overflows usize".to_string(),
                    })?
                }
            };
            let end = accessor
                .byte_offset
                .checked_add(span)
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

/// One accessor's element layout inside the binary payload.
///
/// Resolves glTF's layout knobs into per-component byte offsets: the
/// bufferView/accessor offsets, an optional interleaved `byteStride`, and the
/// 4-byte column padding of matrix elements.
struct AccessorLayout<'a> {
    bytes: &'a [u8],
    /// Byte offset of the first element from the start of `bytes`.
    start: usize,
    /// Number of elements.
    count: usize,
    /// Components in one element (VEC3 → 3, MAT4 → 16).
    components_per_element: usize,
    /// Components in one column (matrices are column-major).
    rows: usize,
    /// Byte size of one component.
    component_size: usize,
    /// Byte size of one whole element, column padding included.
    element_size: usize,
    /// Byte distance between consecutive elements (at least `element_size`).
    stride: usize,
    /// Byte distance between consecutive columns inside one element.
    column_stride: usize,
}

impl AccessorLayout<'_> {
    /// Byte offset of scalar component `component`, counted element-major
    /// across the whole accessor.
    fn component_offset(&self, component: usize) -> Option<usize> {
        if self.components_per_element == 0 {
            return None;
        }
        let element = component / self.components_per_element;
        let within = component % self.components_per_element;
        let column = within / self.rows;
        let row = within % self.rows;
        let offset = element
            .checked_mul(self.stride)?
            .checked_add(column.checked_mul(self.column_stride)?)?
            .checked_add(row.checked_mul(self.component_size)?)?;
        self.start.checked_add(offset)
    }
}

impl LoadedModel {
    /// Morph-target names authored for mesh `mesh`, in target order.
    ///
    /// An unknown mesh, or a document that authored no names, yields an empty
    /// slice. The list may be shorter than the mesh's morph-target count; use
    /// [`LoadedModel::morph_target_name`] for the per-target policy.
    pub fn morph_target_names(&self, mesh: usize) -> &[String] {
        self.document
            .meshes
            .get(mesh)
            .map(|mesh| mesh.target_names.as_slice())
            .unwrap_or(&[])
    }

    /// The usable authored name of morph target `target` of mesh `mesh`.
    ///
    /// `None` when the mesh is out of range or the authored list does not
    /// provide an unambiguous name; the caller keeps its ordinal fallback.
    /// The policy (short list, empty entry, repeated name) is documented on
    /// [`GltfMesh::target_name`].
    pub fn morph_target_name(&self, mesh: usize, target: usize) -> Option<&str> {
        self.document.meshes.get(mesh)?.target_name(target)
    }

    /// Resolves accessor `index` into a decodable element layout, or `None`
    /// when it cannot be read: no bufferView, a view into a buffer other than
    /// 0 (never fetched), an invalid stride, or an overflowing offset.
    fn accessor_layout(&self, index: usize) -> Option<AccessorLayout<'_>> {
        let accessor = self.document.accessors.get(index)?;
        let view = self.document.buffer_views.get(accessor.buffer_view?)?;
        // `binary` is the GLB BIN chunk, i.e. buffer 0. Views into any other
        // buffer are external files this loader never fetches.
        if view.buffer != 0 {
            return None;
        }
        let (rows, column_stride) = accessor.checked_column_layout()?;
        let element_size = accessor.checked_element_size()?;
        let stride = view.byte_stride.unwrap_or(element_size);
        // Overlapping elements, or a stride that is not a whole number of
        // components, is not a layout this decoder will guess at.
        if stride < element_size || stride % accessor.component_type.size_in_bytes() != 0 {
            return None;
        }
        let start = view.byte_offset.checked_add(accessor.byte_offset)?;
        Some(AccessorLayout {
            bytes: self.binary.as_slice(),
            start,
            count: accessor.count,
            components_per_element: accessor.accessor_type.component_count(),
            rows,
            component_size: accessor.component_type.size_in_bytes(),
            element_size,
            stride,
            column_stride,
        })
    }
    /// Reads raw bytes for accessor `index`, honouring its bufferView offset
    /// and its own byteOffset.
    ///
    /// Returns `None` for an interleaved accessor: its elements are not
    /// contiguous, so no single slice represents them - use the typed
    /// readers, which deinterleave. Also `None` for an accessor into a buffer
    /// other than 0 (external buffers are never fetched).
    pub fn accessor_bytes(&self, index: usize) -> Option<&[u8]> {
        let layout = self.accessor_layout(index)?;
        // Interleaved elements are not one contiguous slice - except a single
        // element, whose stride never applies.
        if layout.count > 1 && layout.stride != layout.element_size {
            return None;
        }
        let length = layout.count.checked_mul(layout.element_size)?;
        let end = layout.start.checked_add(length)?;
        layout.bytes.get(layout.start..end)
    }

    /// Decodes accessor `index` into `f32` components.
    ///
    /// Integer component types are converted to floats. `normalized` accessors
    /// are scaled into the unit range, which is what the glTF spec demands for
    /// `POSITION`, `NORMAL` and `JOINTS_0` data.
    pub fn accessor_f32(&self, index: usize) -> Option<Vec<f32>> {
        let accessor = self.document.accessors.get(index)?;
        let layout = self.accessor_layout(index)?;
        let components = accessor.checked_total_components()?;
        // Reserve at most what the backing bytes can actually supply: a
        // hostile `count` must not pre-allocate gigabytes.
        let mut out = Vec::with_capacity(components.min(layout.bytes.len()));

        for c in 0..components {
            let at = layout.component_offset(c)?;
            let value = match accessor.component_type {
                ComponentType::Float => read_f32(layout.bytes, at)?,
                ComponentType::UnsignedByte => {
                    let divisor = if accessor.normalized { 255.0 } else { 1.0 };
                    *layout.bytes.get(at)? as f32 / divisor
                }
                ComponentType::Byte => {
                    let divisor = if accessor.normalized { 127.0 } else { 1.0 };
                    (*layout.bytes.get(at)? as i8) as f32 / divisor
                }
                ComponentType::UnsignedShort => {
                    let divisor = if accessor.normalized { 65535.0 } else { 1.0 };
                    read_u16(layout.bytes, at)? as f32 / divisor
                }
                ComponentType::Short => {
                    let divisor = if accessor.normalized { 32767.0 } else { 1.0 };
                    (read_u16(layout.bytes, at)? as i16) as f32 / divisor
                }
                ComponentType::UnsignedInt => read_u32(layout.bytes, at)? as f32,
            };
            out.push(value);
        }
        Some(out)
    }

    /// Decodes accessor `index` as `u32` indices.
    ///
    /// Returns `None` if the accessor is not an unsigned integer type or if
    /// the backing bytes are truncated (no partial index list).
    pub fn accessor_u32(&self, index: usize) -> Option<Vec<u32>> {
        let accessor = self.document.accessors.get(index)?;
        let layout = self.accessor_layout(index)?;
        match accessor.component_type {
            ComponentType::UnsignedByte
            | ComponentType::UnsignedShort
            | ComponentType::UnsignedInt => {}
            _ => return None,
        }
        let count = accessor.count;
        let mut out = Vec::with_capacity(count.min(layout.bytes.len()));
        for c in 0..count {
            let at = layout.component_offset(c)?;
            out.push(match accessor.component_type {
                ComponentType::UnsignedByte => *layout.bytes.get(at)? as u32,
                ComponentType::UnsignedShort => read_u16(layout.bytes, at)? as u32,
                ComponentType::UnsignedInt => read_u32(layout.bytes, at)?,
                _ => return None,
            });
        }
        Some(out)
    }

    /// Decodes accessor `index` as `u16` joint indices.
    ///
    /// Returns `None` if the accessor is not an unsigned integer type or if
    /// the backing bytes are truncated.
    pub fn accessor_joints(&self, index: usize) -> Option<Vec<u16>> {
        let accessor = self.document.accessors.get(index)?;
        let layout = self.accessor_layout(index)?;
        let total = accessor.checked_total_components()?;
        let mut out = Vec::with_capacity(total.min(layout.bytes.len()));

        match accessor.component_type {
            ComponentType::UnsignedByte => {
                for c in 0..total {
                    out.push(*layout.bytes.get(layout.component_offset(c)?)? as u16);
                }
            }
            ComponentType::UnsignedShort => {
                for c in 0..total {
                    out.push(read_u16(layout.bytes, layout.component_offset(c)?)?);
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
    fn buffer_zero_is_bounded_by_the_supplied_bytes_even_with_a_uri() {
        // A `.gltf` external buffer 0: the caller resolved it and supplied the
        // bytes, so the payload is the bound - the uri is never fetched.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":3,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":12}"#,
            r#"{"byteLength":8,"uri":"data.bin"}"#,
        );
        let model = load_gltf_from_bytes(&json, vec![7; 16]).expect("supplied bytes bound buffer 0");
        assert_eq!(model.accessor_bytes(0), Some(&[7u8, 7, 7][..]));

        // A view past the supplied bytes is still a typed error when the
        // declaration claims more.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":4,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":50,"byteLength":4}"#,
            r#"{"byteLength":100,"uri":"data.bin"}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![1; 8]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn a_second_uri_less_buffer_is_rejected_at_load() {
        // glTF requires every buffer beyond the GLB BIN chunk (buffer 0) to
        // carry a uri. This loader never fetches uris, so such a buffer would
        // load and then never decode; reject it instead of returning a model
        // whose accessors are permanently `None`.
        let json = r#"{"asset":{"version":"2.0"},
            "buffers":[{"byteLength":4},{"byteLength":4}],
            "bufferViews":[{"buffer":1,"byteLength":4}],
            "accessors":[{"bufferView":0,"componentType":5121,"count":4,"type":"SCALAR"}]}"#;
        let err = load_gltf_from_bytes(json, vec![0; 4]).unwrap_err();
        assert!(
            matches!(
                err,
                LoadError::InvalidValue { member: "buffers.uri", index: 1, .. }
            ),
            "{err:?}"
        );

        // The same document with a uri on the external buffer is accepted
        // (the uri itself is still never fetched).
        let json = r#"{"asset":{"version":"2.0"},
            "buffers":[{"byteLength":4},{"byteLength":4,"uri":"second.bin"}],
            "bufferViews":[{"buffer":1,"byteLength":4}],
            "accessors":[{"bufferView":0,"componentType":5121,"count":4,"type":"SCALAR"}]}"#;
        assert!(load_gltf_from_bytes(json, vec![0; 4]).is_ok());
    }

    #[test]
    fn the_loaded_document_reports_the_payload_length_for_buffer_zero() {
        // The declaration (8) is understated; the returned document must
        // describe the payload it actually indexes into.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":3,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":12}"#,
            r#"{"byteLength":8}"#,
        );
        let model = load_gltf_from_bytes(&json, vec![1; 16]).expect("payload bounds buffer 0");
        assert_eq!(model.document.buffers[0].byte_length, 16);
        assert_eq!(model.document.buffers[0].byte_length, model.binary.len());
    }

    /// A one-material document whose material may carry an `extras` object.
    fn material_document(extras: &str) -> String {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"buffers":[],"materials":[{{"name":"skin","doubleSided":true{extras}}}]}}"#
        )
    }

    #[test]
    fn material_extras_author_detail_scale_and_wrinkle_strength() {
        // Roadmap item 23 L7: the renderer already consumes these two named
        // material properties; this is the asset-side authoring path.
        let json = material_document(r#","extras":{"detail_scale":[4,2],"wrinkle_strength":0.25}"#);
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("materials parse");
        let material = &model.document.materials[0];
        assert_eq!(material.extras.detail_scale, Some([4.0, 2.0]));
        assert_eq!(material.extras.wrinkle_strength, Some(0.25));
        // The rest of the material still parses as before.
        assert_eq!(material.name.as_deref(), Some("skin"));
        assert!(material.double_sided);

        // A single number is a uniform factor on both axes, matching the
        // renderer's scalar-to-Vec2 property coercion.
        let json = material_document(r#","extras":{"detail_scale":3}"#);
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("scalar detail_scale parses");
        assert_eq!(model.document.materials[0].extras.detail_scale, Some([3.0, 3.0]));
    }

    #[test]
    fn material_without_extras_authors_nothing() {
        // No extras: the renderer's own defaults must apply unchanged, so
        // nothing may be fabricated here.
        let model = load_gltf_from_bytes(&material_document(""), Vec::new()).expect("materials parse");
        let extras = model.document.materials[0].extras;
        assert_eq!(extras, GltfMaterialExtras::default());
        assert!(extras.detail_scale.is_none());
        assert!(extras.wrinkle_strength.is_none());
    }

    #[test]
    fn material_extras_author_nothing_from_hostile_values() {
        // Out of `f32` range, wrong shape, wrong type and null all author
        // nothing rather than a poisoned or invented factor.
        for extras in [
            r#","extras":{"detail_scale":[1e40,2],"wrinkle_strength":1e40}"#,
            r#","extras":{"detail_scale":[1,2,3],"wrinkle_strength":"0.5"}"#,
            r#","extras":{"detail_scale":"big","wrinkle_strength":null}"#,
            r#","extras":{"detail_scale":null}"#,
            r#","extras":[]"#,
        ] {
            let model = load_gltf_from_bytes(&material_document(extras), Vec::new())
                .expect("hostile extras still load");
            let parsed = model.document.materials[0].extras;
            assert!(
                parsed.detail_scale.is_none(),
                "detail_scale authored from {extras}: {:?}",
                parsed.detail_scale
            );
            assert!(
                parsed.wrinkle_strength.is_none(),
                "wrinkle_strength authored from {extras}: {:?}",
                parsed.wrinkle_strength
            );
        }
    }

    /// One-mesh document; each argument is a raw JSON member fragment
    /// (starting with a comma) spliced into the mesh or its first primitive.
    fn mesh_document(mesh_extras: &str, primitive_extras: &str) -> String {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}{primitive_extras}}}]{mesh_extras}}}]}}"#
        )
    }

    #[test]
    fn mesh_extras_target_names_are_retained() {
        // The glTF 2.0 morph-target note documents `mesh.extras.targetNames`.
        let json = mesh_document(
            r#","extras":{"targetNames":["FACIAL_JawOpen","FACIAL_Viseme_AA"]}"#,
            "",
        );
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("mesh names parse");
        assert_eq!(
            model
                .morph_target_names(0)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["FACIAL_JawOpen", "FACIAL_Viseme_AA"]
        );
        assert_eq!(model.morph_target_name(0, 0), Some("FACIAL_JawOpen"));
        assert_eq!(model.morph_target_name(0, 1), Some("FACIAL_Viseme_AA"));
        // Short list: past the end is None, so the caller keeps its ordinal.
        assert_eq!(model.morph_target_name(0, 2), None);
        // Unknown mesh: no names at all.
        assert!(model.morph_target_names(9).is_empty());
        assert_eq!(model.morph_target_name(9, 0), None);
    }

    #[test]
    fn primitive_target_names_are_the_fallback_and_mesh_names_win() {
        let primitive = r#","extras":{"targetNames":["from_primitive"]}"#;
        let json = mesh_document("", primitive);
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("primitive names parse");
        assert_eq!(model.morph_target_name(0, 0), Some("from_primitive"));

        // A non-empty mesh-level list wins over the primitive's ...
        let json = mesh_document(r#","extras":{"targetNames":["from_mesh"]}"#, primitive);
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("mesh names win");
        assert_eq!(model.morph_target_name(0, 0), Some("from_mesh"));

        // ... and an empty one falls back instead of hiding the names.
        let json = mesh_document(r#","extras":{"targetNames":[]}"#, primitive);
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("empty mesh list falls back");
        assert_eq!(model.morph_target_name(0, 0), Some("from_primitive"));
    }

    #[test]
    fn target_names_keep_positions_and_ignore_hostile_shapes() {
        // A non-string entry keeps its slot: target 2 is still `C`.
        let json = mesh_document(r#","extras":{"targetNames":["A",5,"C"]}"#, "");
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("mixed entries parse");
        assert_eq!(
            model
                .morph_target_names(0)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["A", "", "C"]
        );
        assert_eq!(model.morph_target_name(0, 1), None);
        assert_eq!(model.morph_target_name(0, 2), Some("C"));

        // Duplicates: the first target keeps the name, the second falls back.
        let json = mesh_document(r#","extras":{"targetNames":["A","A"]}"#, "");
        let model = load_gltf_from_bytes(&json, Vec::new()).expect("duplicates parse");
        assert_eq!(model.morph_target_name(0, 0), Some("A"));
        assert_eq!(model.morph_target_name(0, 1), None);

        // Malformed extras author nothing but never fail the load.
        for extras in [
            r#","extras":[]"#,
            r#","extras":{"targetNames":"A"}"#,
            r#","extras":{"targetNames":null}"#,
            r#","extras":{}"#,
        ] {
            let json = mesh_document(extras, "");
            let model = load_gltf_from_bytes(&json, Vec::new()).expect("hostile extras still load");
            assert!(model.morph_target_names(0).is_empty(), "{extras}");
        }
    }

    #[test]
    fn buffer_zero_views_may_end_exactly_at_the_binary_payload() {
        // The Mixamo shape: the last view ends exactly at the BIN length.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":12,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":4,"byteLength":12}"#,
            r#"{"byteLength":8}"#,
        );
        let model = load_gltf_from_bytes(&json, vec![5; 16]).expect("end == binary_len loads");
        assert_eq!(model.accessor_bytes(0), Some(&[5u8; 12][..]));

        // One byte past the payload is rejected.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":12,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":5,"byteLength":12}"#,
            r#"{"byteLength":8}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![5; 16]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn buffer_zero_tail_reads_through_an_accessor_reach_the_payload_end() {
        // Declared 8, payload 16: the view starts at the declared end and runs
        // into bytes only the payload supplies. The accessor must read them,
        // not stop at the declaration.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":8,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":8,"byteLength":8}"#,
            r#"{"byteLength":8}"#,
        );
        let model = load_gltf_from_bytes(&json, vec![9; 16]).expect("tail view loads");
        assert_eq!(model.accessor_bytes(0), Some(&[9u8; 8][..]));
        assert_eq!(model.accessor_f32(0), Some(vec![9.0; 8]));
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
    fn present_but_invalid_numeric_members_are_typed_errors_instead_of_zero() {
        // A present-but-invalid byteOffset used to silently become 0, so the
        // accessor read from the start of the view with no signal at all.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteOffset":-1,"byteLength":1}"#,
            r#"{"byteLength":1}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 1]).unwrap_err();
        assert!(
            matches!(
                err,
                LoadError::InvalidValue {
                    member: "bufferViews.byteOffset",
                    ..
                }
            ),
            "{err:?}"
        );

        // Same for an accessor offset: 1.5 is not an integer.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR","byteOffset":1.5}"#,
            r#"{"buffer":0,"byteLength":1}"#,
            r#"{"byteLength":1}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 1]).unwrap_err();
        assert!(
            matches!(
                err,
                LoadError::InvalidValue {
                    member: "accessors.byteOffset",
                    ..
                }
            ),
            "{err:?}"
        );

        // A buffer length that is not a number must not read as "zero bytes".
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteLength":1}"#,
            r#"{"byteLength":"one"}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 1]).unwrap_err();
        assert!(
            matches!(
                err,
                LoadError::InvalidValue {
                    member: "buffers.byteLength",
                    ..
                }
            ),
            "{err:?}"
        );

        // An invalid byteStride used to be dropped, i.e. decoded as tightly
        // packed, silently reinterpreting interleaved data.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":2,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteLength":2,"byteStride":2.5}"#,
            r#"{"byteLength":2}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 2]).unwrap_err();
        assert!(
            matches!(
                err,
                LoadError::InvalidValue {
                    member: "bufferViews.byteStride",
                    ..
                }
            ),
            "{err:?}"
        );

        // Absent members still default: glTF marks them optional.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
            r#"{"buffer":0,"byteLength":1}"#,
            r#"{"byteLength":1}"#,
        );
        assert!(load_gltf_from_bytes(&json, vec![0; 1]).is_ok());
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
    fn interleaved_accessors_decode_with_their_byte_stride() {
        // Two VEC3 f32 positions interleaved with a normal at a 32-byte stride.
        let mut binary = vec![0u8; 64];
        let elements: [[f32; 6]; 2] = [
            [1.0, 2.0, 3.0, 9.0, 9.0, 9.0],
            [4.0, 5.0, 6.0, 9.0, 9.0, 9.0],
        ];
        for (element, values) in elements.iter().enumerate() {
            for (c, value) in values.iter().enumerate() {
                let at = element * 32 + c * 4;
                binary[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 2, 0),
            binary,
        );
        model.document.buffer_views[0].byte_stride = Some(32);

        assert_eq!(model.accessor_f32(0), Some(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]));
        // Interleaved elements are not one contiguous slice.
        assert_eq!(model.accessor_bytes(0), None);
    }

    #[test]
    fn a_single_interleaved_element_is_still_one_contiguous_slice() {
        // One element: there is no second element for the stride to separate,
        // so the bytes are contiguous even though byteStride != element size.
        let binary: Vec<u8> = (0..32).collect();
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 1, 8),
            binary,
        );
        model.document.buffer_views[0].byte_stride = Some(32);
        let expected: Vec<u8> = (8u8..20).collect();
        assert_eq!(model.accessor_bytes(0), Some(expected.as_slice()));
    }

    #[test]
    fn interleaved_accessors_honour_their_byte_offset() {
        // POSITION at offset 8 inside each 32-byte element.
        let mut binary = vec![0u8; 64];
        let positions: [[f32; 3]; 2] = [[10.0, 11.0, 12.0], [13.0, 14.0, 15.0]];
        for (element, position) in positions.iter().enumerate() {
            for (c, value) in position.iter().enumerate() {
                let at = element * 32 + 8 + c * 4;
                binary[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 2, 8),
            binary,
        );
        model.document.buffer_views[0].byte_stride = Some(32);
        assert_eq!(
            model.accessor_f32(0),
            Some(vec![10.0, 11.0, 12.0, 13.0, 14.0, 15.0])
        );
    }

    #[test]
    fn two_accessors_can_share_one_interleaved_view() {
        // One 32-byte element: position (12), normal (12), 8 bytes of padding.
        let mut binary = vec![0u8; 64];
        let positions: [[f32; 3]; 2] = [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]];
        let normals: [[f32; 3]; 2] = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for element in 0..2 {
            for (c, value) in positions[element].iter().enumerate() {
                let at = element * 32 + c * 4;
                binary[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            for (c, value) in normals[element].iter().enumerate() {
                let at = element * 32 + 12 + c * 4;
                binary[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 2, 0),
            binary,
        );
        model.document.buffer_views[0].byte_stride = Some(32);
        model
            .document
            .accessors
            .push(accessor(ComponentType::Float, AccessorType::Vec3, 2, 12));

        assert_eq!(model.accessor_f32(0), Some(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]));
        assert_eq!(model.accessor_f32(1), Some(vec![0.0, 1.0, 0.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn interleaved_joint_accessors_decode_with_their_byte_stride() {
        // JOINTS_0 VEC4 u16 interleaved with 8 bytes of weights (stride 16).
        let mut binary = vec![0u8; 32];
        let elements: [[u16; 4]; 2] = [[0, 1, 2, 3], [4, 5, 6, 7]];
        for (element, joints) in elements.iter().enumerate() {
            for (c, joint) in joints.iter().enumerate() {
                let at = element * 16 + c * 2;
                binary[at..at + 2].copy_from_slice(&joint.to_le_bytes());
            }
        }
        let mut model = single_accessor_model(
            accessor(ComponentType::UnsignedShort, AccessorType::Vec4, 2, 0),
            binary,
        );
        model.document.buffer_views[0].byte_stride = Some(16);
        assert_eq!(model.accessor_joints(0), Some(vec![0, 1, 2, 3, 4, 5, 6, 7]));
    }

    #[test]
    fn a_stride_equal_to_the_element_size_stays_contiguous() {
        let binary: Vec<u8> = (0..24).collect();
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 2, 0),
            binary.clone(),
        );
        model.document.buffer_views[0].byte_stride = Some(12);
        assert_eq!(model.accessor_bytes(0), Some(binary.as_slice()));
        assert_eq!(model.accessor_f32(0).map(|v| v.len()), Some(6));
    }

    #[test]
    fn truncated_interleaved_accessors_return_none_instead_of_partial_data() {
        // The second element starts at 32; its last component needs 40..44.
        let mut model = single_accessor_model(
            accessor(ComponentType::Float, AccessorType::Vec3, 2, 0),
            vec![0u8; 40],
        );
        model.document.buffer_views[0].byte_stride = Some(32);
        assert_eq!(model.accessor_f32(0), None);
    }

    #[test]
    fn matrix_accessors_decode_with_padded_columns() {
        // MAT3 u8: every column is 3 bytes padded to 4, so the padding bytes
        // must be skipped, not read as components.
        let binary = vec![1, 2, 3, 99, 5, 6, 7, 99, 9, 10, 11, 99];
        let model = single_accessor_model(
            accessor(ComponentType::UnsignedByte, AccessorType::Mat3, 1, 0),
            binary,
        );
        assert_eq!(
            model.accessor_f32(0),
            Some(vec![1.0, 2.0, 3.0, 5.0, 6.0, 7.0, 9.0, 10.0, 11.0])
        );
    }

    #[test]
    fn interleaved_accessor_footprint_is_validated_against_the_view() {
        // Two VEC3 f32 elements at stride 32 need 44 bytes, not the 24 a
        // contiguous read would.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":44,"byteStride":32}"#,
            r#"{"byteLength":44}"#,
        );
        assert!(load_gltf_from_bytes(&json, vec![0; 44]).is_ok());

        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteOffset":0,"byteLength":43,"byteStride":32}"#,
            r#"{"byteLength":43}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 43]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "accessors", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn byte_stride_smaller_than_an_element_is_rejected() {
        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteLength":32,"byteStride":8}"#,
            r#"{"byteLength":32}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 32]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews.byteStride", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn byte_stride_that_cannot_hold_whole_components_is_rejected() {
        // 14 >= the 12-byte VEC3 f32 element but not a multiple of 4.
        let json = document_with(
            r#"{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}"#,
            r#"{"buffer":0,"byteLength":32,"byteStride":14}"#,
            r#"{"byteLength":32}"#,
        );
        let err = load_gltf_from_bytes(&json, vec![0; 32]).unwrap_err();
        assert!(
            matches!(err, LoadError::InvalidValue { member: "bufferViews.byteStride", .. }),
            "{err:?}"
        );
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

    /// A sparse accessor used to be decoded as if it were dense. That is not a
    /// graceful degradation: where the sparse indices put nothing the base data
    /// is zeros, so a sparse `POSITION` accessor loaded as a collapsed mesh —
    /// every vertex at the origin — with no error anywhere.
    #[test]
    fn sparse_accessors_are_rejected_instead_of_decoded_as_dense() {
        let sparse = r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","sparse":{"count":1,"indices":{"bufferView":0,"componentType":5123},"values":{"bufferView":0}}}"#;
        let json = document_with(sparse, r#"{"buffer":0,"byteOffset":0,"byteLength":36}"#, r#"{"byteLength":36}"#);
        let err = load_gltf_from_bytes(&json, vec![0; 36]).expect_err("sparse is unsupported");
        assert!(
            matches!(err, LoadError::Unsupported(ref reason) if reason.contains("sparse accessor 0")),
            "{err:?}"
        );

        // A document that merely carries a null/absent `sparse` member is dense
        // and must keep loading.
        let dense = r#"{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","sparse":null}"#;
        let json = document_with(dense, r#"{"buffer":0,"byteOffset":0,"byteLength":36}"#, r#"{"byteLength":36}"#);
        assert!(
            load_gltf_from_bytes(&json, vec![0; 36]).is_ok(),
            "a null sparse member declares nothing"
        );
    }

    /// A `mode` other than 4 (triangle list) used to be parsed, stored and then
    /// ignored: every consumer stitches triangles from the index buffer in
    /// threes, so a strip, fan, line or point primitive was drawn from unrelated
    /// corners — geometry that loads cleanly, reports a plausible triangle
    /// count, and is wrong on screen.
    #[test]
    fn non_triangle_primitive_modes_are_rejected_at_load() {
        let document = |mode_clause: &str| {
            format!(
                concat!(
                    r#"{{"asset":{{"version":"2.0"}},"#,
                    r#""buffers":[{{"byteLength":36}}],"#,
                    r#""bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}}],"#,
                    r#""accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}}],"#,
                    r#""meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}}{mode_clause}}}]}}]"#,
                    "}}"
                ),
                mode_clause = mode_clause
            )
        };

        // No `mode` member means the default triangle list, and an explicit 4
        // must keep loading.
        assert!(
            load_gltf_from_bytes(&document(""), vec![0; 36]).is_ok(),
            "an omitted mode is a triangle list"
        );
        assert!(
            load_gltf_from_bytes(&document(r#","mode":4"#), vec![0; 36]).is_ok(),
            "mode 4 is a triangle list"
        );

        for mode in [0u32, 1, 2, 3, 5, 6] {
            let err = load_gltf_from_bytes(&document(&format!(r#","mode":{mode}"#)), vec![0; 36])
                .expect_err("only triangle lists decode");
            assert!(
                matches!(
                    err,
                    LoadError::InvalidValue {
                        member: "primitives.mode",
                        index: 0,
                        ..
                    }
                ),
                "mode {mode} must be a typed load error, got {err:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Deterministic hostile-input sweep (glb-loader-sweep)
    // -----------------------------------------------------------------------
    //
    // `load_glb` and `load_gltf_from_bytes` parse untrusted content: GLB chunk
    // lengths, JSON member values, accessor counts and strides are all
    // attacker-controlled. This is a normal `#[test]`, not a `cargo-fuzz`
    // target, following the RPF sweep in `rpf.rs`: the corpus is generated from
    // valid in-tree seeds with a fixed xorshift seed, so every failure is
    // reproducible byte for byte and no new dependency is needed.
    //
    // Per case the sweep asserts:
    // - no panic (caught and reported with the exact input),
    // - bounded allocation: peak heap use is a constant multiple of the input
    //   length, measured with the shared thread-local meter in
    //   `crate::test_alloc` (so parallel tests cannot pollute it),
    // - a stated budget: a 120 s whole-sweep watchdog (a hang fails instead of
    //   sticking the suite), the BIN copy is bounded by the input, and every
    //   accessor decoder pre-allocates at most the bytes it can actually read,
    // - typed errors: a rejection is always a `LoadError` variant with bounded
    //   text, never a panic or a silently truncated success.

    use std::any::Any;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::glb::{CHUNK_TYPE_BIN, CHUNK_TYPE_JSON, GLB_MAGIC};
    use crate::test_alloc::measure_peak;

    /// A document that reaches every parse branch: all top-level collections,
    /// interleaved and tight accessors, materials with extras, morph names,
    /// animation samplers/channels, and a view into an external buffer.
    const FULL_GLTF_JSON: &str = concat!(
        r#"{"asset":{"version":"2.0","generator":"sweep"},"#,
        r#""scene":0,"scenes":[{"nodes":[0,1]}],"#,
        r#""nodes":["#,
        r#"{"name":"root","children":[1],"translation":[0,1,2],"rotation":[0,0,0,1],"scale":[1,1,1]},"#,
        r#"{"name":"leaf","mesh":0,"skin":0,"camera":0,"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"#,
        r#""cameras":[{"type":"perspective"}],"#,
        r#""buffers":[{"byteLength":64},{"byteLength":4,"uri":"second.bin"}],"#,
        r#""bufferViews":["#,
        r#"{"buffer":0,"byteOffset":0,"byteLength":48},"#,
        r#"{"buffer":0,"byteOffset":48,"byteLength":80,"byteStride":16},"#,
        r#"{"buffer":0,"byteOffset":0,"byteLength":128},"#,
        r#"{"buffer":1,"byteOffset":0,"byteLength":4}],"#,
        r#""accessors":["#,
        r#"{"bufferView":0,"componentType":5126,"count":4,"type":"VEC3","min":[0,0,0],"max":[1,1,1]},"#,
        r#"{"bufferView":1,"componentType":5123,"count":4,"type":"VEC4"},"#,
        r#"{"bufferView":0,"componentType":5121,"count":12,"type":"SCALAR"},"#,
        r#"{"bufferView":2,"componentType":5126,"count":2,"type":"MAT4"},"#,
        r#"{"bufferView":0,"componentType":5125,"count":4,"type":"SCALAR"},"#,
        r#"{"bufferView":3,"componentType":5126,"count":1,"type":"SCALAR"}],"#,
        r#""materials":[{"name":"m","doubleSided":true,"baseColorFactor":[1,0,0,1],"#,
        r#""pbrMetallicRoughness":{"metallicFactor":0.5,"roughnessFactor":0.25,"baseColorTexture":{"index":0}},"#,
        r#""extras":{"detail_scale":[4,2],"wrinkle_strength":0.25}}],"#,
        r#""textures":[{"source":0,"name":"t"}],"#,
        r#""meshes":[{"name":"mesh","primitives":[{"attributes":{"POSITION":0,"NORMAL":0,"JOINTS_0":1,"WEIGHTS_0":0},"indices":4,"material":0,"mode":4,"extras":{"targetNames":["a","b"]}}],"extras":{"targetNames":["a","b"]}}],"#,
        r#""skins":[{"name":"skin","inverseBindMatrices":3,"joints":[1],"skeleton":1}],"#,
        r#""animations":[{"name":"anim","samplers":[{"input":2,"output":0,"interpolation":"LINEAR"}],"channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]"#,
        "}"
    );

    /// 128 deterministic bytes: enough for every accessor of the full seed.
    fn full_binary() -> Vec<u8> {
        (0..128u32).map(|i| (i.wrapping_mul(37) % 251) as u8).collect()
    }

    /// Statistics of one sweep run, printed by the test.
    #[derive(Default)]
    struct SweepStats {
        cases: usize,
        parsed: usize,
        rejected: usize,
        max_accessor_capacity: usize,
        max_peak: usize,
    }

    /// Peak heap bytes allowed for one load of an input of `len` bytes.
    ///
    /// The loader keeps the BIN copy (at most the input), the parsed JSON tree
    /// and the document built from it, so a valid document costs a small
    /// multiple of its text. Far below what an unchecked count-based
    /// preallocation would need: a few-byte count claiming 2^32 elements would
    /// ask for gigabytes.
    fn allocation_budget(len: usize) -> usize {
        4096 + 64 * len
    }

    /// Asserts one load's peak heap stayed under the budget derived from its
    /// own input length, and records it for the sweep report.
    fn check_peak(what: &str, input: &[u8], peak: usize, stats: &mut SweepStats) {
        stats.max_peak = stats.max_peak.max(peak);
        let budget = allocation_budget(input.len());
        assert!(
            peak <= budget,
            "{what} allocated {peak} bytes for a {}-byte input (budget {budget}): {}",
            input.len(),
            preview_hex(input)
        );
    }

    /// xorshift32 with a fixed seed: the corpus is identical on every run.
    struct SweepRng(u32);

    impl SweepRng {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u32() as usize) % bound.max(1)
        }

        fn byte(&mut self) -> u8 {
            (self.next_u32() >> 24) as u8
        }
    }

    fn push_glb_chunk(body: &mut Vec<u8>, chunk_type: u32, payload: &[u8], pad: u8) {
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(&chunk_type.to_le_bytes());
        body.extend_from_slice(payload);
        body.extend(std::iter::repeat_n(
            pad,
            crate::glb::pad4(payload.len()) - payload.len(),
        ));
    }

    fn wrap_glb(body: Vec<u8>) -> Vec<u8> {
        let total = 12 + body.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// A spec-shaped GLB: JSON padded with spaces, BIN with zeros, and the
    /// exact total length in the header.
    fn build_glb(json: &[u8], bin: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, json, b' ');
        if !bin.is_empty() {
            push_glb_chunk(&mut body, CHUNK_TYPE_BIN, bin, 0);
        }
        wrap_glb(body)
    }

    /// Bounded hex rendering of an input for failure messages.
    fn preview_hex(input: &[u8]) -> String {
        const MAX: usize = 64;
        let mut text = String::new();
        for byte in input.iter().take(MAX) {
            text.push_str(&format!("{byte:02x}"));
        }
        if input.len() > MAX {
            text.push('…');
        }
        format!("{} bytes [{text}]", input.len())
    }

    fn panic_message(payload: Box<dyn Any + Send>) -> String {
        if let Some(message) = payload.downcast_ref::<&str>() {
            (*message).to_string()
        } else if let Some(message) = payload.downcast_ref::<String>() {
            message.clone()
        } else {
            "non-string panic payload".to_string()
        }
    }

    /// Runs `work`, turning a panic into an `Err` that names the exact input.
    fn no_panic<T>(what: &str, input: &[u8], work: impl FnOnce() -> T) -> Result<T, String> {
        match catch_unwind(AssertUnwindSafe(work)) {
            Ok(value) => Ok(value),
            Err(payload) => Err(format!(
                "{what} panicked on {}: {}",
                preview_hex(input),
                panic_message(payload)
            )),
        }
    }

    /// A rejection must be a `LoadError` (the type guarantees the variant) with
    /// bounded text: a hostile name is never echoed whole.
    fn check_error(error: &LoadError) {
        let text = error.to_string();
        assert!(
            text.len() <= 512,
            "error text leaked {} bytes: {}",
            text.len(),
            text.chars().take(64).collect::<String>()
        );
    }

    /// Asserts a decoded accessor never reserves more than the payload it can
    /// read, and returns the observed capacity for the sweep report.
    fn check_capacity<T>(what: &str, decoded: Option<Vec<T>>, bound: usize) -> usize {
        match decoded {
            Some(vec) => {
                assert!(
                    vec.capacity() <= bound,
                    "{what} pre-allocated {} elements for a {bound}-byte payload",
                    vec.capacity()
                );
                assert!(vec.len() <= vec.capacity());
                vec.capacity()
            }
            None => 0,
        }
    }

    /// Probes every public decode path of an accepted model: no accessor may
    /// decode to more than the binary payload can supply.
    fn probe_model(model: &LoadedModel, stats: &mut SweepStats) {
        let bound = model.binary.len();
        for index in 0..model.document.accessors.len() {
            let _ = model.accessor_bytes(index);
            let capacity = check_capacity("accessor_f32", model.accessor_f32(index), bound)
                .max(check_capacity("accessor_u32", model.accessor_u32(index), bound))
                .max(check_capacity("accessor_joints", model.accessor_joints(index), bound));
            stats.max_accessor_capacity = stats.max_accessor_capacity.max(capacity);
        }
        for mesh in 0..model.document.meshes.len() {
            let _ = model.morph_target_names(mesh);
            for target in 0..model.document.meshes[mesh].target_names.len() {
                let _ = model.morph_target_name(mesh, target);
            }
        }
        let roots = model.scene_roots();
        let declared_nodes: usize = model.document.scenes.iter().map(|s| s.nodes.len()).sum();
        assert!(
            roots.len() <= declared_nodes + model.document.nodes.len(),
            "scene roots are bounded by the document"
        );
        let _ = model.triangle_count();
    }

    fn drive_glb(input: &[u8], stats: &mut SweepStats) {
        match no_panic("load_glb", input, || {
            measure_peak(|| load_glb(input))
        }) {
            Ok((Ok(model), peak)) => {
                stats.parsed += 1;
                check_peak("load_glb", input, peak, stats);
                assert!(
                    model.binary.len() <= input.len(),
                    "the BIN copy is bounded by the input"
                );
                probe_model(&model, stats);
            }
            Ok((Err(error), peak)) => {
                stats.rejected += 1;
                check_peak("load_glb", input, peak, stats);
                check_error(&error);
            }
            Err(message) => panic!("{message}"),
        }
        stats.cases += 1;
    }

    fn drive_gltf(json: &str, stats: &mut SweepStats) {
        let binary = full_binary();
        let binary_len = binary.len();
        match no_panic("load_gltf_from_bytes", json.as_bytes(), move || {
            measure_peak(|| load_gltf_from_bytes(json, binary))
        }) {
            Ok((Ok(model), peak)) => {
                stats.parsed += 1;
                check_peak("load_gltf_from_bytes", json.as_bytes(), peak, stats);
                assert_eq!(model.binary.len(), binary_len);
                probe_model(&model, stats);
            }
            Ok((Err(error), peak)) => {
                stats.rejected += 1;
                check_peak("load_gltf_from_bytes", json.as_bytes(), peak, stats);
                check_error(&error);
            }
            Err(message) => panic!("{message}"),
        }
        stats.cases += 1;
    }

    /// Members the tree mutations target: every key the document parser reads.
    const HOSTILE_KEYS: [&str; 38] = [
        "asset", "version", "buffers", "bufferViews", "accessors", "meshes", "nodes", "skins",
        "animations", "materials", "textures", "scenes", "scene", "count", "byteOffset",
        "byteLength", "byteStride", "bufferView", "buffer", "componentType", "type", "sparse",
        "indices", "values", "extras", "extensions", "targetNames", "detail_scale",
        "wrinkle_strength", "uri", "POSITION", "mode", "primitives", "attributes", "joints",
        "target", "path", "interpolation",
    ];

    fn hostile_json_value(rng: &mut SweepRng, depth: usize) -> JsonValue {
        const NUMBERS: [f64; 8] = [
            0.0,
            1.0,
            -1.0,
            0.5,
            9_007_199_254_740_992.0,
            u32::MAX as f64,
            1e300,
            -1e300,
        ];
        const STRINGS: [&str; 6] = ["", "2.0", "SCALAR", "MAT4", "sparse", "😀"];
        if depth >= 5 {
            return JsonValue::Number(1.0);
        }
        match rng.below(8) {
            0 => JsonValue::Null,
            1 => JsonValue::Bool(rng.next_u32() & 1 == 0),
            2 | 3 => JsonValue::Number(NUMBERS[rng.below(NUMBERS.len())]),
            4 => JsonValue::String(STRINGS[rng.below(STRINGS.len())].to_string()),
            5 => JsonValue::Array(
                (0..rng.below(8))
                    .map(|_| hostile_json_value(rng, depth + 1))
                    .collect(),
            ),
            _ => JsonValue::Object(vec![
                (
                    HOSTILE_KEYS[rng.below(HOSTILE_KEYS.len())].to_string(),
                    hostile_json_value(rng, depth + 1),
                ),
                (
                    "count".to_string(),
                    JsonValue::Number(NUMBERS[rng.below(NUMBERS.len())]),
                ),
            ]),
        }
    }

    fn mutate_json(rng: &mut SweepRng, value: &mut JsonValue, depth: usize) {
        if depth > 8 {
            return;
        }
        if rng.below(12) == 0 {
            *value = hostile_json_value(rng, 0);
            return;
        }
        match value {
            JsonValue::Object(pairs) => {
                match rng.below(6) {
                    0 if !pairs.is_empty() => {
                        let i = rng.below(pairs.len());
                        pairs.remove(i);
                    }
                    1 => pairs.push((
                        HOSTILE_KEYS[rng.below(HOSTILE_KEYS.len())].to_string(),
                        hostile_json_value(rng, 0),
                    )),
                    2 => {
                        if !pairs.is_empty() {
                            let i = rng.below(pairs.len());
                            let pair = pairs[i].clone();
                            pairs.push(pair);
                        }
                    }
                    3 if !pairs.is_empty() => {
                        let i = rng.below(pairs.len());
                        pairs[i].1 = hostile_json_value(rng, 0);
                    }
                    _ => {}
                }
                if !pairs.is_empty() {
                    let i = rng.below(pairs.len());
                    mutate_json(rng, &mut pairs[i].1, depth + 1);
                }
            }
            JsonValue::Array(items) => {
                match rng.below(4) {
                    0 if !items.is_empty() => {
                        let i = rng.below(items.len());
                        items.remove(i);
                    }
                    1 => items.push(hostile_json_value(rng, 0)),
                    2 if !items.is_empty() => {
                        let i = rng.below(items.len());
                        let item = items[i].clone();
                        items.push(item);
                    }
                    _ => {}
                }
                if !items.is_empty() {
                    let i = rng.below(items.len());
                    mutate_json(rng, &mut items[i], depth + 1);
                }
            }
            _ => {}
        }
    }

    fn write_json_string(text: &str, out: &mut String) {
        out.push('"');
        for ch in text.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    fn write_json(value: &JsonValue, out: &mut String) {
        match value {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(true) => out.push_str("true"),
            JsonValue::Bool(false) => out.push_str("false"),
            JsonValue::Number(number) => out.push_str(&format!("{number}")),
            JsonValue::String(text) => write_json_string(text, out),
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json(item, out);
                }
                out.push(']');
            }
            JsonValue::Object(pairs) => {
                out.push('{');
                for (i, (key, item)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(key, out);
                    out.push(':');
                    write_json(item, out);
                }
                out.push('}');
            }
        }
    }

    /// Documents with hostile member values: count/offset/stride extremes,
    /// sparse and extension abuse, lying primitive and animation members.
    fn hostile_gltf_documents() -> Vec<String> {
        let mut documents = Vec::new();

        // Count extremes across component and accessor types.
        let counts = [
            "0", "1", "2", "4294967295", "9007199254740992", "1e15", "1e300", "-1", "1.5",
            "\"3\"", "null",
        ];
        let components = ["5120", "5121", "5122", "5123", "5125", "5126", "9999"];
        let accessor_types = ["SCALAR", "VEC3", "MAT4", "\"BOGUS\""];
        for (i, count) in counts.iter().enumerate() {
            let component = components[i % components.len()];
            let accessor_type = accessor_types[i % accessor_types.len()];
            documents.push(document_with(
                &format!(
                    r#"{{"bufferView":0,"componentType":{component},"count":{count},"type":{accessor_type}}}"#
                ),
                r#"{"buffer":0,"byteOffset":0,"byteLength":128}"#,
                r#"{"byteLength":128}"#,
            ));
            // The same extreme without a bufferView: accepted documents must
            // still decode to `None`, never to an unbounded allocation.
            documents.push(format!(
                r#"{{"asset":{{"version":"2.0"}},"accessors":[{{"componentType":{component},"count":{count},"type":{accessor_type}}}]}}"#
            ));
        }

        // Buffer and bufferView length/offset extremes.
        let extremes = [
            "0", "1", "4", "48", "128", "129", "4294967295", "9007199254740992", "1e15", "1e300",
            "-1", "1.5", "\"x\"",
        ];
        for extreme in extremes {
            documents.push(document_with(
                r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
                &format!(r#"{{"buffer":0,"byteOffset":{extreme},"byteLength":128}}"#),
                r#"{"byteLength":128}"#,
            ));
            documents.push(document_with(
                r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
                &format!(r#"{{"buffer":0,"byteOffset":0,"byteLength":{extreme}}}"#),
                r#"{"byteLength":128}"#,
            ));
            documents.push(document_with(
                r#"{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR"}"#,
                r#"{"buffer":0,"byteOffset":0,"byteLength":1}"#,
                &format!(r#"{{"byteLength":{extreme}}}"#),
            ));
            documents.push(document_with(
                &format!(
                    r#"{{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR","byteOffset":{extreme}}}"#
                ),
                r#"{"buffer":0,"byteOffset":0,"byteLength":128}"#,
                r#"{"byteLength":128}"#,
            ));
        }

        // Strided accessor lies: too small, misaligned, huge, or a stride that
        // overflows `stride * (count - 1)`.
        let strides = [
            "0", "1", "2", "3", "4", "7", "12", "13", "16", "17", "252", "253", "4294967295",
            "9007199254740992", "1e9", "1e300", "-4", "2.5",
        ];
        for stride in strides {
            documents.push(document_with(
                r#"{"bufferView":0,"componentType":5126,"count":2,"type":"VEC3"}"#,
                &format!(r#"{{"buffer":0,"byteLength":128,"byteStride":{stride}}}"#),
                r#"{"byteLength":128}"#,
            ));
            documents.push(document_with(
                r#"{"bufferView":0,"componentType":5121,"count":9007199254740992,"type":"SCALAR"}"#,
                &format!(r#"{{"buffer":0,"byteLength":128,"byteStride":{stride}}}"#),
                r#"{"byteLength":128}"#,
            ));
        }

        // Sparse abuse: any declared sparse accessor is unsupported, and the
        // degenerate shapes must not panic on the way to that verdict.
        for sparse in [
            r#""sparse":{}"#,
            r#""sparse":{"count":1e300,"indices":{"bufferView":0,"componentType":5123},"values":{"bufferView":0}}"#,
            r#""sparse":null"#,
            r#""sparse":[]"#,
            r#""sparse":{"indices":null,"values":null}"#,
        ] {
            documents.push(document_with(
                &format!(
                    r#"{{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3",{sparse}}}"#
                ),
                r#"{"buffer":0,"byteLength":12}"#,
                r#"{"byteLength":12}"#,
            ));
        }

        // Extension abuse: unknown extensions are ignored, hostile shapes in
        // them must not reach a parser.
        for extensions in [
            r#""extensions":{}"#,
            r#""extensions":{"KHR_draco_mesh_compression":{"bufferView":0,"attributes":{"POSITION":0}}}"#,
            r#""extensions":{"KHR_materials_unlit":{}}"#,
            r#""extensionsUsage":[]"#,
        ] {
            documents.push(format!(
                r#"{{"asset":{{"version":"2.0"}}{extensions},"materials":[{{"name":"m"{extensions}}}]}}"#
            ));
        }

        // Root and member shapes: not an object, wrong types, absent asset.
        for root in [
            "[]",
            "1",
            "\"x\"",
            "null",
            "true",
            "{}",
            r#"{"asset":null}"#,
            r#"{"asset":{"version":1.0}}"#,
            r#"{"asset":{"version":"1.0"}}"#,
            r#"{"asset":{"version":"2.0","generator":5}}"#,
            r#"{"asset":{"version":"2.0"},"buffers":{},"bufferViews":7,"accessors":"x","meshes":null,"nodes":1,"scenes":true,"materials":[],"textures":[{}],"skins":[{"joints":null}],"animations":[{"samplers":[{"input":"x"}],"channels":[{"target":{}}]}]}"#,
        ] {
            documents.push(root.to_string());
        }

        // A version string long enough to need truncation in the error text.
        documents.push(format!(
            r#"{{"asset":{{"version":"2.{}"}}}}"#,
            "9".repeat(10_000)
        ));

        // Primitive mode abuse and missing POSITION.
        for mode in ["0", "1", "2", "3", "4", "5", "6", "7", "4294967295"] {
            documents.push(format!(
                r#"{{"asset":{{"version":"2.0"}},"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"mode":{mode}}}]}}]}}"#
            ));
        }
        documents.push(
            r#"{"asset":{"version":"2.0"},"meshes":[{"primitives":[{}]}]}"#.to_string(),
        );

        // Animation abuse: unknown interpolation/path and missing members.
        documents.push(
            r#"{"asset":{"version":"2.0"},"animations":[{"samplers":[{"input":0,"output":0,"interpolation":"BOGUS"}],"channels":[{"sampler":0,"target":{"path":"bogus"}}]}]}"#
                .to_string(),
        );
        documents.push(
            r#"{"asset":{"version":"2.0"},"animations":[{"samplers":[{"input":0}],"channels":[{"target":{"path":"translation"}}]}]}"#
                .to_string(),
        );

        // Huge member arrays: `min`/`max` are cloned whole, so they must stay
        // proportional to the input.
        let huge = vec!["1"; 10_000].join(",");
        documents.push(document_with(
            &format!(
                r#"{{"bufferView":0,"componentType":5121,"count":1,"type":"SCALAR","min":[{huge}],"max":[{huge}]}}"#
            ),
            r#"{"buffer":0,"byteLength":1}"#,
            r#"{"byteLength":1}"#,
        ));

        // Index members that point past their arrays.
        documents.push(
            r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4}],"bufferViews":[{"buffer":0,"byteLength":4}],"accessors":[{"bufferView":999,"componentType":5126,"count":1,"type":"SCALAR"}],"meshes":[{"primitives":[{"attributes":{"POSITION":999}}]}],"scenes":[{"nodes":[999]}],"scene":999,"nodes":[{"children":[999],"mesh":999,"skin":999}]}"#
                .to_string(),
        );

        documents
    }

    /// Runs one sweep case for a hand-built model: the fields are public, so a
    /// document no JSON text can express (huge count, huge offset, a stride
    /// smaller than the element) must still decode safely.
    fn hostile_layout_cases() -> Vec<(GltfAccessor, Vec<u8>)> {
        let mut cases = Vec::new();
        for count in [0usize, 1, 2, 1 << 20, 3 << 19, usize::MAX / 4, usize::MAX / 3, usize::MAX] {
            for (component_type, accessor_type) in [
                (ComponentType::Float, AccessorType::Vec3),
                (ComponentType::UnsignedByte, AccessorType::Scalar),
                (ComponentType::UnsignedShort, AccessorType::Vec4),
                (ComponentType::UnsignedInt, AccessorType::Mat4),
            ] {
                cases.push((
                    accessor(component_type, accessor_type, count, 0),
                    vec![7u8; 16],
                ));
            }
        }
        for byte_offset in [usize::MAX, usize::MAX - 3, 1 << 40] {
            cases.push((
                accessor(ComponentType::Float, AccessorType::Vec3, 2, byte_offset),
                vec![7u8; 32],
            ));
        }
        cases
    }

    /// Mutation pin for the count pre-allocation guard (`Vec::with_capacity`
    /// in `accessor_f32`): without the `min(bytes.len())` clamp these decoders
    /// reserve the whole hostile component count.
    #[test]
    fn accessor_decoders_preallocate_at_most_the_backing_bytes() {
        for (accessor, binary) in hostile_layout_cases() {
            let model = single_accessor_model(accessor, binary.clone());
            let mut observed = 0;
            observed = observed.max(check_capacity(
                "accessor_f32",
                model.accessor_f32(0),
                binary.len(),
            ));
            observed = observed.max(check_capacity(
                "accessor_u32",
                model.accessor_u32(0),
                binary.len(),
            ));
            observed = observed.max(check_capacity(
                "accessor_joints",
                model.accessor_joints(0),
                binary.len(),
            ));
            assert!(
                observed <= binary.len(),
                "a decoder reserved {observed} elements for {} backing bytes",
                binary.len()
            );
        }
    }

    fn run_loader_sweep() -> SweepStats {
        let mut stats = SweepStats::default();
        let mut rng = SweepRng::new(0x51B1_EAF0);

        let minimal = build_glb(br#"{"asset":{"version":"2.0"}}"#, &[]);
        let full = build_glb(FULL_GLTF_JSON.as_bytes(), &full_binary());
        assert!(load_glb(&minimal).is_ok(), "the minimal GLB seed must load");
        assert!(load_glb(&full).is_ok(), "the full GLB seed must load");
        assert!(
            load_gltf_from_bytes(FULL_GLTF_JSON, full_binary()).is_ok(),
            "the full JSON seed must load"
        );

        // Non-vacuity: the meter must see real heap use on a valid container,
        // not just zeros. A large BIN chunk is copied verbatim into the model,
        // so the measured peak can never be below its length.
        let large_bin = vec![0u8; 64 * 1024];
        let large = build_glb(FULL_GLTF_JSON.as_bytes(), &large_bin);
        let (loaded, peak) = measure_peak(|| load_glb(&large));
        assert!(
            loaded.is_ok(),
            "the large GLB seed must load: {:?}",
            loaded.err()
        );
        assert!(
            peak >= large_bin.len(),
            "the meter missed the {}-byte BIN copy: peak {peak}",
            large_bin.len()
        );
        check_peak("load_glb (large seed)", &large, peak, &mut stats);

        // Every truncation offset of every seed: the classic parser bug.
        for seed in [&minimal, &full] {
            for len in 0..=seed.len() {
                drive_glb(&seed[..len], &mut stats);
            }
        }
        for len in 0..=FULL_GLTF_JSON.len() {
            if FULL_GLTF_JSON.is_char_boundary(len) {
                drive_gltf(&FULL_GLTF_JSON[..len], &mut stats);
            }
        }

        // Header and chunk-field lies.
        let mut chunk_fields = Vec::new();
        let mut cursor = 12usize;
        while cursor + 8 <= full.len() {
            let payload =
                u32::from_le_bytes(full[cursor..cursor + 4].try_into().expect("four bytes"))
                    as usize;
            chunk_fields.push((cursor, cursor + 4));
            cursor += 8 + crate::glb::pad4(payload);
        }
        assert!(!chunk_fields.is_empty(), "the full seed has chunks");
        for (length_at, type_at) in chunk_fields {
            for value in [0u32, 1, 3, 4, 7, 8, 12, u32::MAX] {
                let mut bytes = full.clone();
                bytes[length_at..length_at + 4].copy_from_slice(&value.to_le_bytes());
                drive_glb(&bytes, &mut stats);
            }
            for chunk_type in [CHUNK_TYPE_JSON, CHUNK_TYPE_BIN, 0, 0x1234_5678, u32::MAX] {
                let mut bytes = full.clone();
                bytes[type_at..type_at + 4].copy_from_slice(&chunk_type.to_le_bytes());
                drive_glb(&bytes, &mut stats);
            }
        }
        for (field, values) in [
            (0usize, vec![0u32, 1, GLB_MAGIC, GLB_MAGIC ^ 1]),
            (4, vec![0, 1, 2, 3, u32::MAX]),
            (
                8,
                vec![
                    0,
                    12,
                    (full.len() - 1) as u32,
                    (full.len() + 1) as u32,
                    u32::MAX,
                ],
            ),
        ] {
            for value in values {
                let mut bytes = full.clone();
                bytes[field..field + 4].copy_from_slice(&value.to_le_bytes());
                drive_glb(&bytes, &mut stats);
            }
        }

        // Extra, missing, duplicated and reordered chunks.
        let mut bodies: Vec<Vec<u8>> = Vec::new();
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_BIN, &full_binary(), 0);
        bodies.push(body);
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, FULL_GLTF_JSON.as_bytes(), b' ');
        bodies.push(body);
        let mut body = Vec::new();
        push_glb_chunk(
            &mut body,
            CHUNK_TYPE_JSON,
            FULL_GLTF_JSON.as_bytes(),
            b' ',
        );
        push_glb_chunk(
            &mut body,
            CHUNK_TYPE_JSON,
            br#"{"asset":{"version":"2.0"}}"#,
            b' ',
        );
        push_glb_chunk(&mut body, CHUNK_TYPE_BIN, &full_binary(), 0);
        bodies.push(body);
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_BIN, &full_binary(), 0);
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, FULL_GLTF_JSON.as_bytes(), b' ');
        bodies.push(body);
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, FULL_GLTF_JSON.as_bytes(), b' ');
        push_glb_chunk(&mut body, CHUNK_TYPE_BIN, &full_binary(), 0);
        push_glb_chunk(&mut body, CHUNK_TYPE_BIN, &[0u8; 8], 0);
        push_glb_chunk(&mut body, 0x1234_5678, &[0u8; 4], 0);
        bodies.push(body);
        let mut body = Vec::new();
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, b"", b' ');
        push_glb_chunk(&mut body, CHUNK_TYPE_JSON, b"", b' ');
        bodies.push(body);
        for body in bodies {
            drive_glb(&wrap_glb(body), &mut stats);
        }

        // Non-UTF-8 and otherwise unparsable JSON payloads.
        for payload in [
            &[0xFFu8, 0xFE][..],
            &[0x7B, 0xFF, 0x7D][..],
            &[0xEF, 0xBB, 0xBF, b'{', b'}'][..],
            &[0x00][..],
            &[b'{', b'"', b'a', b'"', b':', 0xC3][..],
        ] {
            drive_glb(&build_glb(payload, &full_binary()), &mut stats);
        }

        // Seeded byte mutations of a valid GLB, then pure random containers.
        for _ in 0..500 {
            let mut bytes = full.clone();
            for _ in 0..(1 + rng.below(4)) {
                let index = rng.below(bytes.len());
                bytes[index] ^= rng.byte() | 1;
            }
            // Half the mutants get a self-consistent header length so the
            // chunk loop and JSON parse are reached instead of bailing out at
            // the header.
            if bytes.len() >= 12 && rng.next_u32() & 1 == 0 {
                let len = bytes.len() as u32;
                bytes[8..12].copy_from_slice(&len.to_le_bytes());
            }
            drive_glb(&bytes, &mut stats);
        }
        for _ in 0..200 {
            let len = rng.below(256);
            let mut bytes: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
            if bytes.len() >= 12 {
                bytes[0..4].copy_from_slice(&GLB_MAGIC.to_le_bytes());
                bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
                let total = bytes.len() as u32;
                bytes[8..12].copy_from_slice(&total.to_le_bytes());
            }
            drive_glb(&bytes, &mut stats);
        }

        // Mutated JSON trees: text-level mutants rarely pass the parser, a
        // mutated tree always does and reaches the document parser with
        // hostile member shapes.
        let tree = parse_json(FULL_GLTF_JSON).expect("the seed JSON parses");
        for _ in 0..400 {
            let mut tree = tree.clone();
            for _ in 0..(1 + rng.below(4)) {
                mutate_json(&mut rng, &mut tree, 0);
            }
            let mut text = String::new();
            write_json(&tree, &mut text);
            drive_gltf(&text, &mut stats);
            if rng.next_u32() & 1 == 0 {
                drive_glb(&build_glb(text.as_bytes(), &full_binary()), &mut stats);
            }
        }

        // Hostile documents, both as raw JSON and through the GLB container.
        for document in hostile_gltf_documents() {
            if document.len() < 4096 {
                drive_glb(&build_glb(document.as_bytes(), &full_binary()), &mut stats);
            }
            drive_gltf(&document, &mut stats);
        }

        // Hand-built layouts no JSON text can express.
        for (accessor, binary) in hostile_layout_cases() {
            let model = single_accessor_model(accessor, binary);
            let bound = model.binary.len();
            let _ = model.accessor_bytes(0);
            let capacity = check_capacity("accessor_f32", model.accessor_f32(0), bound)
                .max(check_capacity("accessor_u32", model.accessor_u32(0), bound))
                .max(check_capacity("accessor_joints", model.accessor_joints(0), bound));
            stats.max_accessor_capacity = stats.max_accessor_capacity.max(capacity);
            stats.cases += 1;
        }

        stats
    }

    #[test]
    fn glb_loader_survives_hostile_inputs_without_panics_hangs_or_unbounded_allocation() {
        // A hang would never return; run the sweep on a worker and turn a
        // missed deadline into a failure instead of a stuck suite. The
        // deadline is two orders of magnitude above what a debug build needs.
        let (sender, receiver) = mpsc::channel();
        let _ = std::thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(run_loader_sweep)).map_err(panic_message);
            let _ = sender.send(outcome);
        });
        let stats = match receiver.recv_timeout(Duration::from_secs(120)) {
            Ok(Ok(stats)) => stats,
            Ok(Err(message)) => panic!("{message}"),
            Err(_) => {
                panic!("the glTF/GLB hostile sweep did not finish within 120 s (possible hang)")
            }
        };

        println!(
            "glb loader sweep: {} inputs; parsed {}; rejected {}; \
             max accessor pre-allocation {} elements; max peak allocation {} B",
            stats.cases, stats.parsed, stats.rejected, stats.max_accessor_capacity, stats.max_peak
        );
        assert!(
            stats.cases >= 2000,
            "the corpus must stay substantial: {}",
            stats.cases
        );
        assert!(
            stats.parsed > 0,
            "no input parsed: the document parser was never reached"
        );
        assert!(stats.rejected > 0, "no hostile input was rejected");
    }
}
