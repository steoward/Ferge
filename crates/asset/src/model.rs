//! The subset of the glTF 2.0 document an engine needs to render skinned
//! geometry.
//!
//! Every field is an index into a document array or an option, so a value of
//! `0` can still mean "the first element" rather than "absent". This is the
//! glTF idiom and it is preserved here — a missing member is `None`, not a
//! sentinel index.

use crate::json::JsonValue;

/// Numeric component type of an accessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentType {
    Byte = 5120,
    UnsignedByte = 5121,
    Short = 5122,
    UnsignedShort = 5123,
    UnsignedInt = 5125,
    Float = 5126,
}

impl ComponentType {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            5120 => Self::Byte,
            5121 => Self::UnsignedByte,
            5122 => Self::Short,
            5123 => Self::UnsignedShort,
            5125 => Self::UnsignedInt,
            5126 => Self::Float,
            _ => return None,
        })
    }

    /// Size of one component in bytes.
    pub fn size_in_bytes(self) -> usize {
        match self {
            Self::Byte | Self::UnsignedByte => 1,
            Self::Short | Self::UnsignedShort => 2,
            Self::UnsignedInt | Self::Float => 4,
        }
    }

    /// Number of components the type holds (always 1; matrices and vectors are
    /// described by [`AccessorType`]).
    pub fn component_count(self) -> usize {
        1
    }
}

/// Element layout of an accessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessorType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Mat2,
    Mat3,
    Mat4,
}

impl AccessorType {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "SCALAR" => Self::Scalar,
            "VEC2" => Self::Vec2,
            "VEC3" => Self::Vec3,
            "VEC4" => Self::Vec4,
            "MAT2" => Self::Mat2,
            "MAT3" => Self::Mat3,
            "MAT4" => Self::Mat4,
            _ => return None,
        })
    }

    pub fn component_count(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 | Self::Mat2 => 4,
            Self::Mat3 => 9,
            Self::Mat4 => 16,
        }
    }

    /// Number of columns in the element layout.
    ///
    /// glTF stores matrix elements column-major; vectors and scalars are a
    /// single column.
    pub fn column_count(self) -> usize {
        match self {
            Self::Scalar | Self::Vec2 | Self::Vec3 | Self::Vec4 => 1,
            Self::Mat2 => 2,
            Self::Mat3 => 3,
            Self::Mat4 => 4,
        }
    }
}

/// How animation sampling interpolates between keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Interpolation {
    Step,
    Linear,
    CubicSpline,
}

impl Interpolation {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "STEP" => Self::Step,
            "LINEAR" => Self::Linear,
            "CUBICSPLINE" => Self::CubicSpline,
            _ => return None,
        })
    }
}

/// Which property of a node an animation channel drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetPath {
    Translation,
    Rotation,
    Scale,
    Weights,
}

impl TargetPath {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "translation" => Self::Translation,
            "rotation" => Self::Rotation,
            "scale" => Self::Scale,
            "weights" => Self::Weights,
            _ => return None,
        })
    }
}

/// The glTF asset header (`asset` member).
#[derive(Debug, Clone, Default)]
pub struct GltfAsset {
    pub version: String,
    pub generator: Option<String>,
    pub copyright: Option<String>,
}

/// An accessor: a typed view into a bufferView.
#[derive(Debug, Clone)]
pub struct GltfAccessor {
    pub buffer_view: Option<usize>,
    pub byte_offset: usize,
    pub component_type: ComponentType,
    pub normalized: bool,
    pub count: usize,
    pub accessor_type: AccessorType,
    /// Minimum values, one per component, when the source declares them.
    pub min: Vec<f64>,
    pub max: Vec<f64>,
}

impl GltfAccessor {
    /// Total number of scalar components in this accessor.
    ///
    /// Saturates at `usize::MAX` for a hostile count instead of overflowing;
    /// use [`GltfAccessor::checked_total_components`] when the difference
    /// matters.
    pub fn total_components(&self) -> usize {
        self.checked_total_components().unwrap_or(usize::MAX)
    }

    /// Checked variant of [`GltfAccessor::total_components`].
    pub fn checked_total_components(&self) -> Option<usize> {
        self.count.checked_mul(self.accessor_type.component_count())
    }

    /// Byte length of the accessor's payload.
    ///
    /// Saturates at `usize::MAX`; use [`GltfAccessor::checked_byte_length`]
    /// when the difference matters.
    pub fn byte_length(&self) -> usize {
        self.checked_byte_length().unwrap_or(usize::MAX)
    }

    /// Checked variant of [`GltfAccessor::byte_length`].
    ///
    /// This is the tightly packed payload size (`count` whole elements). An
    /// interleaved bufferView occupies a larger span; see
    /// [`GltfAccessor::checked_span`].
    pub fn checked_byte_length(&self) -> Option<usize> {
        self.checked_element_size()?.checked_mul(self.count)
    }

    /// Components per column and the byte size of one column.
    ///
    /// glTF stores matrices column-major with every column padded to a
    /// 4-byte boundary; vectors and scalars are one column with no padding.
    pub fn checked_column_layout(&self) -> Option<(usize, usize)> {
        let columns = self.accessor_type.column_count();
        let rows = self.accessor_type.component_count() / columns;
        let payload = rows.checked_mul(self.component_type.size_in_bytes())?;
        let column_stride = if columns > 1 {
            // Round the column payload up to the next 4-byte boundary.
            (payload.checked_add(3)?) & !3
        } else {
            payload
        };
        Some((rows, column_stride))
    }

    /// Byte size of one element, including glTF's matrix column padding.
    pub fn checked_element_size(&self) -> Option<usize> {
        let (_, column_stride) = self.checked_column_layout()?;
        self.accessor_type.column_count().checked_mul(column_stride)
    }

    /// Byte span the accessor occupies in its bufferView when consecutive
    /// elements are `stride` bytes apart (`None` means tightly packed).
    ///
    /// Unlike [`GltfAccessor::checked_byte_length`] this accounts for the
    /// gaps an interleaved layout inserts between elements: only the last
    /// element's bytes must fit after `(count - 1) * stride`.
    pub fn checked_span(&self, stride: Option<usize>) -> Option<usize> {
        let element_size = self.checked_element_size()?;
        match stride {
            Some(stride) => {
                if self.count == 0 {
                    return Some(0);
                }
                stride
                    .checked_mul(self.count - 1)?
                    .checked_add(element_size)
            }
            None => self.checked_byte_length(),
        }
    }
}

/// A bufferView: a slice of a buffer.
#[derive(Debug, Clone)]
pub struct GltfBufferView {
    pub buffer: usize,
    pub byte_offset: usize,
    pub byte_length: usize,
    /// Byte distance between consecutive elements when this view interleaves
    /// several attributes; `None` means tightly packed. Only meaningful for
    /// vertex-attribute data.
    pub byte_stride: Option<usize>,
}

/// A buffer: either the GLB BIN chunk or an external file (unsupported here).
#[derive(Debug, Clone)]
pub struct GltfBuffer {
    pub byte_length: usize,
    /// External file reference. This loader never fetches it; only the
    /// supplied binary payload (buffer 0) is ever decoded.
    pub uri: Option<String>,
}

/// Author-supplied deferred-shading detail knobs read from a material's glTF
/// `extras` object.
///
/// glTF has no core member for a detail-albedo tiling factor or a wrinkle
/// normal-map weight, and the renderer takes them as named material
/// properties ([`DETAIL_SCALE_KEY`](Self::DETAIL_SCALE_KEY) and
/// [`WRINKLE_STRENGTH_KEY`](Self::WRINKLE_STRENGTH_KEY)). `extras` is the
/// specification's extension point for exactly this kind of per-asset
/// parameter, so an author can supply them in the document instead of the
/// engine inventing a default:
///
/// ```json
/// "extras": { "detail_scale": [4.0, 2.0], "wrinkle_strength": 0.25 }
/// ```
///
/// Both keys are optional and independent. `detail_scale` accepts either a
/// two-element array (`[x, y]`, one factor per UV axis) or a single number
/// applied to both axes. Nothing is authored when a key is absent, when the
/// value is not a finite number, or when a non-finite component would enter
/// the UV multiplier — the renderer's own defaults then apply unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GltfMaterialExtras {
    /// `extras.detail_scale`, when the document authored a usable value.
    pub detail_scale: Option<[f32; 2]>,
    /// `extras.wrinkle_strength`, when the document authored a usable value.
    /// Kept exactly as authored (finite); the renderer clamps it to its
    /// `0..=1` shader range.
    pub wrinkle_strength: Option<f32>,
}

impl GltfMaterialExtras {
    /// Material-property key for the detail-albedo UV multiplier. Must stay
    /// equal to `ow_render::deferred::DETAIL_SCALE_PROPERTY`.
    pub const DETAIL_SCALE_KEY: &'static str = "detail_scale";
    /// Material-property key for the wrinkle normal-map weight. Must stay
    /// equal to `ow_render::deferred::WRINKLE_STRENGTH_PROPERTY`.
    pub const WRINKLE_STRENGTH_KEY: &'static str = "wrinkle_strength";

    /// Reads the extras from a material's `extras` member.
    pub fn from_json(extras: Option<&JsonValue>) -> Self {
        let Some(extras) = extras else {
            return Self::default();
        };
        let detail_scale = extras.get(Self::DETAIL_SCALE_KEY).and_then(|value| {
            if let Some(uniform) = value.as_f32() {
                return Some([uniform, uniform]);
            }
            // Exactly two numeric axes: a longer array is ambiguous, a shorter
            // one cannot express a per-axis factor (a single number is handled
            // above as the uniform case), and a non-number in an axis slot is a
            // malformed value - not something to filter out and reinterpret.
            let axes = value.as_array()?;
            if axes.len() != 2 {
                return None;
            }
            let x = axes[0].as_f64()?;
            let y = axes[1].as_f64()?;
            let narrowed = [x as f32, y as f32];
            let finite = x.is_finite() && y.is_finite() && narrowed[0].is_finite() && narrowed[1].is_finite();
            finite.then_some(narrowed)
        });
        let wrinkle_strength = extras
            .get(Self::WRINKLE_STRENGTH_KEY)
            .and_then(JsonValue::as_f32)
            .filter(|value| value.is_finite());
        Self {
            detail_scale,
            wrinkle_strength,
        }
    }
}

/// A material, reduced to the metallic-roughness inputs the renderer uses.
#[derive(Debug, Clone)]
pub struct GltfMaterial {
    pub name: Option<String>,
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub base_color_texture: Option<usize>,
    pub double_sided: bool,
    /// Per-material deferred-shading detail knobs from the document's
    /// `extras`; see [`GltfMaterialExtras`].
    pub extras: GltfMaterialExtras,
}

impl Default for GltfMaterial {
    fn default() -> Self {
        Self {
            name: None,
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            base_color_texture: None,
            double_sided: false,
            extras: GltfMaterialExtras::default(),
        }
    }
}

/// An image-backed texture.
#[derive(Debug, Clone)]
pub struct GltfTexture {
    pub source: usize,
    pub name: Option<String>,
}

/// One draw primitive of a mesh.
#[derive(Debug, Clone)]
pub struct GltfPrimitive {
    /// Attribute name → accessor index. Standard names are POSITION, NORMAL,
    /// TEXCOORD_0, JOINTS_0, WEIGHTS_0, COLOR_0, TANGENT.
    pub attributes: Vec<(String, usize)>,
    pub indices: Option<usize>,
    pub material: Option<usize>,
    /// 4 is triangles, the only mode this loader supports.
    pub mode: u32,
}

/// glTF 2.0 `mesh.primitive` defaults: no attributes, indices or material,
/// and `mode` 4 (TRIANGLES) - the specification's default. A derived
/// `Default` would give 0 (POINTS), which draws nothing as triangles.
impl Default for GltfPrimitive {
    fn default() -> Self {
        Self {
            attributes: Vec::new(),
            indices: None,
            material: None,
            mode: 4,
        }
    }
}

impl GltfPrimitive {
    /// Reads a named attribute's accessor index.
    pub fn attribute(&self, name: &str) -> Option<usize> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| *v)
    }

    pub fn positions(&self) -> Option<usize> {
        self.attribute("POSITION")
    }

    pub fn normals(&self) -> Option<usize> {
        self.attribute("NORMAL")
    }

    pub fn uvs(&self) -> Option<usize> {
        self.attribute("TEXCOORD_0")
    }

    pub fn joints(&self) -> Option<usize> {
        self.attribute("JOINTS_0")
    }

    pub fn weights(&self) -> Option<usize> {
        self.attribute("WEIGHTS_0")
    }

    pub fn tangents(&self) -> Option<usize> {
        self.attribute("TANGENT")
    }
}

/// A mesh: a named list of primitives.
#[derive(Debug, Clone)]
pub struct GltfMesh {
    pub name: Option<String>,
    pub primitives: Vec<GltfPrimitive>,
    /// User-facing morph-target names, in target order.
    ///
    /// glTF 2.0 has no core member for these names: the specification's
    /// morph-target implementation note documents the `mesh.extras.targetNames`
    /// convention (an array of strings, one per primitive target), and some
    /// exporters put the same array on the primitive instead. The mesh-level
    /// array wins when it has entries; otherwise the first primitive that
    /// authors one is used. Entries stay positional, so a non-string entry is
    /// kept as an empty name rather than shifting every later name onto the
    /// wrong target.
    ///
    /// The authored array may be absent, short or contain repeats; use
    /// [`GltfMesh::target_name`], which applies the documented fallback
    /// policy, rather than indexing it directly.
    pub target_names: Vec<String>,
}

impl GltfMesh {
    /// The usable authored name of morph target `index`.
    ///
    /// `None` means the caller keeps its ordinal fallback name. That happens
    /// when the list is absent or shorter than `index`, when the entry is
    /// empty (authored as `""` or as a non-string JSON value), and when an
    /// earlier target already owns the same name: a name identifies one
    /// target, and two tracks sharing a name would silently overwrite each
    /// other. Matching is exact and case-sensitive.
    pub fn target_name(&self, index: usize) -> Option<&str> {
        let name = self.target_names.get(index)?.as_str();
        if name.is_empty() || self.target_names[..index].iter().any(|earlier| earlier == name) {
            return None;
        }
        Some(name)
    }
}

/// TRS of a node, either decomposed or as a single matrix.
#[derive(Debug, Clone)]
pub struct NodeTrs {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// glTF 2.0 `node` defaults: translation `[0, 0, 0]`, rotation `[0, 0, 0, 1]`
/// (the identity quaternion, `x y z w`) and scale `[1, 1, 1]`. A derived
/// `Default` would give a zero quaternion and a collapsing zero scale.
impl Default for NodeTrs {
    fn default() -> Self {
        Self {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

/// A node in the scene graph.
#[derive(Debug, Clone)]
pub struct GltfNode {
    pub name: Option<String>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub children: Vec<usize>,
    pub trs: NodeTrs,
    /// When set, the node's transform is this matrix instead of `trs`.
    pub matrix: Option<[f32; 16]>,
    pub camera: Option<usize>,
}

/// A skin: a skeleton plus per-joint inverse bind matrices.
#[derive(Debug, Clone)]
pub struct GltfSkin {
    pub name: Option<String>,
    /// Index into the accessor array of inverse bind matrices (MAT4).
    pub inverse_bind_matrices: Option<usize>,
    pub joints: Vec<usize>,
    pub skeleton_root: Option<usize>,
}

/// A keyframe sampler: input times and output values.
#[derive(Debug, Clone)]
pub struct GltfAnimationSampler {
    pub input: usize,
    pub output: usize,
    pub interpolation: Interpolation,
}

/// A channel: one sampled property of one node.
#[derive(Debug, Clone)]
pub struct GltfAnimationChannel {
    pub sampler: usize,
    pub target_node: Option<usize>,
    pub target_path: TargetPath,
}

/// An animation clip.
#[derive(Debug, Clone)]
pub struct GltfAnimation {
    pub name: Option<String>,
    pub samplers: Vec<GltfAnimationSampler>,
    pub channels: Vec<GltfAnimationChannel>,
}

/// A scene: a set of root nodes.
#[derive(Debug, Clone)]
pub struct GltfScene {
    pub nodes: Vec<usize>,
}

/// A complete parsed glTF document.
#[derive(Debug, Clone)]
pub struct GltfDocument {
    pub asset: GltfAsset,
    pub scene: Option<usize>,
    pub scenes: Vec<GltfScene>,
    pub nodes: Vec<GltfNode>,
    pub meshes: Vec<GltfMesh>,
    pub accessors: Vec<GltfAccessor>,
    pub buffer_views: Vec<GltfBufferView>,
    pub buffers: Vec<GltfBuffer>,
    pub materials: Vec<GltfMaterial>,
    pub textures: Vec<GltfTexture>,
    pub skins: Vec<GltfSkin>,
    pub animations: Vec<GltfAnimation>,
}

impl GltfDocument {
    pub fn mesh(&self, index: usize) -> Option<&GltfMesh> {
        self.meshes.get(index)
    }

    pub fn node(&self, index: usize) -> Option<&GltfNode> {
        self.nodes.get(index)
    }

    pub fn accessor(&self, index: usize) -> Option<&GltfAccessor> {
        self.accessors.get(index)
    }

    pub fn buffer_view(&self, index: usize) -> Option<&GltfBufferView> {
        self.buffer_views.get(index)
    }

    pub fn skin(&self, index: usize) -> Option<&GltfSkin> {
        self.skins.get(index)
    }

    pub fn material(&self, index: usize) -> Option<&GltfMaterial> {
        self.materials.get(index)
    }

    pub fn scene_roots(&self) -> &[usize] {
        self.scene
            .and_then(|i| self.scenes.get(i))
            .map(|s| s.nodes.as_slice())
            .unwrap_or(&[])
    }

    /// Nodes that reference skin `index`.
    pub fn nodes_using_skin(&self, index: usize) -> Vec<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.skin == Some(index))
            .map(|(i, _)| i)
            .collect()
    }

    /// Nodes that reference mesh `index`.
    pub fn nodes_using_mesh(&self, index: usize) -> Vec<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.mesh == Some(index))
            .map(|(i, _)| i)
            .collect()
    }

    /// Total number of renderable triangles across every primitive.
    ///
    /// An indexed primitive is counted from its index accessor, because those
    /// are the vertices the draw call consumes: a quad sharing its four corners
    /// between two triangles has four positions but six indices, and counting
    /// `POSITION` alone would report one triangle instead of two. Unindexed
    /// primitives fall back to `POSITION`.
    ///
    /// The count follows [`GltfPrimitive::mode`]: a triangle list contributes
    /// `count / 3`, a strip or fan `count - 2`, and every other mode nothing.
    /// [`crate::loader`] rejects non-triangle-list modes, so documents it
    /// produces only ever take the first branch; the others keep hand-built
    /// documents honest rather than silently over-reporting.
    ///
    /// An accessor's `count` is a `usize` straight from the document, so the
    /// sum saturates at `usize::MAX` instead of overflowing on a hostile count
    /// shared by many primitives.
    pub fn total_triangle_count(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|m| m.primitives.iter())
            .map(|p| {
                let count = p
                    .indices
                    .and_then(|a| self.accessors.get(a))
                    .or_else(|| p.positions().and_then(|a| self.accessors.get(a)))
                    .map(|a| a.count)
                    .unwrap_or(0);
                match p.mode {
                    4 => count / 3,
                    5 | 6 => count.saturating_sub(2),
                    _ => 0,
                }
            })
            .fold(0usize, usize::saturating_add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accessor(count: usize, accessor_type: AccessorType, component_type: ComponentType) -> GltfAccessor {
        GltfAccessor {
            buffer_view: Some(0),
            byte_offset: 0,
            component_type,
            normalized: false,
            count,
            accessor_type,
            min: Vec::new(),
            max: Vec::new(),
        }
    }

    #[test]
    fn accessor_lengths_are_exact_for_normal_values() {
        let a = accessor(3, AccessorType::Vec3, ComponentType::Float);
        assert_eq!(a.total_components(), 9);
        assert_eq!(a.byte_length(), 36);
        assert_eq!(a.checked_total_components(), Some(9));
        assert_eq!(a.checked_byte_length(), Some(36));
    }

    #[test]
    fn accessor_lengths_saturate_instead_of_overflowing() {
        // `1e300` in a document becomes a huge count; `count * 3 * 4` would
        // panic in debug builds and wrap in release ones.
        let a = accessor(usize::MAX, AccessorType::Vec3, ComponentType::Float);
        assert_eq!(a.total_components(), usize::MAX);
        assert_eq!(a.byte_length(), usize::MAX);
        assert_eq!(a.checked_total_components(), None);
        assert_eq!(a.checked_byte_length(), None);
    }

    #[test]
    fn matrix_element_sizes_include_column_padding() {
        // MAT2 of u8: two columns of two bytes, each padded to 4 → 8 bytes.
        let a = accessor(1, AccessorType::Mat2, ComponentType::UnsignedByte);
        assert_eq!(a.checked_element_size(), Some(8));
        assert_eq!(a.checked_byte_length(), Some(8));
        // MAT3 of u8: three columns of three bytes, each padded to 4 → 12.
        assert_eq!(
            accessor(1, AccessorType::Mat3, ComponentType::UnsignedByte).checked_element_size(),
            Some(12)
        );
        // MAT3 of u16: three columns of six bytes, each padded to 8 → 24.
        assert_eq!(
            accessor(1, AccessorType::Mat3, ComponentType::UnsignedShort).checked_element_size(),
            Some(24)
        );
        // 4-byte components are already aligned: MAT4 f32 stays 64.
        assert_eq!(
            accessor(1, AccessorType::Mat4, ComponentType::Float).checked_element_size(),
            Some(64)
        );
    }

    #[test]
    fn accessor_span_accounts_for_interleaving() {
        let a = accessor(3, AccessorType::Vec3, ComponentType::Float);
        assert_eq!(a.checked_span(None), Some(36));
        assert_eq!(a.checked_span(Some(32)), Some(2 * 32 + 12));
        // No elements, no span.
        assert_eq!(
            accessor(0, AccessorType::Vec3, ComponentType::Float).checked_span(Some(32)),
            Some(0)
        );
        // A hostile stride overflows instead of wrapping.
        assert_eq!(a.checked_span(Some(usize::MAX)), None);
    }

    /// glTF's node defaults are the identity transform: rotation
    /// `[0, 0, 0, 1]` and scale `[1, 1, 1]`. A derived `Default` gave a zero
    /// quaternion and a collapsing zero scale.
    #[test]
    fn node_trs_default_is_the_gltf_identity() {
        let trs = NodeTrs::default();
        assert_eq!(trs.translation, [0.0, 0.0, 0.0]);
        assert_eq!(trs.rotation, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(trs.scale, [1.0, 1.0, 1.0]);
    }

    /// glTF's primitive default mode is 4 (TRIANGLES). A derived `Default`
    /// gave 0 (POINTS), which contributes no triangles at all.
    #[test]
    fn primitive_default_mode_is_triangles() {
        let primitive = GltfPrimitive::default();
        assert_eq!(primitive.mode, 4);
        assert!(primitive.attributes.is_empty());
        assert_eq!(primitive.indices, None);
        assert_eq!(primitive.material, None);
    }

    fn named_mesh(names: &[&str]) -> GltfMesh {
        GltfMesh {
            name: None,
            primitives: Vec::new(),
            target_names: names.iter().map(|name| name.to_string()).collect(),
        }
    }

    /// `extras.targetNames` is author data with no schema: a missing, short,
    /// empty or repeated entry must never put the wrong name on a target.
    #[test]
    fn mesh_target_names_follow_the_documented_fallback_policy() {
        let named = named_mesh(&["FACIAL_JawOpen", "FACIAL_Viseme_AA"]);
        assert_eq!(named.target_name(0), Some("FACIAL_JawOpen"));
        assert_eq!(named.target_name(1), Some("FACIAL_Viseme_AA"));
        // Short list: the target past the end has no name.
        assert_eq!(named.target_name(2), None);
        // Absent list.
        assert_eq!(named_mesh(&[]).target_name(0), None);

        // A repeated name belongs to its first target only; the later one
        // must fall back instead of overwriting the first track.
        let duplicate = named_mesh(&["FACIAL_AA", "FACIAL_AA"]);
        assert_eq!(duplicate.target_name(0), Some("FACIAL_AA"));
        assert_eq!(duplicate.target_name(1), None);

        // An empty (non-string) entry is skipped positionally: target 2 keeps
        // its own name.
        let gapped = named_mesh(&["FACIAL_AA", "", "FACIAL_U"]);
        assert_eq!(gapped.target_name(1), None);
        assert_eq!(gapped.target_name(2), Some("FACIAL_U"));
    }

    /// A quad sharing its four corners between two triangles.
    fn quad_document(mode: u32, indexed: bool) -> GltfDocument {
        GltfDocument {
            asset: GltfAsset::default(),
            scene: None,
            scenes: Vec::new(),
            nodes: Vec::new(),
            meshes: vec![GltfMesh {
                name: None,
                primitives: vec![GltfPrimitive {
                    attributes: vec![("POSITION".to_string(), 0)],
                    indices: indexed.then_some(1),
                    material: None,
                    mode,
                }],
                target_names: Vec::new(),
            }],
            accessors: vec![
                accessor(4, AccessorType::Vec3, ComponentType::Float),
                accessor(6, AccessorType::Scalar, ComponentType::UnsignedShort),
            ],
            buffer_views: Vec::new(),
            buffers: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
            skins: Vec::new(),
            animations: Vec::new(),
        }
    }

    /// The index accessor, not `POSITION`, is what a draw call consumes: four
    /// shared corners with six indices are two triangles, and counting positions
    /// alone reported one.
    #[test]
    fn triangle_count_uses_the_index_accessor_of_an_indexed_primitive() {
        assert_eq!(quad_document(4, true).total_triangle_count(), 2);
        // Unindexed falls back to POSITION, so four corners are one whole
        // triangle and the trailing vertex contributes nothing.
        assert_eq!(quad_document(4, false).total_triangle_count(), 1);
    }

    /// Only a triangle list divides by three; strips and fans emit `count - 2`
    /// triangles and every other mode emits none, so counting `count / 3`
    /// everywhere over-reports a strip and invents triangles for points.
    #[test]
    fn triangle_count_follows_the_primitive_mode() {
        assert_eq!(quad_document(5, true).total_triangle_count(), 4);
        assert_eq!(quad_document(6, true).total_triangle_count(), 4);
        assert_eq!(quad_document(0, true).total_triangle_count(), 0);
        assert_eq!(quad_document(1, true).total_triangle_count(), 0);
    }

    /// Accessor counts live in `usize`, so summing per-primitive triangle
    /// counts used to overflow: a debug panic / release wrap for a document
    /// that merely declares a huge count on one shared accessor.
    #[test]
    fn triangle_count_saturates_instead_of_overflowing() {
        let mut doc = quad_document(4, true);
        doc.accessors[1] = accessor(usize::MAX, AccessorType::Scalar, ComponentType::UnsignedShort);
        doc.meshes[0].primitives = (0..4).map(|_| doc.meshes[0].primitives[0].clone()).collect();
        assert_eq!(doc.total_triangle_count(), usize::MAX);
    }

    /// The same overflow, reached the way a hostile file reaches it: through
    /// the loader. `2^63` is below `usize::MAX as f64` so `as_usize` accepts
    /// it, and SCALAR/u8 keeps `count * element size` inside `usize`.
    #[test]
    fn a_hostile_document_count_saturates_through_the_loader() {
        let primitive = r#"{"attributes":{"POSITION":0}}"#;
        let primitives = [primitive; 7].join(",");
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"accessors":[{{"componentType":5121,"count":9223372036854775808,"type":"SCALAR"}}],"meshes":[{{"primitives":[{primitives}]}}]}}"#
        );
        let model = crate::loader::load_gltf_from_bytes(&json, Vec::new())
            .expect("the document is structurally valid");
        assert_eq!(model.document.total_triangle_count(), usize::MAX);
    }

    fn extras(text: &str) -> GltfMaterialExtras {
        GltfMaterialExtras::from_json(Some(&crate::json::parse_json(text).unwrap()))
    }

    /// `extras` is author data, so every wrong type must fall back to the
    /// renderer default rather than being partially interpreted.
    #[test]
    fn material_extras_parse_only_finite_well_typed_values() {
        assert_eq!(extras(r#"{"detail_scale":4}"#).detail_scale, Some([4.0, 4.0]));
        assert_eq!(extras(r#"{"detail_scale":[4,2]}"#).detail_scale, Some([4.0, 2.0]));
        assert_eq!(extras(r#"{"detail_scale":[4]}"#).detail_scale, None);
        assert_eq!(extras(r#"{"detail_scale":[4,2,1]}"#).detail_scale, None);
        assert_eq!(extras(r#"{"detail_scale":"4"}"#).detail_scale, None);
        assert_eq!(extras(r#"{"detail_scale":true}"#).detail_scale, None);
        // Finite as f64, but the f32 narrowing would be an infinity.
        assert_eq!(extras(r#"{"detail_scale":1e300}"#).detail_scale, None);
        assert_eq!(extras(r#"{"detail_scale":[1e300,1]}"#).detail_scale, None);

        assert_eq!(extras(r#"{"wrinkle_strength":0.25}"#).wrinkle_strength, Some(0.25));
        assert_eq!(extras(r#"{"wrinkle_strength":"0.25"}"#).wrinkle_strength, None);
        assert_eq!(extras(r#"{"wrinkle_strength":1e300}"#).wrinkle_strength, None);
        assert_eq!(extras(r#"{"wrinkle_strength":[0.25]}"#).wrinkle_strength, None);

        assert_eq!(GltfMaterialExtras::from_json(None), GltfMaterialExtras::default());
        // `extras` itself not an object: nothing to read.
        let not_an_object = JsonValue::Array(vec![JsonValue::Number(1.0)]);
        assert_eq!(GltfMaterialExtras::from_json(Some(&not_an_object)), GltfMaterialExtras::default());
    }

    /// A caller can hand-build a `JsonValue` with non-finite numbers even
    /// though the parser never produces one; they must not enter a UV factor.
    #[test]
    fn material_extras_reject_non_finite_numbers_from_any_source() {
        let nan_scale = JsonValue::Object(vec![(
            "detail_scale".to_string(),
            JsonValue::Array(vec![JsonValue::Number(f64::NAN), JsonValue::Number(1.0)]),
        )]);
        assert_eq!(GltfMaterialExtras::from_json(Some(&nan_scale)).detail_scale, None);

        let inf_wrinkle = JsonValue::Object(vec![(
            "wrinkle_strength".to_string(),
            JsonValue::Number(f64::INFINITY),
        )]);
        assert_eq!(GltfMaterialExtras::from_json(Some(&inf_wrinkle)).wrinkle_strength, None);
    }

    /// An array with exactly two numbers but a non-number between them is
    /// still a malformed value: the documented shape is `[x, y]`.
    #[test]
    fn material_extras_do_not_filter_junk_out_of_the_axis_array() {
        assert_eq!(extras(r#"{"detail_scale":[4,"junk",2]}"#).detail_scale, None);
    }
}
