//! Linear blend skinning.
//!
//! For each vertex:
//!
//! ```text
//! v' = Σ_i w_i * (M_i * v)
//! ```
//!
//! where `M_i = bind_model_i * inverse_bind_i` is the bone's skinning matrix.
//! Each vertex's weights must sum to 1 for the result to stay rigid; the
//! normal is transformed by the same matrices (ignoring the non-uniform scale
//! correction, which is only visible with strong scaling).

use ow_math::{Mat4, Quat, Transform, Vec3};

/// Skinning weight for one bone influence on a vertex.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneWeight {
    pub bone_index: u16,
    pub weight: f32,
}

/// Per-vertex skinning data: up to `MAX_INFLUENCES` bone weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VertexInfluences {
    pub weights: [BoneWeight; MAX_INFLUENCES],
}

/// Number of bone influences per vertex. Four is conventional: it fits the
/// common 8-float vertex attribute layout (2× RGBA16) and covers almost every
/// real mesh, and any extra influences can be baked into the closest ones.
pub const MAX_INFLUENCES: usize = 4;

impl Default for VertexInfluences {
    fn default() -> Self {
        Self {
            weights: [BoneWeight {
                bone_index: 0,
                weight: 0.0,
            }; MAX_INFLUENCES],
        }
    }
}

impl VertexInfluences {
    /// Adds an influence, replacing the weakest existing one when full.
    pub fn push(&mut self, bone_index: u16, weight: f32) {
        let w = weight.max(0.0);

        // If already present, just accumulate.
        for slot in &mut self.weights {
            if slot.bone_index == bone_index {
                slot.weight += w;
                return;
            }
        }

        // Otherwise find the weakest slot and overwrite it if the new weight
        // is stronger — this keeps the N most significant influences.
        let mut weakest = 0usize;
        for i in 1..MAX_INFLUENCES {
            if self.weights[i].weight < self.weights[weakest].weight {
                weakest = i;
            }
        }
        if w > self.weights[weakest].weight {
            self.weights[weakest] = BoneWeight { bone_index, weight: w };
        }
    }

    /// Renormalises the weights so they sum to exactly 1. Meshes that come in
    /// with non-normalised weights (common after quantisation) would otherwise
    /// drift vertices away from the bind pose.
    ///
    /// Non-finite weights are dropped first: one NaN out of a quantised buffer
    /// would otherwise spread to every influence on the vertex. The sum is
    /// accumulated in `f64` because four weights near `f32::MAX` overflow an
    /// `f32` sum to infinity, which would zero every weight out instead of
    /// scaling them.
    pub fn normalize(&mut self) {
        for w in &mut self.weights {
            if !w.weight.is_finite() {
                w.weight = 0.0;
            }
        }
        let sum: f64 = self.weights.iter().map(|w| f64::from(w.weight)).sum();
        if sum <= 1e-8 {
            return;
        }
        let inv = 1.0 / sum;
        for w in &mut self.weights {
            w.weight = (f64::from(w.weight) * inv) as f32;
        }
    }

    pub fn influence_count(&self) -> usize {
        self.weights.iter().filter(|w| w.weight > 0.0).count()
    }

    pub fn total_weight(&self) -> f32 {
        self.weights.iter().map(|w| w.weight).sum()
    }
}

/// A skinned mesh: vertices plus the skeleton driving them.
#[derive(Debug, Clone)]
pub struct Skin {
    /// One entry per vertex.
    pub influences: Vec<VertexInfluences>,
}

impl Skin {
    pub fn new(influences: Vec<VertexInfluences>) -> Self {
        Self { influences }
    }

    pub fn vertex_count(&self) -> usize {
        self.influences.len()
    }

    /// Renormalises every vertex's weights.
    pub fn normalize_all(&mut self) {
        for v in &mut self.influences {
            v.normalize();
        }
    }
}

/// Computes `bind_model * inverse_bind` for every bone — the matrices that
/// carry a vertex from bind-pose bone space into the current animated pose.
///
/// Both arguments are in the skeleton's native `Transform` form, matching the
/// bone hierarchy's own data, and are converted to matrices here.
pub fn compute_skinning_matrices(
    bind_model: &[Transform],
    inverse_bind: &[Transform],
) -> Vec<Mat4> {
    bind_model
        .iter()
        .zip(inverse_bind.iter())
        .map(|(model, inv_bind)| model.to_mat4() * inv_bind.to_mat4())
        .collect()
}

/// Flattens skinning matrices into a contiguous float buffer suitable for GPU uniform arrays.
pub fn pack_skinning_matrices_flat(matrices: &[Mat4], out: &mut [f32]) {
    for (i, m) in matrices.iter().enumerate() {
        let offset = i * 16;
        if offset + 16 <= out.len() {
            out[offset..offset + 16].copy_from_slice(&m.m);
        }
    }
}

/// Applies skinning to positions, in place.
///
/// Every buffer length is respected: vertices past the end of `base_positions`
/// or `out_positions` are skipped, and an influence that names a bone outside
/// `matrices` or carries a non-finite weight is ignored. A vertex with no
/// applicable influence keeps its `base_positions` value, so truncated or
/// mismatched asset data degrades to the bind pose instead of panicking.
pub fn apply_skinning_positions(
    skin: &Skin,
    base_positions: &[Vec3],
    matrices: &[Mat4],
    out_positions: &mut [Vec3],
) {
    let count = skin
        .influences
        .len()
        .min(base_positions.len())
        .min(out_positions.len());
    for (i, influence) in skin.influences.iter().take(count).enumerate() {
        let base = base_positions[i];

        let mut accumulated = Vec3::ZERO;
        let mut applied = false;
        for w in &influence.weights {
            if !w.weight.is_finite() || w.weight <= 0.0 {
                continue;
            }
            let Some(m) = matrices.get(w.bone_index as usize) else {
                continue;
            };
            accumulated += m.transform_point(base) * w.weight;
            applied = true;
        }
        out_positions[i] = if applied { accumulated } else { base };
    }
}

/// Applies skinning to normals, in place.
///
/// The normal matrix should be the inverse transpose of the skinning matrix to
/// survive non-uniform scale. Recomputing an inverse per vertex is far too
/// costly, so this uses the same 3×3 rotation block — which is exact whenever
/// the bone's scale is uniform (the overwhelmingly common case).
///
/// Buffer bounds and unusable influences follow
/// [`apply_skinning_positions`]: a vertex with no applicable influence keeps
/// its `base_normals` value.
pub fn apply_skinning_normals(
    skin: &Skin,
    base_normals: &[Vec3],
    matrices: &[Mat4],
    out_normals: &mut [Vec3],
) {
    let count = skin
        .influences
        .len()
        .min(base_normals.len())
        .min(out_normals.len());
    for (i, influence) in skin.influences.iter().take(count).enumerate() {
        let base = base_normals[i];

        let mut accumulated = Vec3::ZERO;
        let mut applied = false;
        for w in &influence.weights {
            if !w.weight.is_finite() || w.weight <= 0.0 {
                continue;
            }
            let Some(m) = matrices.get(w.bone_index as usize) else {
                continue;
            };
            accumulated += m.transform_vector(base) * w.weight;
            applied = true;
        }
        out_normals[i] = if applied {
            accumulated.normalize()
        } else {
            base
        };
    }
}

/// Convenience wrapper: skin both positions and normals.
pub fn apply_skinning(
    skin: &Skin,
    base_positions: &[Vec3],
    base_normals: &[Vec3],
    matrices: &[Mat4],
) -> (Vec<Vec3>, Vec<Vec3>) {
    let mut pos = vec![Vec3::ZERO; base_positions.len()];
    let mut nor = vec![Vec3::ZERO; base_normals.len()];
    apply_skinning_positions(skin, base_positions, matrices, &mut pos);
    apply_skinning_normals(skin, base_normals, matrices, &mut nor);
    (pos, nor)
}

/// Total warp magnitude: the largest distance a vertex moved from its bind
/// pose position. Useful to detect badly skinned meshes and to decide when a
/// skinned mesh must be re-uploaded to the GPU.
pub fn total_warp(base: &[Vec3], deformed: &[Vec3]) -> f32 {
    base.iter()
        .zip(deformed.iter())
        .map(|(b, d)| (*d - *b).length())
        .fold(0.0f32, f32::max)
}

/// A bone's rotation and translation extracted from a matrix, used when
/// importing or re-exporting poses.
pub fn decompose_matrix(m: &Mat4) -> (Vec3, Quat, Vec3) {
    let translation = Vec3::new(m.m[12], m.m[13], m.m[14]);

    // Column lengths give the scale; averaging lateral and vertical is a
    // deliberate approximation that assumes near-uniform scale.
    let sx = Vec3::new(m.m[0], m.m[1], m.m[2]).length();
    let sy = Vec3::new(m.m[4], m.m[5], m.m[6]).length();
    let sz = Vec3::new(m.m[8], m.m[9], m.m[10]).length();
    let scale = Vec3::new(sx, sy, sz);

    // Normalised 3×3 block -> quaternion (Shepperd's method). Each column is
    // divided by its own length: a collapsed or non-finite axis only makes its
    // own column unusable, and falling back to a shared denominator for all
    // three would rescale the valid columns and lose the rotation with them.
    let denominator = |length: f32| if length.is_finite() && length > 0.0 { length } else { 1.0 };
    let (sx, sy, sz) = (denominator(sx), denominator(sy), denominator(sz));
    let r = [
        [m.m[0] / sx, m.m[4] / sx, m.m[8] / sx],
        [m.m[1] / sy, m.m[5] / sy, m.m[9] / sy],
        [m.m[2] / sz, m.m[6] / sz, m.m[10] / sz],
    ];

    let trace = r[0][0] + r[1][1] + r[2][2];
    // Shepperd's method. `Quat::new` takes (x, y, z, w) — putting w first
    // silently produces a plausible-looking but wrong rotation.
    //
    // The numeric factors are the inverses of what the textbook formulas print:
    // in the trace branch `s = 1/(4w)` so the components multiply, while in the
    // off-diagonal branches `s = 4*q_largest` so the divisions stay divisions.
    let rotation = if trace > 0.0 {
        let s = 0.5 / (trace + 1.0).sqrt();
        Quat::new(
            (r[2][1] - r[1][2]) * s,
            (r[0][2] - r[2][0]) * s,
            (r[1][0] - r[0][1]) * s,
            0.25 / s,
        )
        .normalize()
    } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
        let s = 2.0 * (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt();
        Quat::new(
            0.25 * s,
            (r[0][1] + r[1][0]) / s,
            (r[0][2] + r[2][0]) / s,
            (r[1][2] - r[2][1]) / s,
        )
        .normalize()
    } else if r[1][1] > r[2][2] {
        let s = 2.0 * (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt();
        Quat::new(
            (r[0][1] + r[1][0]) / s,
            0.25 * s,
            (r[1][2] + r[2][1]) / s,
            (r[0][2] - r[2][0]) / s,
        )
        .normalize()
    } else {
        let s = 2.0 * (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt();
        Quat::new(
            (r[0][2] + r[2][0]) / s,
            (r[1][2] + r[2][1]) / s,
            0.25 * s,
            (r[0][1] - r[1][0]) / s,
        )
        .normalize()
    };

    (translation, rotation, scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn influence(bone_index: u16, weight: f32) -> VertexInfluences {
        let mut influences = VertexInfluences::default();
        influences.weights[0] = BoneWeight { bone_index, weight };
        influences
    }

    fn translation(x: f32, y: f32, z: f32) -> Mat4 {
        Transform {
            position: Vec3::new(x, y, z),
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
        .to_mat4()
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    /// A skin may describe more vertices than the mesh buffers hold (a
    /// truncated or mismatched asset). The extra influences must be ignored
    /// rather than indexed out of bounds.
    #[test]
    fn skinning_skips_vertices_the_mesh_does_not_own() {
        let skin = Skin::new(vec![influence(0, 1.0), influence(0, 1.0)]);
        let matrices = vec![translation(5.0, 0.0, 0.0)];
        let base = [Vec3::ZERO];
        let mut out = [Vec3::new(9.0, 9.0, 9.0)];

        apply_skinning_positions(&skin, &base, &matrices, &mut out);

        assert!(near(out[0], Vec3::new(5.0, 0.0, 0.0)), "{:?}", out[0]);
    }

    /// An influence naming a bone outside the matrix slice is asset data we
    /// cannot honour; the vertex keeps its bind position instead of panicking.
    #[test]
    fn skinning_positions_fall_back_when_a_bone_is_missing() {
        let skin = Skin::new(vec![influence(7, 1.0)]);
        let matrices = vec![translation(5.0, 0.0, 0.0)];
        let base = [Vec3::new(1.0, 2.0, 3.0)];
        let mut out = [Vec3::ZERO];

        apply_skinning_positions(&skin, &base, &matrices, &mut out);

        assert_eq!(out[0], base[0]);
    }

    #[test]
    fn skinning_normals_fall_back_when_a_bone_is_missing() {
        let skin = Skin::new(vec![influence(9, 1.0)]);
        let matrices = vec![Mat4::identity()];
        let base = [Vec3::new(0.0, 1.0, 0.0)];
        let mut out = [Vec3::ZERO];

        apply_skinning_normals(&skin, &base, &matrices, &mut out);

        assert_eq!(out[0], base[0]);
    }

    /// NaN/infinite weights come out of quantised asset data; they must not
    /// poison the vertex when a finite influence is also present.
    #[test]
    fn skinning_ignores_non_finite_weights() {
        let mut nan = VertexInfluences::default();
        nan.weights[0] = BoneWeight { bone_index: 0, weight: f32::NAN };
        nan.weights[1] = BoneWeight { bone_index: 0, weight: 1.0 };
        let mut infinite = VertexInfluences::default();
        infinite.weights[0] = BoneWeight { bone_index: 0, weight: f32::INFINITY };
        infinite.weights[1] = BoneWeight { bone_index: 0, weight: 1.0 };

        let skin = Skin::new(vec![nan, infinite]);
        let matrices = vec![translation(5.0, 0.0, 0.0)];
        let base = [Vec3::ZERO, Vec3::ZERO];
        let mut out = [Vec3::ZERO; 2];

        apply_skinning_positions(&skin, &base, &matrices, &mut out);

        assert!(near(out[0], Vec3::new(5.0, 0.0, 0.0)), "{:?}", out[0]);
        assert!(near(out[1], Vec3::new(5.0, 0.0, 0.0)), "{:?}", out[1]);
    }

    #[test]
    fn vertex_influences_drop_non_finite_weights_when_normalising() {
        let mut influences = VertexInfluences::default();
        influences.weights[0] = BoneWeight { bone_index: 0, weight: f32::NAN };
        influences.weights[1] = BoneWeight { bone_index: 1, weight: 3.0 };

        influences.normalize();

        assert_eq!(influences.weights[0].weight, 0.0);
        assert!((influences.weights[1].weight - 1.0).abs() < 1e-6);
    }

    /// Two weights near `f32::MAX` overflow an f32 sum to infinity; the
    /// normalisation must still divide them, not zero them out.
    #[test]
    fn vertex_influences_normalise_huge_weights() {
        let mut influences = VertexInfluences::default();
        influences.weights[0] = BoneWeight { bone_index: 0, weight: 3.0e38 };
        influences.weights[1] = BoneWeight { bone_index: 1, weight: 3.0e38 };

        influences.normalize();

        assert!((influences.weights[0].weight - 0.5).abs() < 1e-5);
        assert!((influences.weights[1].weight - 0.5).abs() < 1e-5);
    }

    #[test]
    fn compute_skinning_matrices_uses_the_shortest_input() {
        let bind = [Transform::identity(), Transform::identity()];
        let inverse_bind = [Transform::identity()];

        assert_eq!(compute_skinning_matrices(&bind, &inverse_bind).len(), 1);
    }

    #[test]
    fn pack_skinning_matrices_leaves_a_short_buffer_untouched() {
        let matrices = vec![Mat4::identity(), Mat4::identity()];
        let mut out = [7.0f32; 20];

        pack_skinning_matrices_flat(&matrices, &mut out);

        assert_eq!(out[0], 1.0);
        assert_eq!(out[16], 7.0, "the second matrix does not fit");
    }

    #[test]
    fn decompose_matrix_round_trips_a_rigid_transform() {
        let source = Transform {
            position: Vec3::new(0.5, -1.0, 2.0),
            rotation: Quat::from_euler(0.1, -0.4, 0.9),
            scale: Vec3::new(2.0, 2.0, 2.0),
        };

        let (translation, rotation, scale) = decompose_matrix(&source.to_mat4());

        assert!(near(translation, source.position), "{translation:?}");
        assert!(near(scale, source.scale), "{scale:?}");
        for probe in [
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
        ] {
            assert!(
                near(rotation.rotate_vector(probe), source.rotation.rotate_vector(probe)),
                "rotated {probe:?} to {:?}",
                rotation.rotate_vector(probe)
            );
        }
    }

    /// A collapsed `x` axis zeroes the first matrix column. The remaining
    /// columns must still be normalised by their own lengths: a single shared
    /// fallback denominator scales the valid axes and loses the rotation.
    #[test]
    fn decompose_matrix_recovers_a_half_turn_when_one_axis_collapses() {
        let source = Transform {
            position: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_axis_angle(Vec3::new(0.0, 0.0, 1.0), PI),
            scale: Vec3::new(0.0, 2.0, 3.0),
        };

        let (translation, rotation, scale) = decompose_matrix(&source.to_mat4());

        assert!(near(translation, source.position), "{translation:?}");
        assert!(near(scale, Vec3::new(0.0, 2.0, 3.0)), "{scale:?}");
        assert!(
            near(
                rotation.rotate_vector(Vec3::new(1.0, 0.0, 0.0)),
                Vec3::new(-1.0, 0.0, 0.0)
            ),
            "half turn lost: {:?}",
            rotation.rotate_vector(Vec3::new(1.0, 0.0, 0.0))
        );
    }
}
