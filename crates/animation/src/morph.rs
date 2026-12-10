//! Facial morph-target (blend shape) driving.
//!
//! RAGE peds carry a large set of `FACIAL_*` morph targets -- one per
//! expressive movement (jaw open, brow raise, lip corner pull, ...). Each
//! target stores a per-vertex position delta and contributes
//! `weight * delta` to the final vertex positions:
//!
//! ```text
//! out_v = base_v + sum_t (weight_t * delta_t,v)
//! ```
//!
//! Visemes -- the mouth shapes that accompany phonemes -- are just named
//! morph targets, so a phoneme key such as `"AA"` drives the right facial
//! target through [`VisemeMap`].

use ow_math::Vec3;

/// A single morph target: a name plus one position delta per vertex.
#[derive(Debug, Clone, PartialEq)]
pub struct MorphTarget {
    pub name: String,
    pub deltas: Vec<Vec3>,
}

impl MorphTarget {
    /// Creates a target from a name and one position delta per vertex.
    pub fn new(name: impl Into<String>, deltas: Vec<Vec3>) -> Self {
        Self {
            name: name.into(),
            deltas,
        }
    }
}

/// Errors returned by [`MorphSet::apply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MorphError {
    /// `out` has a different vertex count than `base`.
    OutputLength { expected: usize, actual: usize },
    /// A weighted target's delta buffer has a different vertex count than
    /// `base`.
    DeltaLength {
        target: usize,
        expected: usize,
        actual: usize,
    },
}

impl std::fmt::Display for MorphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MorphError::OutputLength { expected, actual } => {
                write!(f, "output buffer has {actual} vertices, expected {expected}")
            }
            MorphError::DeltaLength {
                target,
                expected,
                actual,
            } => write!(
                f,
                "morph target {target} has {actual} deltas, expected {expected}"
            ),
        }
    }
}

impl std::error::Error for MorphError {}

/// A collection of morph targets with one weight each.
///
/// Weights are always kept in `0..=1`; targets start at weight zero.
#[derive(Debug, Clone, Default)]
pub struct MorphSet {
    targets: Vec<MorphTarget>,
    weights: Vec<f32>,
}

impl MorphSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a target, replacing an existing target with the same name.
    ///
    /// A newly added target starts at weight zero; replacement keeps the
    /// current weight.
    pub fn add_target(&mut self, target: MorphTarget) {
        if let Some(index) = self.index_of(&target.name) {
            self.targets[index] = target;
        } else {
            self.targets.push(target);
            self.weights.push(0.0);
        }
    }

    /// Sets a target's weight, clamped to `0..=1`.
    ///
    /// Unknown target names are a no-op.
    pub fn set_weight(&mut self, name: &str, weight: f32) {
        if let Some(index) = self.index_of(name) {
            // `f32::clamp` propagates NaN; collapse it to zero so a bad input
            // cannot poison the whole blend.
            self.weights[index] = if weight.is_nan() {
                0.0
            } else {
                weight.clamp(0.0, 1.0)
            };
        }
    }

    /// A target's current weight, or `0.0` when the name is unknown.
    pub fn weight(&self, name: &str) -> f32 {
        self.index_of(name).map_or(0.0, |index| self.weights[index])
    }

    /// The names of all targets, in insertion order.
    pub fn target_names(&self) -> Vec<&str> {
        self.targets.iter().map(|t| t.name.as_str()).collect()
    }

    /// Writes `base + sum(weight * delta)` into `out`.
    ///
    /// Returns [`MorphError::OutputLength`] when `out` and `base` have
    /// different lengths, or [`MorphError::DeltaLength`] when a weighted
    /// target's delta buffer does not match `base`. On error `out` is left
    /// untouched: all lengths are validated before anything is written.
    pub fn apply(&self, base: &[Vec3], out: &mut [Vec3]) -> Result<(), MorphError> {
        if out.len() != base.len() {
            return Err(MorphError::OutputLength {
                expected: base.len(),
                actual: out.len(),
            });
        }

        for (index, target) in self.targets.iter().enumerate() {
            if self.weights[index] == 0.0 {
                continue;
            }
            if target.deltas.len() != base.len() {
                return Err(MorphError::DeltaLength {
                    target: index,
                    expected: base.len(),
                    actual: target.deltas.len(),
                });
            }
        }

        out.copy_from_slice(base);
        for (index, target) in self.targets.iter().enumerate() {
            let weight = self.weights[index];
            if weight == 0.0 {
                continue;
            }
            for (vertex, delta) in out.iter_mut().zip(&target.deltas) {
                *vertex += *delta * weight;
            }
        }
        Ok(())
    }

    /// Rescales the weights so they sum to one.
    ///
    /// A set whose weights are all zero (or not finite) is left untouched:
    /// there is no shape to normalise towards and dividing by zero would
    /// poison the weights with NaNs.
    pub fn normalize_weights(&mut self) {
        let sum: f32 = self.weights.iter().sum();
        if !sum.is_finite() || sum <= 0.0 {
            return;
        }
        let inv = 1.0 / sum;
        for weight in &mut self.weights {
            *weight = (*weight * inv).clamp(0.0, 1.0);
        }
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.targets.iter().position(|target| target.name == name)
    }
}

/// A name-keyed set of morph-target weights, carried by clip samples and
/// poses.
///
/// Weights are sanitised on assignment: NaN collapses to zero and values are
/// clamped to `0..=1`, matching [`MorphSet`]. Entries keep insertion order so
/// blending is deterministic.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MorphWeights {
    entries: Vec<(String, f32)>,
}

impl MorphWeights {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a set from `(target name, weight)` pairs. Later pairs win.
    pub fn from_pairs<I, K>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, f32)>,
        K: Into<String>,
    {
        let mut weights = Self::new();
        for (name, weight) in pairs {
            let name = name.into();
            weights.set(&name, weight);
        }
        weights
    }

    /// Sets a target's weight, clamped to `0..=1`.
    pub fn set(&mut self, name: &str, weight: f32) {
        let weight = sanitize_weight(weight);
        if let Some(entry) = self.entries.iter_mut().find(|(n, _)| n == name) {
            entry.1 = weight;
        } else {
            self.entries.push((name.to_owned(), weight));
        }
    }

    /// Adds `delta` to a target's weight, creating it at zero first.
    ///
    /// Every step saturates: the sum is clamped to `0..=1` immediately, so
    /// sequential adds are order-dependent (`0.3`, then `-0.5` clamps to `0`,
    /// then `+0.8` yields `0.8`, not `1.0`). Accumulate elsewhere and `set`
    /// once when you need sum-then-clamp.
    pub fn add(&mut self, name: &str, delta: f32) {
        self.set(name, self.get(name) + delta);
    }

    /// A target's weight, or `0.0` when it has no entry.
    pub fn get(&self, name: &str) -> f32 {
        self.entries
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0.0, |(_, weight)| *weight)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.iter().any(|(n, _)| n == name)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Target names in insertion order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    /// `(target, weight)` pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, f32)> {
        self.entries
            .iter()
            .map(|(name, weight)| (name.as_str(), *weight))
    }

    /// Linear blend of two weight sets.
    ///
    /// A target missing from one side is treated as weight zero, exactly how a
    /// pose treats a morph it does not author. The result is the union of both
    /// entry sets.
    ///
    /// The factor is not clamped to `0..=1`: finite factors extrapolate, but
    /// every result is still clamped to `0..=1`. NaN is treated as zero, and
    /// targets whose weights are identical on both sides are preserved for
    /// every factor (including infinities, where `(b - a) * t` would be NaN).
    pub fn blend(&self, other: &Self, t: f32) -> Self {
        let t = if t.is_nan() { 0.0 } else { t };
        let mut out = Self::new();
        for (name, a) in &self.entries {
            let b = other.get(name);
            out.set(name, if *a == b { *a } else { a + (b - a) * t });
        }
        for (name, b) in &other.entries {
            if !self.contains(name) {
                let value = if *b == 0.0 { 0.0 } else { b * t };
                out.set(name, value);
            }
        }
        out
    }

    /// Additive overlay: `base + delta * weight`, clamped to `0..=1`.
    ///
    /// A NaN weight is treated as zero (the identity overlay); zero deltas are
    /// skipped so an infinite weight cannot turn them into NaN.
    pub fn additive(&self, delta: &Self, weight: f32) -> Self {
        let weight = if weight.is_nan() { 0.0 } else { weight };
        let mut out = self.clone();
        for (name, d) in &delta.entries {
            if *d == 0.0 {
                continue;
            }
            out.set(name, out.get(name) + d * weight);
        }
        out
    }

    /// Blends every weight toward `reference` by `1 - weight_for(name)`.
    ///
    /// This is the morph-side counterpart of the per-bone blend mask: a weight
    /// of zero leaves the target exactly at `reference`, a weight of one leaves
    /// it untouched. A NaN mask weight is treated as one (no-op), matching
    /// [`crate::blend::BlendMask`].
    pub fn apply_mask(&mut self, reference: &Self, weight_for: impl Fn(&str) -> f32) {
        for entry in &mut self.entries {
            let w = sanitize_mask_weight(weight_for(&entry.0));
            if w < 1.0 {
                let r = reference.get(&entry.0);
                entry.1 = sanitize_weight(r + (entry.1 - r) * w);
            }
        }
        // Targets the reference authors but the pose does not: the pose side
        // is implicitly zero, so the blend is `r + (0 - r) * w = r * (1 - w)`.
        for (name, reference_weight) in &reference.entries {
            if self.contains(name) {
                continue;
            }
            let w = sanitize_mask_weight(weight_for(name));
            if w < 1.0 {
                self.entries.push((
                    name.clone(),
                    sanitize_weight(reference_weight * (1.0 - w)),
                ));
            }
        }
    }
}

/// NaN-safe clamp shared by every weight assignment.
fn sanitize_weight(weight: f32) -> f32 {
    if weight.is_nan() {
        0.0
    } else {
        weight.clamp(0.0, 1.0)
    }
}

/// Mask weights clamp to `0..=1`; NaN means "no mask" (one) so an invalid
/// entry cannot poison a pose or silently flip a channel.
pub(crate) fn sanitize_mask_weight(weight: f32) -> f32 {
    if weight.is_nan() {
        1.0
    } else {
        weight.clamp(0.0, 1.0)
    }
}

/// Maps phoneme keys to facial morph target names.
///
/// The conventional viseme set is `AA`, `E`, `IH`, `OH` and `U`, but any key
/// can be registered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VisemeMap {
    entries: Vec<(String, String)>,
}

impl VisemeMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a map from `(phoneme, target name)` pairs.
    ///
    /// Later pairs win when a key is repeated.
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut map = Self::new();
        for (key, target) in pairs {
            map.insert(key, target);
        }
        map
    }

    /// Registers `target` for `key`, replacing any previous binding.
    pub fn insert(&mut self, key: impl Into<String>, target: impl Into<String>) {
        let key = key.into();
        let target = target.into();
        if let Some(entry) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = target;
        } else {
            self.entries.push((key, target));
        }
    }

    /// The target name bound to `key`, if any.
    pub fn target(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, target)| target.as_str())
    }

    /// Drives the morph target bound to `key` with `weight`.
    ///
    /// Unknown keys, and bindings whose target is not present in `set`, are
    /// no-ops. Returns `true` when a weight was assigned.
    pub fn apply_viseme(&self, set: &mut MorphSet, key: &str, weight: f32) -> bool {
        let Some(target) = self.target(key) else {
            return false;
        };
        if set.index_of(target).is_none() {
            return false;
        }
        set.set_weight(target, weight);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(name: &str, deltas: &[Vec3]) -> MorphTarget {
        MorphTarget::new(name, deltas.to_vec())
    }

    fn set_with(name: &str, deltas: &[Vec3]) -> MorphSet {
        let mut set = MorphSet::new();
        set.add_target(target(name, deltas));
        set
    }

    #[test]
    fn full_weight_applies_exactly_the_delta() {
        let base = vec![Vec3::new(1.0, 2.0, 3.0), Vec3::new(-1.0, 0.5, 0.0)];
        let delta = vec![Vec3::new(0.0, 1.0, -2.0), Vec3::new(0.5, -0.5, 1.0)];
        let mut set = set_with("FACIAL_JAW_OPEN", &delta);
        set.set_weight("FACIAL_JAW_OPEN", 1.0);

        let mut out = vec![Vec3::ZERO; base.len()];
        set.apply(&base, &mut out).unwrap();

        assert_eq!(out, vec![base[0] + delta[0], base[1] + delta[1]]);
    }

    #[test]
    fn half_weight_applies_half_the_delta() {
        let base = vec![Vec3::new(2.0, 4.0, 6.0)];
        let delta = vec![Vec3::new(2.0, -4.0, 8.0)];
        let mut set = set_with("FACIAL_BROW_RAISE", &delta);
        set.set_weight("FACIAL_BROW_RAISE", 0.5);

        let mut out = vec![Vec3::ZERO; 1];
        set.apply(&base, &mut out).unwrap();

        assert_eq!(out[0], Vec3::new(3.0, 2.0, 10.0));
    }

    #[test]
    fn two_targets_accumulate() {
        let base = vec![Vec3::ZERO];
        let mut set = MorphSet::new();
        set.add_target(target("FACIAL_SMILE_LEFT", &[Vec3::new(2.0, 0.0, 0.0)]));
        set.add_target(target("FACIAL_SMILE_RIGHT", &[Vec3::new(0.0, 4.0, 0.0)]));
        set.set_weight("FACIAL_SMILE_LEFT", 0.5);
        set.set_weight("FACIAL_SMILE_RIGHT", 0.25);

        let mut out = vec![Vec3::ZERO; 1];
        set.apply(&base, &mut out).unwrap();

        assert_eq!(out[0], Vec3::new(1.0, 1.0, 0.0));
    }

    #[test]
    fn weights_clamp_to_unit_range() {
        let mut set = set_with("FACIAL_SMILE", &[Vec3::ONE]);

        set.set_weight("FACIAL_SMILE", 2.5);
        assert_eq!(set.weight("FACIAL_SMILE"), 1.0);

        set.set_weight("FACIAL_SMILE", -3.0);
        assert_eq!(set.weight("FACIAL_SMILE"), 0.0);

        set.set_weight("FACIAL_SMILE", f32::NAN);
        assert_eq!(set.weight("FACIAL_SMILE"), 0.0);
    }

    #[test]
    fn mismatched_out_length_is_rejected() {
        let base = vec![Vec3::ZERO; 2];
        let mut set = set_with("FACIAL_BLINK", &[Vec3::ONE, Vec3::ONE]);
        set.set_weight("FACIAL_BLINK", 1.0);

        let mut out = vec![Vec3::ZERO; 3];
        let err = set.apply(&base, &mut out).unwrap_err();

        assert_eq!(
            err,
            MorphError::OutputLength {
                expected: 2,
                actual: 3
            }
        );
        assert_eq!(out, vec![Vec3::ZERO; 3]);
    }

    #[test]
    fn mismatched_delta_length_is_rejected() {
        let base = vec![Vec3::ZERO; 2];
        let mut set = set_with("FACIAL_BROKEN", &[Vec3::ONE]);
        set.set_weight("FACIAL_BROKEN", 1.0);

        let mut out = vec![Vec3::ZERO; 2];
        let err = set.apply(&base, &mut out).unwrap_err();

        assert_eq!(
            err,
            MorphError::DeltaLength {
                target: 0,
                expected: 2,
                actual: 1
            }
        );
        assert_eq!(out, vec![Vec3::ZERO; 2]);
    }

    #[test]
    fn unknown_names_are_no_ops() {
        let mut set = set_with("FACIAL_SMILE", &[Vec3::ONE]);

        set.set_weight("FACIAL_DOES_NOT_EXIST", 1.0);
        assert_eq!(set.weight("FACIAL_DOES_NOT_EXIST"), 0.0);
        assert_eq!(set.weight("FACIAL_SMILE"), 0.0);
        assert_eq!(set.target_names(), vec!["FACIAL_SMILE"]);
    }

    #[test]
    fn viseme_mapping_drives_the_bound_target() {
        let mut set = MorphSet::new();
        set.add_target(target("FACIAL_MOUTH_AA", &[Vec3::new(0.0, -1.0, 0.0)]));
        set.add_target(target("FACIAL_MOUTH_U", &[Vec3::new(0.0, 0.0, 1.0)]));
        let map = VisemeMap::from_pairs([
            ("AA", "FACIAL_MOUTH_AA"),
            ("E", "FACIAL_MOUTH_E"),
            ("U", "FACIAL_MOUTH_U"),
        ]);

        assert!(map.apply_viseme(&mut set, "AA", 0.75));
        assert_eq!(set.weight("FACIAL_MOUTH_AA"), 0.75);
        assert_eq!(set.weight("FACIAL_MOUTH_U"), 0.0);

        assert!(map.apply_viseme(&mut set, "U", 2.0));
        assert_eq!(set.weight("FACIAL_MOUTH_U"), 1.0);

        // Unmapped key and mapped-but-missing target are both no-ops.
        assert!(!map.apply_viseme(&mut set, "OH", 1.0));
        assert!(!map.apply_viseme(&mut set, "E", 1.0));
    }

    #[test]
    fn apply_leaves_base_untouched() {
        let base = vec![Vec3::new(1.0, 2.0, 3.0)];
        let original = base.clone();
        let mut set = set_with("FACIAL_JAW_DROP", &[Vec3::new(0.0, -2.0, 1.0)]);
        set.set_weight("FACIAL_JAW_DROP", 0.5);

        let mut out = vec![Vec3::ZERO; 1];
        set.apply(&base, &mut out).unwrap();

        assert_eq!(base, original);
        assert_ne!(out[0], base[0]);
    }

    #[test]
    fn morph_weights_sanitize_and_accumulate() {
        let mut weights = MorphWeights::new();
        assert!(weights.is_empty());

        weights.set("FACIAL_JAW", 2.5);
        assert_eq!(weights.get("FACIAL_JAW"), 1.0);

        weights.set("FACIAL_JAW", -3.0);
        assert_eq!(weights.get("FACIAL_JAW"), 0.0);

        weights.set("FACIAL_JAW", f32::NAN);
        assert_eq!(weights.get("FACIAL_JAW"), 0.0);

        weights.set("FACIAL_JAW", 0.25);
        weights.add("FACIAL_JAW", 0.5);
        assert!((weights.get("FACIAL_JAW") - 0.75).abs() < 1e-6);

        // Adding to an unknown target creates it at zero first.
        weights.add("FACIAL_SMILE", 0.5);
        assert_eq!(weights.get("FACIAL_SMILE"), 0.5);

        assert_eq!(weights.len(), 2);
        assert!(!weights.is_empty());
        assert_eq!(
            weights.names().collect::<Vec<_>>(),
            vec!["FACIAL_JAW", "FACIAL_SMILE"]
        );
        assert_eq!(weights.get("FACIAL_UNKNOWN"), 0.0);
    }

    #[test]
    fn morph_add_saturates_after_every_step() {
        let mut weights = MorphWeights::from_pairs([("A", 0.3)]);
        weights.add("A", -0.5);
        assert_eq!(weights.get("A"), 0.0, "the intermediate sum clamps to zero");
        weights.add("A", 0.8);
        assert_eq!(
            weights.get("A"),
            0.8,
            "sum-then-clamp would give 1.0; each add saturates on its own"
        );
    }

    #[test]
    fn morph_weights_from_pairs_later_pairs_win() {
        let weights = MorphWeights::from_pairs([("A", 0.25), ("B", 0.5), ("A", 0.75)]);
        assert_eq!(weights.get("A"), 0.75);
        assert_eq!(weights.get("B"), 0.5);
        assert_eq!(weights.len(), 2);
    }

    #[test]
    fn apply_mask_blends_reference_only_targets_the_right_way() {
        let pose = MorphWeights::from_pairs([("BOTH", 1.0), ("POSEONLY", 1.0)]);
        let reference = MorphWeights::from_pairs([("BOTH", 0.2), ("REFONLY", 0.8)]);

        for (mask, expected_ref_only) in
            [(0.0, 0.8), (0.25, 0.6), (0.5, 0.4), (0.75, 0.2), (1.0, 0.0)]
        {
            let mut weights = pose.clone();
            weights.apply_mask(&reference, |_| mask);

            let expected_both = 0.2 + (1.0 - 0.2) * mask;
            assert!((weights.get("BOTH") - expected_both).abs() < 1e-6, "mask {mask}");
            assert!(
                (weights.get("REFONLY") - expected_ref_only).abs() < 1e-6,
                "reference-only target at mask {mask}: got {}, want {expected_ref_only}",
                weights.get("REFONLY")
            );
        }
    }

    #[test]
    fn apply_mask_is_idempotent() {
        let reference = MorphWeights::from_pairs([("REFONLY", 0.8)]);
        let mut weights = MorphWeights::from_pairs([("POSEONLY", 1.0)]);

        weights.apply_mask(&reference, |_| 0.0);
        assert_eq!(weights.get("REFONLY"), 0.8);
        assert_eq!(weights.get("POSEONLY"), 0.0);

        let once = weights.clone();
        weights.apply_mask(&reference, |_| 0.0);
        assert_eq!(weights, once);
    }

    #[test]
    fn morph_blend_sanitizes_non_finite_factors() {
        let a = MorphWeights::from_pairs([("SAME", 0.5), ("A", 0.0)]);
        let b = MorphWeights::from_pairs([("SAME", 0.5), ("A", 1.0)]);

        // Identical targets survive an infinite factor; differing ones
        // saturate instead of turning into NaN.
        let infinite = a.blend(&b, f32::INFINITY);
        assert_eq!(infinite.get("SAME"), 0.5);
        assert_eq!(infinite.get("A"), 1.0);

        // NaN is treated as zero, and identical targets still survive.
        let nan = a.blend(&b, f32::NAN);
        assert_eq!(nan.get("SAME"), 0.5);
        assert_eq!(nan.get("A"), 0.0);
    }

    #[test]
    fn morph_additive_nan_weight_is_identity() {
        let base = MorphWeights::from_pairs([("A", 0.3)]);
        let delta = MorphWeights::from_pairs([("A", 0.5), ("ZERO", 0.0)]);

        let result = base.additive(&delta, f32::NAN);
        assert_eq!(result.get("A"), 0.3);

        // A zero delta is skipped even at an infinite weight (0 * inf is NaN).
        let infinite = base.additive(&delta, f32::INFINITY);
        assert_eq!(infinite.get("A"), 1.0);
        assert_eq!(infinite.get("ZERO"), 0.0);
    }

    #[test]
    fn normalize_weights_makes_them_sum_to_one() {
        let mut set = MorphSet::new();
        set.add_target(target("A", &[Vec3::ONE]));
        set.add_target(target("B", &[Vec3::ONE]));
        set.set_weight("A", 0.6);
        set.set_weight("B", 0.2);

        set.normalize_weights();

        assert!((set.weight("A") - 0.75).abs() < 1e-6);
        assert!((set.weight("B") - 0.25).abs() < 1e-6);

        // An all-zero set stays zero instead of dividing by zero.
        let mut empty = MorphSet::new();
        empty.add_target(target("A", &[Vec3::ONE]));
        empty.normalize_weights();
        assert_eq!(empty.weight("A"), 0.0);
    }
}
