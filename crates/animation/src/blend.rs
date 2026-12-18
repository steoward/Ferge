//! Pose representation and the blending operations an engine runs per frame.
//!
//! A `Pose` holds local-space transforms plus the flags a blended pose needs
//! to carry: which bones are actually authored by a clip, so that additive
//! layers only affect the bones the layer touched.

use crate::morph::{sanitize_mask_weight, MorphWeights};
use crate::skeleton::Skeleton;
use crate::clip::ClipSample;
use ow_math::{Quat, Transform, Vec3};

/// A local-space pose: one transform per bone plus morph-target weights.
#[derive(Debug, Clone)]
pub struct Pose {
    pub locals: Vec<Transform>,
    pub morphs: MorphWeights,
}

impl Pose {
    pub fn identity(bone_count: usize) -> Self {
        Self {
            locals: vec![Transform::identity(); bone_count],
            morphs: MorphWeights::new(),
        }
    }

    pub fn from_clip(sample: &ClipSample) -> Self {
        Self {
            locals: sample.locals.clone(),
            morphs: sample.morphs.clone(),
        }
    }

    pub fn bone_count(&self) -> usize {
        self.locals.len()
    }

    /// Linear blend of two poses, bone by bone and morph by morph.
    ///
    /// Translation and scale are lerped, rotation is slerped, and morph
    /// weights are lerped with missing targets treated as zero. The factor is
    /// clamped to `0..=1` (NaN becomes 0) so the bone and morph halves obey
    /// one contract; [`cross_fade`] applies its own smoothstep on top.
    ///
    /// Bone locals truncate to the shorter pose; morphs are the union of both
    /// entry sets.
    pub fn blend(&self, other: &Self, t: f32) -> Self {
        let t = sanitize_factor(t);
        let locals = self
            .locals
            .iter()
            .zip(other.locals.iter())
            .map(|(a, b)| {
                Transform::new(
                    a.position.lerp(&b.position, t),
                    a.rotation.slerp(&b.rotation, t),
                    a.scale.lerp(&b.scale, t),
                )
            })
            .collect();
        Self {
            locals,
            morphs: self.morphs.blend(&other.morphs, t),
        }
    }
}

/// Clamps a blend/additive factor to `0..=1`; NaN collapses to 0 so a bad
/// parameter cannot poison a frame.
fn sanitize_factor(t: f32) -> f32 {
    if t.is_nan() {
        0.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

/// Free-function form of `Pose::blend`, for pipelines that keep poses in
/// separate buffers.
pub fn pose_blend(a: &Pose, b: &Pose, t: f32) -> Pose {
    a.blend(b, t)
}

/// Additive blending: `delta` is the difference between a (usually bind) pose
/// and a layer pose, scaled by `weight` and added onto `base`.
///
/// Only bones authored in `delta` receive the change; the rest of `base`
/// passes through untouched. This is how an engine layers a "look around"
/// additive animation over a locomotion clip without disturbing the legs.
///
/// The weight is sanitised when non-finite (NaN and `-inf` become 0, `+inf`
/// becomes 1); finite weights are not clamped, so bone transforms extrapolate
/// for weights outside `0..=1` while morph weights saturate in their
/// `0..=1` domain. Position and scale saturate at the finite `f32` range and
/// the rotation is normalised through a scale-safe path (a degenerate
/// quaternion falls back to the identity), so every finite input yields a
/// finite pose. Weight 0 is the exact identity overlay for bones, scale and
/// morphs alike. Bone locals truncate to the shorter pose; morphs are the
/// union of both entry sets.
pub fn pose_additive(base: &Pose, delta: &Pose, weight: f32) -> Pose {
    let weight = sanitize_additive_weight(weight);
    let locals = base
        .locals
        .iter()
        .zip(delta.locals.iter())
        .map(|(b, d)| {
            if weight == 0.0 {
                // Exact identity overlay: no arithmetic, so even a degenerate
                // layer cannot perturb the base.
                return *b;
            }

            // Rotational delta scaled by the weight; every step is scale-safe
            // and a degenerate quaternion gets a deterministic fallback.
            let rotation = additive_rotation(d.rotation, b.rotation, weight);

            Transform::new(
                Vec3::new(
                    additive_position(b.position.x, d.position.x, weight),
                    additive_position(b.position.y, d.position.y, weight),
                    additive_position(b.position.z, d.position.z, weight),
                ),
                rotation,
                Vec3::new(
                    additive_scale(b.scale.x, d.scale.x, weight),
                    additive_scale(b.scale.y, d.scale.y, weight),
                    additive_scale(b.scale.z, d.scale.z, weight),
                ),
            )
        })
        .collect();

    Pose {
        locals,
        morphs: base.morphs.additive(&delta.morphs, weight),
    }
}

/// Position is additive: `base + delta * weight`.
///
/// The sum is evaluated in `f64` and saturates at the finite `f32` range, so a
/// huge finite weight extrapolates without overflowing to infinity (which a
/// later blend would read as `inf - inf = NaN`).
fn additive_position(base: f32, delta: f32, weight: f32) -> f32 {
    saturate_f32(base as f64 + delta as f64 * weight as f64)
}

/// Whether a quaternion has no usable rotation: a zero or non-finite
/// component set carries no direction.
fn is_degenerate_rotation(q: Quat) -> bool {
    !(q.x.is_finite() && q.y.is_finite() && q.z.is_finite() && q.w.is_finite())
        || q.length() == 0.0
}

/// Normalises a quaternion, falling back to the identity when it carries no
/// direction (all-zero or non-finite components).
fn normalize_rotation(q: Quat) -> Quat {
    let n = q.normalize();
    if is_degenerate_rotation(n) {
        Quat::IDENTITY
    } else {
        n
    }
}

/// The additive rotation: `weight` times the rotation from `base` to `layer`,
/// applied on top of `base`.
///
/// Every step is scale-safe (operands are normalised before multiplying and
/// the weighted angle is reduced in `f64`). Degenerate inputs fall back
/// deterministically: a layer with no usable rotation leaves the base
/// untouched, and a base with no usable rotation is treated as the identity.
fn additive_rotation(layer: Quat, base: Quat, weight: f32) -> Quat {
    let base = normalize_rotation(base);
    if is_degenerate_rotation(layer) {
        return base;
    }
    let delta = normalize_rotation(normalize_rotation(layer) * base.conjugate());
    normalize_rotation(scaled_rotation(delta, weight) * base)
}

/// Rotates by `delta` `weight` times while staying finite for any finite
/// weight.
///
/// The quaternion half-angle is computed and reduced in `f64`, modulo π
/// because `q` and `-q` describe the same rotation. Extrapolating through
/// [`Quat::slerp`] directly computes `sin(inf) = NaN` once `weight * angle`
/// overflows `f32`; the reduced angle cannot.
fn scaled_rotation(delta: Quat, weight: f32) -> Quat {
    let q = normalize_rotation(delta);
    // Short arc: `q` and `-q` are the same rotation; keep `w >= 0`.
    let q = if q.w < 0.0 { q * -1.0 } else { q };
    let half = (q.w as f64).clamp(-1.0, 1.0).acos();
    let sin_half = ((q.x as f64).powi(2) + (q.y as f64).powi(2) + (q.z as f64).powi(2)).sqrt();
    if sin_half == 0.0 {
        // Identity delta: there is no axis to rotate about.
        return Quat::IDENTITY;
    }
    let scaled_half = (half * weight as f64).rem_euclid(std::f64::consts::PI);
    let (sin, cos) = scaled_half.sin_cos();
    Quat::new(
        ((q.x as f64 / sin_half) * sin) as f32,
        ((q.y as f64 / sin_half) * sin) as f32,
        ((q.z as f64 / sin_half) * sin) as f32,
        cos as f32,
    )
}

/// Scale is multiplicative, so its additive delta is `delta - 1`: at weight 0
/// the base is untouched, at weight 1 the layer's scale applies.
///
/// The factor is evaluated in `f64` and the product saturates at the finite
/// `f32` range, so a large finite weight still extrapolates (the documented
/// contract) without overflowing to infinity; an infinite intermediate would
/// make a nested additive `inf - inf = NaN`. Weight 0 is the exact identity
/// overlay even when the layer's scale is non-finite.
fn additive_scale(base: f32, delta: f32, weight: f32) -> f32 {
    if weight == 0.0 {
        return base;
    }
    let factor = (1.0 + (delta as f64 - 1.0) * weight as f64).max(0.0001);
    saturate_f32(base as f64 * factor)
}

/// Narrows an `f64` intermediate back into the finite `f32` range: overflow
/// saturates at the largest finite magnitude instead of becoming infinity, and
/// an indeterminate product (`0 * inf`) collapses to zero.
fn saturate_f32(value: f64) -> f32 {
    if value.is_nan() {
        0.0
    } else if value >= f32::MAX as f64 {
        f32::MAX
    } else if value <= f32::MIN as f64 {
        f32::MIN
    } else {
        value as f32
    }
}

/// Keeps additive weights finite without changing finite extrapolation:
/// NaN and `-inf` mean "no overlay", `+inf` means "full overlay".
fn sanitize_additive_weight(weight: f32) -> f32 {
    if weight.is_nan() {
        0.0
    } else if weight == f32::INFINITY {
        1.0
    } else if weight == f32::NEG_INFINITY {
        0.0
    } else {
        weight
    }
}

/// Cross-fades between two poses using a smoothstep falloff, which avoids the
/// linear-fade artefact where two clips briefly cancel each other's motion.
pub fn cross_fade(a: &Pose, b: &Pose, t: f32) -> Pose {
    let t = t.clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    a.blend(b, smooth)
}

/// Weight mask: per-bone and per-morph blend weights, used to restrict a
/// blend to a subtree or a set of facial targets.
#[derive(Debug, Clone)]
pub struct BlendMask {
    weights: Vec<f32>,
    /// Weight used for bones beyond `weights`; `filled` carries its value so a
    /// short mask means the same thing for every bone index.
    default_bone_weight: f32,
    /// Per-target overrides; absent targets use `default_morph_weight`.
    morph_weights: Vec<(String, f32)>,
    default_morph_weight: f32,
}

impl BlendMask {
    /// A mask that blends everything at full weight.
    pub fn all(bone_count: usize) -> Self {
        Self {
            weights: vec![1.0; bone_count],
            default_bone_weight: 1.0,
            morph_weights: Vec::new(),
            default_morph_weight: 1.0,
        }
    }

    /// A mask filled with `value`.
    ///
    /// The value (clamped to `0..=1`, NaN treated as 1) also becomes the
    /// default for bones and morphs beyond the stored entries.
    pub fn filled(bone_count: usize, value: f32) -> Self {
        let value = sanitize_mask_weight(value);
        Self {
            weights: vec![value; bone_count],
            default_bone_weight: value,
            morph_weights: Vec::new(),
            default_morph_weight: value,
        }
    }

    /// Builds a mask from a skeleton where only `bone` and its descendants are
    /// affected, with smooth falloff over `falloff` levels.
    ///
    /// An out-of-range `bone` yields an all-ones (no-op) mask instead of
    /// panicking.
    pub fn from_subtree(skeleton: &Skeleton, bone: usize, falloff: usize) -> Self {
        if bone >= skeleton.len() {
            return Self::all(skeleton.len());
        }
        let mut weights = vec![0.0; skeleton.len()];

        let depths = skeleton.depths();
        let base_depth = depths[bone];

        for (i, w) in weights.iter_mut().enumerate() {
            if !is_descendant_of(skeleton, i, bone) {
                continue;
            }
            // The bone itself is unaffected; each level down fades linearly
            // until `falloff` levels below, where the weight reaches zero.
            let extra = depths[i] - base_depth;
            *w = if falloff == 0 {
                1.0
            } else {
                1.0 - (extra as f32 / falloff as f32).min(1.0)
            };
        }

        Self {
            weights,
            default_bone_weight: 1.0,
            morph_weights: Vec::new(),
            default_morph_weight: 1.0,
        }
    }

    /// The mask weight for a bone: its stored value, or the mask default
    /// (1.0 for `all`/`from_subtree`, the filled value for `filled`).
    pub fn weight(&self, bone: usize) -> f32 {
        self.weights
            .get(bone)
            .copied()
            .unwrap_or(self.default_bone_weight)
    }

    /// Sets a bone's mask weight (clamped to `0..=1`, NaN treated as 1).
    pub fn set_weight(&mut self, bone: usize, value: f32) {
        if bone < self.weights.len() {
            self.weights[bone] = sanitize_mask_weight(value);
        }
    }

    /// The mask weight for a morph target: its override, or the mask default.
    pub fn morph_weight(&self, target: &str) -> f32 {
        self.morph_weights
            .iter()
            .find(|(name, _)| name == target)
            .map_or(self.default_morph_weight, |(_, weight)| *weight)
    }

    /// Overrides the mask weight for one morph target (clamped to `0..=1`,
    /// NaN treated as 1).
    pub fn set_morph_weight(&mut self, target: impl Into<String>, value: f32) {
        let target = target.into();
        let value = sanitize_mask_weight(value);
        if let Some(entry) = self.morph_weights.iter_mut().find(|(name, _)| *name == target) {
            entry.1 = value;
        } else {
            self.morph_weights.push((target, value));
        }
    }

    /// Blends the pose toward `reference` by `1 - weight` for each bone and
    /// morph target.
    ///
    /// This is the standard blend-mask semantics: a weight of 0 leaves the bone
    /// exactly at `reference` (commonly the bind pose or the clip being masked
    /// out), and a weight of 1 leaves it untouched. Scaling the absolute
    /// transform instead would collapse masked-out bones to the origin.
    ///
    /// Out-of-range indices use [`weight`](Self::weight), so a mask shorter or
    /// longer than the pose never panics: missing entries default to no-op.
    pub fn apply(&self, pose: &mut Pose, reference: &Pose) {
        let n = pose.locals.len().min(reference.locals.len());
        for i in 0..n {
            let w = self.weight(i);
            if w >= 1.0 {
                continue;
            }
            if w == 0.0 {
                // Exact copy: `lerp` weights the pose by zero and `NaN * 0`
                // is NaN, so a poisoned masked-out pose would leak through
                // the documented "weight 0 leaves the bone at reference".
                pose.locals[i] = reference.locals[i];
                continue;
            }
            pose.locals[i] = reference.locals[i].lerp(&pose.locals[i], w);
        }
        pose.morphs
            .apply_mask(&reference.morphs, |target| self.morph_weight(target));
    }
}

/// Whether `node` is `ancestor` or lies beneath it.
///
/// The walk is bounded by the bone count, so a cyclic hierarchy (which
/// [`Skeleton::is_valid`] reports) cannot hang it, and an out-of-range parent
/// ends the walk like a root.
fn is_descendant_of(skeleton: &Skeleton, node: usize, ancestor: usize) -> bool {
    let mut current = node;
    // A valid chain visits each bone at most once, so `len` steps reach any
    // ancestor or a root; a cycle repeats before that and falls out.
    for _ in 0..=skeleton.len() {
        if current == ancestor {
            return true;
        }
        let parent = skeleton.bones[current].parent;
        if parent == u16::MAX {
            return false;
        }
        current = parent as usize;
        if current >= skeleton.len() {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::AnimationClip;
    use crate::track::{Interpolation, Keyframe, MorphTrack};

    #[test]
    fn pose_blend_midpoint_blends_morphs() {
        let mut a = Pose::identity(1);
        a.morphs = MorphWeights::from_pairs([("FACIAL_JAW", 0.0), ("FACIAL_SMILE", 1.0)]);
        let mut b = Pose::identity(1);
        b.morphs = MorphWeights::from_pairs([
            ("FACIAL_JAW", 1.0),
            ("FACIAL_SMILE", 0.0),
            ("FACIAL_BROW", 0.5),
        ]);

        let mid = pose_blend(&a, &b, 0.5);
        assert!((mid.morphs.get("FACIAL_JAW") - 0.5).abs() < 1e-6);
        assert!((mid.morphs.get("FACIAL_SMILE") - 0.5).abs() < 1e-6);
        // Targets only authored on one side blend from/to zero.
        assert!((mid.morphs.get("FACIAL_BROW") - 0.25).abs() < 1e-6);

        // smoothstep(0.5) is exactly 0.5, so a cross-fade agrees at the middle.
        let faded = cross_fade(&a, &b, 0.5);
        assert!((faded.morphs.get("FACIAL_JAW") - 0.5).abs() < 1e-6);
        assert!((faded.morphs.get("FACIAL_BROW") - 0.25).abs() < 1e-6);
    }

    #[test]
    fn blend_mask_isolates_morph_targets() {
        let mut mask = BlendMask::all(1);
        mask.set_morph_weight("FACIAL_JAW", 0.0);
        mask.set_morph_weight("FACIAL_SMILE", 0.5);

        let mut pose = Pose::identity(1);
        pose.morphs =
            MorphWeights::from_pairs([("FACIAL_JAW", 1.0), ("FACIAL_SMILE", 1.0), ("FACIAL_BROW", 1.0)]);
        let mut reference = Pose::identity(1);
        reference.morphs = MorphWeights::from_pairs([
            ("FACIAL_JAW", 0.2),
            ("FACIAL_SMILE", 0.0),
            ("FACIAL_BROW", 0.25),
        ]);

        mask.apply(&mut pose, &reference);

        // Mask weight 0 falls fully back to the reference.
        assert!((pose.morphs.get("FACIAL_JAW") - 0.2).abs() < 1e-6);
        // Mask weight 0.5 lands halfway between reference and pose.
        assert!((pose.morphs.get("FACIAL_SMILE") - 0.5).abs() < 1e-6);
        // Unmentioned targets keep their pose weight.
        assert_eq!(pose.morphs.get("FACIAL_BROW"), 1.0);
    }

    #[test]
    fn additive_overlay_scales_morph_delta() {
        let mut base = Pose::identity(1);
        base.morphs = MorphWeights::from_pairs([("FACIAL_JAW", 0.2), ("FACIAL_SMILE", 0.5)]);
        let mut delta = Pose::identity(1);
        delta.morphs = MorphWeights::from_pairs([("FACIAL_JAW", 0.6), ("FACIAL_BROW", 0.8)]);

        let half = pose_additive(&base, &delta, 0.5);
        assert!((half.morphs.get("FACIAL_JAW") - 0.5).abs() < 1e-6);
        assert!((half.morphs.get("FACIAL_SMILE") - 0.5).abs() < 1e-6);
        assert!((half.morphs.get("FACIAL_BROW") - 0.4).abs() < 1e-6);

        // Zero weight is the identity overlay; large weights clamp at one.
        let none = pose_additive(&base, &delta, 0.0);
        assert!((none.morphs.get("FACIAL_JAW") - 0.2).abs() < 1e-6);
        let over = pose_additive(&base, &delta, 2.0);
        assert_eq!(over.morphs.get("FACIAL_JAW"), 1.0);
    }

    #[test]
    fn pose_from_clip_carries_morph_weights() {
        let mut clip = AnimationClip::new("facial");
        clip.add_morph_channel(
            MorphTrack::new("FACIAL_JAW", Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, 0.0),
                Keyframe::new(1.0, 1.0),
            ]),
        );

        let pose = Pose::from_clip(&clip.sample(0.25, 0));
        assert!((pose.morphs.get("FACIAL_JAW") - 0.25).abs() < 1e-6);
        assert_eq!(pose.bone_count(), 0);
    }

    #[test]
    fn fully_masked_out_pose_keeps_reference_morphs() {
        let mut pose = Pose::identity(1);
        pose.morphs = MorphWeights::from_pairs([("POSEONLY", 1.0)]);
        let mut reference = Pose::identity(1);
        reference.morphs = MorphWeights::from_pairs([("REFONLY", 0.8)]);

        BlendMask::filled(1, 0.0).apply(&mut pose, &reference);

        assert_eq!(pose.morphs.get("REFONLY"), 0.8);
        assert_eq!(pose.morphs.get("POSEONLY"), 0.0);
    }

    #[test]
    fn pose_blend_clamps_factor_for_bones_and_morphs() {
        let mut a = Pose::identity(1);
        a.morphs = MorphWeights::from_pairs([("A", 0.0)]);
        let mut b = Pose::identity(1);
        b.locals[0].position = Vec3::new(10.0, 0.0, 0.0);
        b.morphs = MorphWeights::from_pairs([("A", 1.0)]);

        // Overshoot is clamped: both halves land exactly on `b`.
        let over = pose_blend(&a, &b, 2.0);
        assert_eq!(over.locals[0].position, Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(over.morphs.get("A"), 1.0);

        // Undershoot is clamped to `a`.
        let under = pose_blend(&a, &b, -0.5);
        assert_eq!(under.locals[0].position, Vec3::ZERO);
        assert_eq!(under.morphs.get("A"), 0.0);

        // NaN collapses to 0 for both halves instead of poisoning one.
        let nan = pose_blend(&a, &b, f32::NAN);
        assert_eq!(nan.locals[0].position, Vec3::ZERO);
        assert_eq!(nan.morphs.get("A"), 0.0);
    }

    #[test]
    fn additive_weight_scales_bone_scale_and_saturates_morphs() {
        let mut base = Pose::identity(1);
        base.locals[0].scale = Vec3::new(2.0, 2.0, 2.0);
        base.morphs = MorphWeights::from_pairs([("A", 0.2)]);
        let mut layer = Pose::identity(1);
        layer.locals[0].scale = Vec3::new(3.0, 3.0, 3.0);
        layer.morphs = MorphWeights::from_pairs([("A", 0.6)]);

        // Weight 0 is the identity overlay for scale and morphs alike.
        let none = pose_additive(&base, &layer, 0.0);
        assert_eq!(none.locals[0].scale, Vec3::new(2.0, 2.0, 2.0));
        assert!((none.morphs.get("A") - 0.2).abs() < 1e-6);

        // Half the delta.
        let half = pose_additive(&base, &layer, 0.5);
        assert_eq!(half.locals[0].scale, Vec3::new(4.0, 4.0, 4.0));
        assert!((half.morphs.get("A") - 0.5).abs() < 1e-6);

        // Finite weights above one extrapolate bones; morphs saturate at 1.
        let over = pose_additive(&base, &layer, 2.0);
        assert_eq!(over.locals[0].scale, Vec3::new(10.0, 10.0, 10.0));
        assert_eq!(over.morphs.get("A"), 1.0);

        // Non-finite weights are sanitised: NaN is the identity overlay.
        let nan = pose_additive(&base, &layer, f32::NAN);
        assert_eq!(nan.locals[0].scale, Vec3::new(2.0, 2.0, 2.0));
        assert!((nan.morphs.get("A") - 0.2).abs() < 1e-6);
    }

    #[test]
    fn additive_scale_stays_finite_at_extreme_weights() {
        let mut base = Pose::identity(1);
        base.locals[0].scale = Vec3::splat(1.0);
        let mut layer = Pose::identity(1);
        layer.locals[0].scale = Vec3::splat(3.0);

        // The largest finite weight extrapolates (documented) but must not
        // overflow the bone scale to infinity.
        let extreme = pose_additive(&base, &layer, f32::MAX);
        assert!(
            extreme.locals[0].scale.x.is_finite(),
            "largest finite weight overflowed to {}",
            extreme.locals[0].scale.x
        );
        assert!(extreme.locals[0].scale.x > 0.0);

        // A nested additive feeds the previous result back in: with an
        // infinite intermediate the next step is `inf - inf` territory.
        let nested = pose_additive(&extreme, &layer, f32::MAX);
        assert!(
            nested.locals[0].scale.x.is_finite(),
            "nested additive produced {}",
            nested.locals[0].scale.x
        );
        assert!(nested.locals[0].scale.x > 0.0);

        // A zero base times an overflowing factor used to be `0 * inf = NaN`.
        let mut zero = Pose::identity(1);
        zero.locals[0].scale = Vec3::splat(0.0);
        let zero_extreme = pose_additive(&zero, &layer, f32::MAX);
        assert_eq!(zero_extreme.locals[0].scale, Vec3::ZERO);
    }

    #[test]
    fn additive_pose_weight_zero_is_the_exact_identity_overlay() {
        let mut base = Pose::identity(2);
        base.locals[0].position = Vec3::new(1.0, -2.0, 0.5);
        base.locals[0].rotation = Quat::from_euler(0.3, -0.7, 1.1);
        base.locals[1].scale = Vec3::new(2.0, 0.5, 1.25);

        // Extreme finite layer values must not leak through a zero weight.
        let mut layer = Pose::identity(2);
        layer.locals[0].position = Vec3::new(f32::MAX, -f32::MAX, 3e38);
        layer.locals[0].rotation = Quat::new(f32::MAX, f32::MAX, -f32::MAX, f32::MAX);
        layer.locals[1].scale = Vec3::new(f32::MAX, f32::MAX, f32::MAX);

        let none = pose_additive(&base, &layer, 0.0);
        assert_eq!(none.locals, base.locals);
    }

    #[test]
    fn additive_pose_stays_finite_at_extreme_weights_and_deltas() {
        let mut base = Pose::identity(1);
        base.locals[0].position = Vec3::new(1.0, -2.0, 0.5);
        base.locals[0].rotation = Quat::from_euler(0.3, -0.7, 1.1);

        // The largest finite delta on every channel; multiplying it by a huge
        // finite weight is exactly where the f32 position term overflowed.
        let mut layer = Pose::identity(1);
        layer.locals[0].position = Vec3::new(f32::MAX, -f32::MAX, 3e38);
        layer.locals[0].rotation = Quat::new(f32::MAX, f32::MAX, -f32::MAX, f32::MAX);

        // Huge finite weights extrapolate (documented) but must never overflow
        // the pose to infinity or NaN, and the rotation must stay unit length.
        for weight in [f32::MAX, -f32::MAX, 1e30, -1e30, 1e20, 2.0] {
            let out = pose_additive(&base, &layer, weight);
            let local = &out.locals[0];
            for (name, value) in [("position", local.position), ("scale", local.scale)] {
                assert!(
                    value.x.is_finite() && value.y.is_finite() && value.z.is_finite(),
                    "weight {weight}: {name} {value:?}"
                );
            }
            let rotation = local.rotation;
            assert!(
                rotation.x.is_finite()
                    && rotation.y.is_finite()
                    && rotation.z.is_finite()
                    && rotation.w.is_finite(),
                "weight {weight}: rotation {rotation:?}"
            );
            assert!(
                (rotation.length() - 1.0).abs() < 1e-4,
                "weight {weight}: rotation is not unit length: {rotation:?}"
            );
        }

        // Position saturates at the finite f32 range instead of wrapping.
        let extreme = pose_additive(&base, &layer, f32::MAX);
        assert_eq!(extreme.locals[0].position.x, f32::MAX);
        assert_eq!(extreme.locals[0].position.y, f32::MIN);

        // Nested additive: the saturated pose is fed back in, so an infinite
        // intermediate would become `inf - inf = NaN` on the next step.
        let nested = pose_additive(&extreme, &layer, f32::MAX);
        let local = &nested.locals[0];
        assert!(
            local.position.x.is_finite()
                && local.position.y.is_finite()
                && local.position.z.is_finite(),
            "nested additive produced {:?}",
            local.position
        );
        assert!(
            (local.rotation.length() - 1.0).abs() < 1e-4,
            "nested additive produced a non-unit quaternion: {:?}",
            local.rotation
        );
    }

    #[test]
    fn additive_degenerate_rotation_falls_back_to_a_unit_quaternion() {
        let base_rotation = Quat::from_euler(0.2, 0.4, -0.6);
        let mut base = Pose::identity(1);
        base.locals[0].rotation = base_rotation;

        // A zero layer rotation has no direction. The documented fallback is
        // the identity overlay: keep the base rotation, never a zero quat.
        let mut zero = Pose::identity(1);
        zero.locals[0].rotation = Quat::new(0.0, 0.0, 0.0, 0.0);
        let out = pose_additive(&base, &zero, 0.5);
        let rotation = out.locals[0].rotation;
        assert!(
            rotation.x.is_finite()
                && rotation.y.is_finite()
                && rotation.z.is_finite()
                && rotation.w.is_finite(),
            "degenerate delta produced {rotation:?}"
        );
        assert!(
            (rotation.length() - 1.0).abs() < 1e-5,
            "degenerate delta produced a non-unit quaternion: {rotation:?}"
        );
        assert!(
            (rotation.dot(&base_rotation).abs() - 1.0).abs() < 1e-5,
            "degenerate delta changed the base rotation: {rotation:?} vs {base_rotation:?}"
        );
    }

    #[test]
    fn blend_mask_from_subtree_terminates_on_a_cyclic_skeleton() {
        // `bones` is public, so a malformed hierarchy can reach from_subtree.
        // The descendant walk must be bounded; before the bound this hung.
        let mut cycle = Skeleton::new();
        cycle.add_root("root");
        cycle.bones.push(crate::skeleton::Bone::new("a", 2));
        cycle.bones.push(crate::skeleton::Bone::new("b", 1));
        assert!(!cycle.is_valid(), "the fixture must be malformed");

        let mask = BlendMask::from_subtree(&cycle, 0, 1);
        // The root is the subtree; the two bones on the cycle are not its
        // descendants, and the walk must terminate to say so.
        assert_eq!(mask.weight(0), 1.0);
        assert_eq!(mask.weight(1), 0.0);
        assert_eq!(mask.weight(2), 0.0);

        // An out-of-range parent ends the walk like a root instead of
        // indexing past the bone array.
        let mut dangling = Skeleton::new();
        dangling.add_root("root");
        dangling.bones.push(crate::skeleton::Bone::new("dangling", 9));
        let mask = BlendMask::from_subtree(&dangling, 0, 1);
        assert_eq!(mask.weight(1), 0.0);
    }

    #[test]
    fn blend_mask_sanitizes_nan_weights() {
        let mask = BlendMask::filled(1, f32::NAN);
        assert_eq!(mask.weight(0), 1.0);
        assert_eq!(mask.morph_weight("UNKNOWN"), 1.0);

        let mut mask = BlendMask::all(1);
        mask.set_weight(0, f32::NAN);
        mask.set_morph_weight("FACIAL_X", f32::NAN);
        assert_eq!(mask.weight(0), 1.0);
        assert_eq!(mask.morph_weight("FACIAL_X"), 1.0);

        // Applying it must leave bones and morphs untouched, not poison them.
        let mut pose = Pose::identity(1);
        pose.locals[0].position = Vec3::new(3.0, 4.0, 5.0);
        pose.morphs = MorphWeights::from_pairs([("FACIAL_X", 0.5)]);
        let before = pose.locals.clone();
        mask.apply(&mut pose, &Pose::identity(1));
        assert_eq!(pose.locals, before);
        assert_eq!(pose.morphs.get("FACIAL_X"), 0.5);
    }

    #[test]
    fn blend_mask_weight_zero_is_exactly_the_reference() {
        // "A weight of 0 leaves the bone exactly at reference": `lerp` weights
        // the pose by zero, and `NaN * 0` is NaN, so a NaN in the masked-out
        // pose must not leak through.
        let mut pose = Pose::identity(1);
        pose.locals[0].position = Vec3::new(f32::NAN, 1.0, 1.0);
        pose.locals[0].rotation = Quat::new(f32::NAN, 0.0, 0.0, 0.0);
        pose.locals[0].scale = Vec3::new(1.0, f32::NAN, 1.0);
        let mut reference = Pose::identity(1);
        reference.locals[0].position = Vec3::new(3.0, 4.0, 5.0);
        reference.locals[0].rotation = Quat::from_axis_angle(Vec3::UP, 0.7);
        reference.locals[0].scale = Vec3::new(2.0, 2.0, 2.0);

        BlendMask::filled(1, 0.0).apply(&mut pose, &reference);

        assert_eq!(pose.locals, reference.locals);
    }

    #[test]
    fn blend_mask_size_mismatches_do_not_panic() {
        // A mask shorter than the pose: missing bones are no-ops.
        let mut pose = Pose::identity(3);
        for (i, local) in pose.locals.iter_mut().enumerate() {
            local.position = Vec3::new(i as f32 + 1.0, 0.0, 0.0);
        }
        let before = pose.locals.clone();
        BlendMask::all(1).apply(&mut pose, &Pose::identity(3));
        assert_eq!(pose.locals, before);

        // `filled` applies its value to bones beyond the stored weights too.
        let mut pose = Pose::identity(3);
        for local in &mut pose.locals {
            local.position = Vec3::new(1.0, 0.0, 0.0);
        }
        BlendMask::filled(1, 0.0).apply(&mut pose, &Pose::identity(3));
        assert_eq!(pose.locals[2].position, Vec3::ZERO);

        // A mask longer than the pose is harmless.
        BlendMask::all(8).apply(&mut Pose::identity(2), &Pose::identity(2));

        // An out-of-range subtree bone yields a no-op mask instead of panicking.
        let mut skeleton = Skeleton::new();
        skeleton.add_root("root");
        let mask = BlendMask::from_subtree(&skeleton, 99, 1);
        assert_eq!(mask.weight(0), 1.0);
    }
}
