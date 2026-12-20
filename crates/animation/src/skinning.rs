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
            // Negative shares are as unusable as non-finite ones: skinning is
            // a convex combination, and one negative weight can cancel the
            // others while still summing to one.
            if !w.weight.is_finite() || w.weight < 0.0 {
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
/// `matrices` or carries a non-finite weight is ignored. The remaining weights
/// are renormalised before they are accumulated, so asset weights that do not
/// sum to one (or overflow an `f32` sum) still produce a convex combination
/// instead of drifting or overflowing the vertex. A vertex with no applicable
/// influence keeps its `base_positions` value, so truncated or mismatched
/// asset data degrades to the bind pose instead of panicking.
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

        let total: f64 = influence
            .weights
            .iter()
            .filter(|w| w.weight.is_finite() && w.weight > 0.0)
            .filter(|w| matrices.get(w.bone_index as usize).is_some())
            .map(|w| f64::from(w.weight))
            .sum();
        if total <= 0.0 {
            out_positions[i] = base;
            continue;
        }

        let mut accumulated = Vec3::ZERO;
        for w in &influence.weights {
            if !w.weight.is_finite() || w.weight <= 0.0 {
                continue;
            }
            let Some(m) = matrices.get(w.bone_index as usize) else {
                continue;
            };
            let weight = (f64::from(w.weight) / total) as f32;
            accumulated += m.transform_point(base) * weight;
        }
        out_positions[i] = accumulated;
    }
}

/// Applies skinning to normals, in place.
///
/// The normal matrix should be the inverse transpose of the skinning matrix to
/// survive non-uniform scale. Recomputing an inverse per vertex is far too
/// costly, so this uses the same 3×3 rotation block — which is exact whenever
/// the bone's scale is uniform (the overwhelmingly common case).
///
/// Buffer bounds, weight renormalisation and unusable influences follow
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

        let total: f64 = influence
            .weights
            .iter()
            .filter(|w| w.weight.is_finite() && w.weight > 0.0)
            .filter(|w| matrices.get(w.bone_index as usize).is_some())
            .map(|w| f64::from(w.weight))
            .sum();
        if total <= 0.0 {
            out_normals[i] = base;
            continue;
        }

        let mut accumulated = Vec3::ZERO;
        for w in &influence.weights {
            if !w.weight.is_finite() || w.weight <= 0.0 {
                continue;
            }
            let Some(m) = matrices.get(w.bone_index as usize) else {
                continue;
            };
            let weight = (f64::from(w.weight) / total) as f32;
            accumulated += m.transform_vector(base) * weight;
        }
        out_normals[i] = accumulated.normalize();
    }
}

/// Convenience wrapper: skin both positions and normals.
///
/// Allocates two exact-size vectors, one per output. Hot paths should
/// preallocate and call [`apply_skinning_positions`] and
/// [`apply_skinning_normals`] with their own buffers instead.
#[must_use]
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
///
/// Asset matrices are not guaranteed to be rigid transforms, or even finite.
/// Every returned component is therefore sanitised: a non-finite entry reads
/// as zero, a column length saturates at `f32::MAX` instead of overflowing,
/// and the rotation is always a finite unit quaternion (`Quat::IDENTITY` when
/// the matrix has no recoverable rotation).
pub fn decompose_matrix(m: &Mat4) -> (Vec3, Quat, Vec3) {
    let finite_or_zero = |value: f32| if value.is_finite() { value } else { 0.0 };
    let translation = Vec3::new(
        finite_or_zero(m.m[12]),
        finite_or_zero(m.m[13]),
        finite_or_zero(m.m[14]),
    );

    // Column lengths give the scale; averaging lateral and vertical is a
    // deliberate approximation that assumes near-uniform scale. Accumulated
    // in f64 so a column of huge-but-finite entries cannot overflow to
    // infinity, then saturated into f32.
    let column_length = |x: f32, y: f32, z: f32| {
        let length = (x as f64).hypot(y as f64).hypot(z as f64);
        if length.is_finite() {
            length.min(f64::from(f32::MAX)) as f32
        } else {
            0.0
        }
    };
    let sx = column_length(m.m[0], m.m[1], m.m[2]);
    let sy = column_length(m.m[4], m.m[5], m.m[6]);
    let sz = column_length(m.m[8], m.m[9], m.m[10]);
    let scale = Vec3::new(sx, sy, sz);

    // Normalised 3×3 block -> quaternion (Shepperd's method). Each column is
    // divided by its own length: a collapsed or non-finite axis only makes its
    // own column unusable, and falling back to a shared denominator for all
    // three would rescale the valid columns and lose the rotation with them.
    let denominator = |length: f32| if length > 0.0 { length } else { 1.0 };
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
    // A collapsed basis yields a zero (or NaN) quaternion; `normalize` keeps
    // it as-is, so reject it explicitly rather than hand callers a "rotation"
    // that is not one.
    let rotation = if rotation.x.is_finite()
        && rotation.y.is_finite()
        && rotation.z.is_finite()
        && rotation.w.is_finite()
        && rotation.length() > 0.0
    {
        rotation.normalize()
    } else {
        Quat::IDENTITY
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

    // -- Hostile-input sweep ------------------------------------------------
    //
    // Asset-shaped data is adversarial by accident: quantised weights, a
    // truncated buffer, a bone index from a partially recovered skeleton. The
    // sweep below drives the public skinning entry points with deterministic
    // hostile combinations and asserts totality (no panic), bounded output
    // (never larger than the caller's buffers) and finiteness for finite
    // inputs. A fixed xorshift seed makes every failure reproduce exactly.

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next() as usize) % values.len()]
        }

        fn below(&mut self, bound: usize) -> usize {
            if bound == 0 {
                0
            } else {
                (self.next() as usize) % bound
            }
        }
    }

    fn finite_vec(v: Vec3, context: &str) {
        assert!(
            v.x.is_finite() && v.y.is_finite() && v.z.is_finite(),
            "{context}: {v:?}"
        );
    }

    /// Every hostile weight combination must leave a vertex finite: the
    /// accumulated result is a weighted average, so a huge-but-finite weight
    /// must not overflow to infinity and a NaN must not poison the vertex.
    #[test]
    fn skinning_stays_finite_for_hostile_weights() {
        let mut rng = Rng::new(0x5EED_5EED);
        let weights = [
            0.0,
            -0.0,
            1.0,
            0.5,
            2.0,
            1.0e-30,
            1.0e30,
            3.0e38,
            -1.0,
            -3.0e38,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        let matrices = [
            Mat4::IDENTITY,
            translation(2.0, -1.0, 0.5),
            Mat4::IDENTITY.rotate(Quat::from_axis_angle(Vec3::UP, 0.9)),
            Mat4::IDENTITY.scale(Vec3::new(2.0, 3.0, 4.0)),
        ];
        let bases = [
            Vec3::ZERO,
            Vec3::ONE,
            Vec3::new(-4.0, 2.5, 7.0),
            Vec3::new(1.0e6, -1.0e6, 1.0e6),
        ];

        for case in 0..512 {
            let bone_count = rng.below(8);
            let vertices = rng.below(8);
            let mut skin = Skin::new(Vec::with_capacity(vertices));
            for _ in 0..vertices {
                let mut influences = VertexInfluences::default();
                for _ in 0..4 {
                    // Bone indices deliberately reach just past the palette.
                    let bone = rng.below(bone_count + 2) as u16;
                    influences.push(bone, rng.pick(&weights));
                }
                skin.influences.push(influences);
            }
            let matrix_count = rng.below(6);
            let palette: Vec<Mat4> = (0..matrix_count).map(|_| rng.pick(&matrices)).collect();
            let base: Vec<Vec3> = (0..rng.below(10)).map(|_| rng.pick(&bases)).collect();
            let out_len = rng.below(10);
            let sentinel = Vec3::new(7.0, 8.0, 9.0);
            let mut positions = vec![sentinel; out_len];
            let mut normals = vec![sentinel; out_len];

            apply_skinning_positions(&skin, &base, &palette, &mut positions);
            apply_skinning_normals(&skin, &base, &palette, &mut normals);

            let count = skin.influences.len().min(base.len()).min(out_len);
            for i in 0..out_len {
                if i < count {
                    finite_vec(positions[i], &format!("case {case} position {i}"));
                    finite_vec(normals[i], &format!("case {case} normal {i}"));
                } else {
                    assert_eq!(positions[i], sentinel, "case {case}: wrote past the mesh");
                    assert_eq!(normals[i], sentinel, "case {case}: wrote past the mesh");
                }
            }
        }
    }

    /// `normalize` must always produce a convex combination or reject the
    /// vertex entirely: zero weights, never negatives, never NaN, and a sum of
    /// either 0 or exactly 1.
    #[test]
    fn influence_normalisation_is_a_convex_combination_or_rejection() {
        let mut rng = Rng::new(0x00C0_FFEE);
        let weights = [
            0.0,
            1.0,
            2.0,
            0.25,
            1.0e30,
            3.0e38,
            -3.0e38,
            -1.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        for case in 0..512 {
            let mut influences = VertexInfluences::default();
            for _ in 0..rng.below(8) {
                influences.push(rng.below(6) as u16, rng.pick(&weights));
            }
            // Half the cases also write the public array directly, as a
            // copied-in asset buffer would: negative and non-finite entries
            // must be sanitised too, not only what `push` accepted.
            if rng.below(2) == 0 {
                let slot = rng.below(MAX_INFLUENCES);
                influences.weights[slot] = BoneWeight {
                    bone_index: rng.below(6) as u16,
                    weight: rng.pick(&weights),
                };
            }
            influences.normalize();

            let mut sum = 0.0f64;
            for w in &influences.weights {
                assert!(w.weight.is_finite(), "case {case}: {w:?}");
                assert!(w.weight >= 0.0, "case {case}: negative weight {w:?}");
                sum += f64::from(w.weight);
            }
            assert!(
                sum == 0.0 || (sum - 1.0).abs() < 1.0e-5,
                "case {case}: sum {sum} is neither rejected nor normalised"
            );
            assert!(
                influences.influence_count() <= MAX_INFLUENCES,
                "case {case}: more influences than the vertex layout holds"
            );
        }
    }

    /// A hostile matrix must not escape `decompose_matrix` as a NaN or a
    /// non-unit "rotation": callers feed the result straight into bind poses.
    #[test]
    fn decompose_matrix_is_total_for_hostile_matrices() {
        let mut rng = Rng::new(0x0BAD_CAFE);
        let entries = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            1.0e-30,
            1.0e30,
            f32::MAX,
            -f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for case in 0..512 {
            let mut m = Mat4::IDENTITY;
            for entry in &mut m.m {
                *entry = rng.pick(&entries);
            }
            let (translation, rotation, scale) = decompose_matrix(&m);

            finite_vec(translation, &format!("case {case} translation"));
            finite_vec(scale, &format!("case {case} scale"));
            let length = rotation.length();
            assert!(
                rotation.x.is_finite()
                    && rotation.y.is_finite()
                    && rotation.z.is_finite()
                    && rotation.w.is_finite()
                    && (length - 1.0).abs() < 1.0e-4,
                "case {case}: rotation {rotation:?} (length {length}) is not a unit rotation"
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

    // -- Allocation probe ---------------------------------------------------
    //
    // `apply_skinning` is the allocating convenience wrapper. Counting is per
    // thread and off until a pin enables it, so the other tests running in
    // parallel in this process are unaffected.

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation() {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation();
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static COUNTING_ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        let count = ALLOCATION_COUNT.with(Cell::get);
        (value, count)
    }

    /// The wrapper's allocation is real and exactly one buffer per output;
    /// the out-parameter path allocates nothing once its buffers exist.
    #[test]
    fn apply_skinning_allocates_two_buffers_and_the_out_parameter_path_none() {
        let skin = Skin::new(vec![influence(0, 0.5), influence(1, 0.5)]);
        let matrices = vec![translation(1.0, 2.0, 3.0), Mat4::identity()];
        let base = [Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)];
        let normals = [Vec3::UP, Vec3::new(1.0, 0.0, 0.0)];

        // Warm up the thread-local probe before measuring.
        let _ = measure_allocations(|| apply_skinning(&skin, &base, &normals, &matrices));

        let ((pos, nor), allocations) =
            measure_allocations(|| apply_skinning(&skin, &base, &normals, &matrices));
        assert_eq!(
            allocations, 2,
            "the wrapper allocates exactly one Vec per output"
        );

        let mut out_positions = vec![Vec3::ZERO; base.len()];
        let mut out_normals = vec![Vec3::ZERO; normals.len()];
        let ((), allocations) = measure_allocations(|| {
            apply_skinning_positions(&skin, &base, &matrices, &mut out_positions);
            apply_skinning_normals(&skin, &normals, &matrices, &mut out_normals);
        });
        assert_eq!(
            allocations, 0,
            "preallocated output buffers must not touch the heap"
        );
        assert_eq!((pos, nor), (out_positions, out_normals));
    }
}
