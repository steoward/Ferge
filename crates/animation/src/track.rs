//! Keyframe tracks and interpolation.
//!
//! Each bone in an engine typically owns three tracks (translation, rotation,
//! scale). Interpolation is chosen per track: step for events, linear for
//! position, and slerp for rotation — the standard split that keeps
//! quaternions on the unit sphere.

use crate::morph::{MorphWeights, VisemeMap};
use ow_math::{Vec3, Quat, Transform};

/// How values between keyframes are interpolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Interpolation {
    /// Hold the previous key until the next one (events, visibility).
    Step,
    /// Linear interpolation.
    Linear,
    /// Cubic Hermite spline: slower, far smoother for dense key data.
    Cubic,
}

/// A keyframe with in/out tangents for cubic interpolation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyframe<T> {
    pub time: f32,
    pub value: T,
    pub in_tangent: T,
    pub out_tangent: T,
}

impl<T: Default + Copy> Keyframe<T> {
    pub fn new(time: f32, value: T) -> Self {
        Self {
            time,
            value,
            in_tangent: T::default(),
            out_tangent: T::default(),
        }
    }

    pub fn with_tangents(mut self, in_tangent: T, out_tangent: T) -> Self {
        self.in_tangent = in_tangent;
        self.out_tangent = out_tangent;
        self
    }
}

/// Index of the keyframe at or before `time`, clamped to the track range.
/// Returns `None` for an empty track.
///
/// Searches the keys in place: sampling runs per bone per clip per frame, so
/// materialising a separate time array here would allocate on the hot path.
fn find_segment<T>(keys: &[Keyframe<T>], time: f32) -> Option<usize> {
    if keys.is_empty() {
        return None;
    }
    if time <= keys[0].time {
        return Some(0);
    }
    let last = keys.len() - 1;
    if time >= keys[last].time {
        return Some(last);
    }
    match keys.binary_search_by(|k| k.time.total_cmp(&time)) {
        Ok(i) => Some(i),
        Err(i) => Some(i - 1),
    }
}

/// Cubic Hermite basis evaluation: given endpoint values `p0`/`p1` and
/// tangents `m0`/`m1`, returns the interpolated point at `t ∈ [0, 1]`.
fn hermite(p0: f32, p1: f32, m0: f32, m1: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;
    h00 * p0 + h10 * m0 + h01 * p1 + h11 * m1
}

fn hermite_vec3(p0: Vec3, p1: Vec3, m0: Vec3, m1: Vec3, t: f32) -> Vec3 {
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;
    p0 * h00 + m0 * h10 + p1 * h01 + m1 * h11
}

/// Sorted-key helper shared by every track type.
fn normalize_parameter<T>(time: f32, keys: &[Keyframe<T>], i: usize) -> Option<f32> {
    if i + 1 >= keys.len() {
        return None;
    }
    let a = keys[i].time;
    let b = keys[i + 1].time;
    Some(if b > a { ((time - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 })
}

/// Scalar keyframe track.
#[derive(Debug, Clone)]
pub struct ScalarTrack {
    pub keys: Vec<Keyframe<f32>>,
    pub interpolation: Interpolation,
}

impl ScalarTrack {
    pub fn new(interpolation: Interpolation) -> Self {
        Self {
            keys: Vec::new(),
            interpolation,
        }
    }

    pub fn with_keys(mut self, keys: Vec<Keyframe<f32>>) -> Self {
        self.keys = keys;
        self.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    pub fn add(&mut self, key: Keyframe<f32>) {
        let pos = self
            .keys
            .binary_search_by(|k| k.time.total_cmp(&key.time))
            .unwrap_or_else(|i| i);
        self.keys.insert(pos, key);
    }

    pub fn duration(&self) -> f32 {
        self.keys.last().map(|k| k.time).unwrap_or(0.0)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn sample(&self, time: f32) -> f32 {
        sample_scalar(&self.keys, self.interpolation, time)
    }
}

/// Shared scalar sampling for [`ScalarTrack`] and [`MorphTrack`].
fn sample_scalar(keys: &[Keyframe<f32>], interpolation: Interpolation, time: f32) -> f32 {
    let i = match find_segment(keys, time) {
        Some(i) => i,
        None => return 0.0,
    };
    let t = match normalize_parameter(time, keys, i) {
        Some(t) => t,
        None => return keys[keys.len() - 1].value,
    };

    let a = &keys[i];
    let b = &keys[i + 1];
    match interpolation {
        Interpolation::Step => a.value,
        Interpolation::Linear => a.value + (b.value - a.value) * t,
        Interpolation::Cubic => {
            let span = b.time - a.time;
            hermite(a.value, b.value, a.out_tangent * span, b.in_tangent * span, t)
        }
    }
}

/// Scalar keyframe track for one morph target (blend shape), keyed by name.
///
/// Morph tracks live alongside bone channels in a clip, so a facial clip can
/// drive `FACIAL_JAW_OPEN` while the body drives its bones. Sampled weights are
/// clamped to `0..=1`, the range [`crate::morph::MorphSet`] accepts.
#[derive(Debug, Clone)]
pub struct MorphTrack {
    /// Morph target name, e.g. `FACIAL_JAW_OPEN`.
    pub target: String,
    pub keys: Vec<Keyframe<f32>>,
    pub interpolation: Interpolation,
}

impl MorphTrack {
    pub fn new(target: impl Into<String>, interpolation: Interpolation) -> Self {
        Self {
            target: target.into(),
            keys: Vec::new(),
            interpolation,
        }
    }

    /// A constant-weight track, useful for a target that never animates.
    pub fn constant(target: impl Into<String>, value: f32) -> Self {
        Self::new(target, Interpolation::Step).with_keys(vec![Keyframe::new(0.0, value)])
    }

    pub fn with_keys(mut self, keys: Vec<Keyframe<f32>>) -> Self {
        self.keys = keys;
        self.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    pub fn add(&mut self, key: Keyframe<f32>) {
        let pos = self
            .keys
            .binary_search_by(|k| k.time.total_cmp(&key.time))
            .unwrap_or_else(|i| i);
        self.keys.insert(pos, key);
    }

    pub fn duration(&self) -> f32 {
        self.keys.last().map(|k| k.time).unwrap_or(0.0)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Samples the weight, clamping to `0..=1` (cubic interpolation can
    /// overshoot) and collapsing NaN to zero.
    pub fn sample(&self, time: f32) -> f32 {
        let value = sample_scalar(&self.keys, self.interpolation, time);
        if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        }
    }
}

/// A phoneme-keyed morph track: each inner [`MorphTrack`] is keyed by a
/// phoneme (`"AA"`, `"E"`, `"IH"`, ...) and resolved to a facial morph target
/// through a [`VisemeMap`] when sampled.
#[derive(Debug, Clone, Default)]
pub struct VisemeTrack {
    pub visemes: VisemeMap,
    pub phonemes: Vec<MorphTrack>,
}

impl VisemeTrack {
    pub fn new(visemes: VisemeMap) -> Self {
        Self {
            visemes,
            phonemes: Vec::new(),
        }
    }

    pub fn with_phonemes(mut self, phonemes: Vec<MorphTrack>) -> Self {
        self.phonemes = phonemes;
        self
    }

    /// Adds a phoneme weight track. Its `target` is the phoneme key.
    pub fn add_phoneme(&mut self, track: MorphTrack) {
        self.phonemes.push(track);
    }

    pub fn duration(&self) -> f32 {
        self.phonemes
            .iter()
            .map(MorphTrack::duration)
            .fold(0.0, f32::max)
    }

    /// Resolves every phoneme track at `time` into morph-target weights.
    ///
    /// Unmapped phonemes are ignored. Contributions to the same target are
    /// summed and clamped to `0..=1`.
    pub fn sample(&self, time: f32) -> MorphWeights {
        let mut weights = MorphWeights::new();
        for track in &self.phonemes {
            let weight = track.sample(time);
            if weight == 0.0 {
                continue;
            }
            if let Some(target) = self.visemes.target(&track.target) {
                weights.add(target, weight);
            }
        }
        weights
    }
}

/// Vector keyframe track.
#[derive(Debug, Clone)]
pub struct VectorTrack {
    pub keys: Vec<Keyframe<Vec3>>,
    pub interpolation: Interpolation,
}

impl VectorTrack {
    pub fn new(interpolation: Interpolation) -> Self {
        Self {
            keys: Vec::new(),
            interpolation,
        }
    }

    /// A constant track, useful for scale that never animates.
    pub fn constant(value: Vec3) -> Self {
        Self::new(Interpolation::Step).with_keys(vec![Keyframe::new(0.0, value)])
    }

    pub fn with_keys(mut self, keys: Vec<Keyframe<Vec3>>) -> Self {
        self.keys = keys;
        self.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    pub fn add(&mut self, key: Keyframe<Vec3>) {
        let pos = self
            .keys
            .binary_search_by(|k| k.time.total_cmp(&key.time))
            .unwrap_or_else(|i| i);
        self.keys.insert(pos, key);
    }

    pub fn duration(&self) -> f32 {
        self.keys.last().map(|k| k.time).unwrap_or(0.0)
    }

    pub fn sample(&self, time: f32) -> Vec3 {
        let i = match find_segment(&self.keys, time) {
            Some(i) => i,
            None => return Vec3::ZERO,
        };
        let t = match normalize_parameter(time, &self.keys, i) {
            Some(t) => t,
            None => return self.keys[self.keys.len() - 1].value,
        };

        let a = &self.keys[i];
        let b = &self.keys[i + 1];
        match self.interpolation {
            Interpolation::Step => a.value,
            Interpolation::Linear => a.value.lerp(&b.value, t),
            Interpolation::Cubic => {
                let span = b.time - a.time;
                hermite_vec3(a.value, b.value, a.out_tangent * span, b.in_tangent * span, t)
            }
        }
    }
}

/// Quaternion keyframe track. Interpolating quaternions must use slerp; lerp
/// followed by renormalisation shrinks the rotation on fast spins.
#[derive(Debug, Clone)]
pub struct QuaternionTrack {
    pub keys: Vec<Keyframe<Quat>>,
    pub interpolation: Interpolation,
}

impl QuaternionTrack {
    pub fn new(interpolation: Interpolation) -> Self {
        Self {
            keys: Vec::new(),
            interpolation,
        }
    }

    pub fn constant(value: Quat) -> Self {
        Self::new(Interpolation::Step).with_keys(vec![Keyframe::new(0.0, value)])
    }

    pub fn with_keys(mut self, keys: Vec<Keyframe<Quat>>) -> Self {
        self.keys = keys;
        self.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    pub fn add(&mut self, key: Keyframe<Quat>) {
        let pos = self
            .keys
            .binary_search_by(|k| k.time.total_cmp(&key.time))
            .unwrap_or_else(|i| i);
        self.keys.insert(pos, key);
    }

    pub fn duration(&self) -> f32 {
        self.keys.last().map(|k| k.time).unwrap_or(0.0)
    }

    pub fn sample(&self, time: f32) -> Quat {
        let i = match find_segment(&self.keys, time) {
            Some(i) => i,
            None => return Quat::IDENTITY,
        };
        let t = match normalize_parameter(time, &self.keys, i) {
            Some(t) => t,
            None => return self.keys[self.keys.len() - 1].value,
        };

        let a = &self.keys[i];
        let b = &self.keys[i + 1];
        match self.interpolation {
            Interpolation::Step => a.value,
            Interpolation::Linear | Interpolation::Cubic => a.value.slerp(&b.value, t),
        }
    }
}

/// Translation + rotation + scale for one bone, sampled together.
#[derive(Debug, Clone)]
pub struct TransformTrack {
    pub translation: VectorTrack,
    pub rotation: QuaternionTrack,
    pub scale: VectorTrack,
}

impl TransformTrack {
    pub fn new(interpolation: Interpolation) -> Self {
        Self {
            translation: VectorTrack::new(interpolation),
            rotation: QuaternionTrack::new(interpolation),
            scale: VectorTrack::constant(Vec3::ONE),
        }
    }

    pub fn with_rotation_keys(mut self, keys: Vec<Keyframe<Quat>>) -> Self {
        self.rotation = QuaternionTrack::new(Interpolation::Linear).with_keys(keys);
        self
    }

    pub fn with_translation_keys(mut self, keys: Vec<Keyframe<Vec3>>) -> Self {
        self.translation = VectorTrack::new(Interpolation::Linear).with_keys(keys);
        self
    }

    pub fn duration(&self) -> f32 {
        self.translation
            .duration()
            .max(self.rotation.duration())
            .max(self.scale.duration())
    }

    pub fn sample(&self, time: f32) -> Transform {
        Transform::new(
            self.translation.sample(time),
            self.rotation.sample(time),
            self.scale.sample(time),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_and_morph_tracks_share_sampling() {
        let keys = vec![
            Keyframe::new(4.0, 1.0),
            Keyframe::new(0.0, 0.0),
            Keyframe::new(2.0, 0.5),
        ];
        let scalar = ScalarTrack::new(Interpolation::Linear).with_keys(keys.clone());
        let morph = MorphTrack::new("FACIAL_SHARED", Interpolation::Linear).with_keys(keys);
        for time in [-1.0, 0.0, 0.5, 1.0, 3.0, 9.0] {
            assert_eq!(scalar.sample(time), morph.sample(time), "at {time}");
        }
    }

    #[test]
    fn vector_and_quaternion_tracks_clamp_at_bounds() {
        let vector = VectorTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO),
            Keyframe::new(1.0, Vec3::new(2.0, 0.0, 0.0)),
        ]);
        assert_eq!(vector.sample(-1.0), Vec3::ZERO);
        assert_eq!(vector.sample(0.5), Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(vector.sample(2.0), Vec3::new(2.0, 0.0, 0.0));

        let half_turn = Quat::from_axis_angle(Vec3::UP, std::f32::consts::PI);
        let quaternion = QuaternionTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Quat::IDENTITY),
            Keyframe::new(1.0, half_turn),
        ]);
        assert_eq!(quaternion.sample(-1.0), Quat::IDENTITY);
        assert!((quaternion.sample(0.5).length() - 1.0).abs() < 1e-4);
        assert!(quaternion.sample(2.0).dot(&half_turn).abs() > 0.9999);
    }

    #[test]
    fn morph_track_samples_sorts_and_clamps() {
        let track = MorphTrack::new("FACIAL_JAW_OPEN", Interpolation::Linear).with_keys(vec![
            Keyframe::new(2.0, 1.5),
            Keyframe::new(0.0, -0.5),
            Keyframe::new(1.0, 0.5),
        ]);
        assert_eq!(track.duration(), 2.0);
        assert_eq!(track.len(), 3);
        assert!(!track.is_empty());

        // Endpoint values themselves are clamped into the weight range.
        assert_eq!(track.sample(-1.0), 0.0);
        assert_eq!(track.sample(0.0), 0.0);
        assert_eq!(track.sample(0.5), 0.0);
        assert_eq!(track.sample(1.0), 0.5);
        assert_eq!(track.sample(1.5), 1.0);
        assert_eq!(track.sample(99.0), 1.0);
    }

    #[test]
    fn morph_track_cubic_overshoot_stays_in_bounds() {
        let track = MorphTrack::new("FACIAL_BROW", Interpolation::Cubic).with_keys(vec![
            Keyframe::new(0.0, 0.0).with_tangents(0.0, 8.0),
            Keyframe::new(1.0, 1.0).with_tangents(0.0, 0.0),
        ]);
        // The positive out-tangent pushes the raw Hermite value above 1 at the
        // midpoint; the sampled weight must still clamp to 1.
        assert_eq!(track.sample(0.5), 1.0);
        assert_eq!(track.sample(0.0), 0.0);
        assert_eq!(track.sample(1.0), 1.0);
    }

    #[test]
    fn morph_track_nan_collapses_to_zero() {
        let track = MorphTrack::constant("FACIAL_BROKEN", f32::NAN);
        assert_eq!(track.sample(0.0), 0.0);
    }

    #[test]
    fn morph_track_add_keeps_keys_sorted() {
        let mut track = MorphTrack::new("FACIAL_SMILE", Interpolation::Linear);
        track.add(Keyframe::new(2.0, 1.0));
        track.add(Keyframe::new(0.0, 0.0));
        track.add(Keyframe::new(1.0, 0.5));
        assert_eq!(track.keys.iter().map(|k| k.time).collect::<Vec<_>>(), vec![0.0, 1.0, 2.0]);
        assert_eq!(track.sample(0.5), 0.25);
    }

    #[test]
    fn viseme_track_maps_phonemes_to_morph_weights() {
        let map = VisemeMap::from_pairs([("AA", "FACIAL_MOUTH_AA"), ("U", "FACIAL_MOUTH_U")]);
        let mut track = VisemeTrack::new(map);
        track.add_phoneme(MorphTrack::new("AA", Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 0.8),
        ]));
        track.add_phoneme(MorphTrack::constant("U", 0.4));
        // This phoneme has no mapping, so it must contribute nothing.
        track.add_phoneme(MorphTrack::constant("OH", 1.0));

        assert_eq!(track.duration(), 1.0);
        let weights = track.sample(0.5);
        assert!((weights.get("FACIAL_MOUTH_AA") - 0.4).abs() < 1e-6);
        assert!((weights.get("FACIAL_MOUTH_U") - 0.4).abs() < 1e-6);
        assert_eq!(weights.get("FACIAL_MOUTH_OH"), 0.0);
    }

    #[test]
    fn viseme_track_sums_shared_targets_and_clamps() {
        let map = VisemeMap::from_pairs([("E", "FACIAL_MOUTH_WIDE"), ("IH", "FACIAL_MOUTH_WIDE")]);
        let track = VisemeTrack::new(map).with_phonemes(vec![
            MorphTrack::constant("E", 0.7),
            MorphTrack::constant("IH", 0.7),
        ]);
        assert_eq!(track.sample(0.0).get("FACIAL_MOUTH_WIDE"), 1.0);
    }
}
