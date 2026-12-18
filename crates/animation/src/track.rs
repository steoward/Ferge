//! Keyframe tracks and interpolation.
//!
//! Each bone in an engine typically owns three tracks (translation, rotation,
//! scale). Interpolation is chosen per track: step for events, linear for
//! position, and slerp for rotation — the standard split that keeps
//! quaternions on the unit sphere.
//!
//! # Key policy
//!
//! Key **times** must be finite. Every insert path ([`ScalarTrack::with_keys`],
//! [`ScalarTrack::add`] and the same methods on the other track types, plus the
//! [`TransformTrack`] builders) ignores a key whose time is NaN or ±inf
//! instead of inserting it, so [`ScalarTrack::duration`] is always finite and
//! describes only accepted keys. [`Keyframe::new`] does not validate: it keeps
//! the time it is given, and filtering happens when the key enters a track.
//! The `keys` fields are public, so hostile times can still be pushed
//! directly; sampling and `duration()` stay total for them, but that is
//! outside the supported path.
//!
//! Key **values** are stored exactly as authored. Every `sample*` output is
//! finite: when interpolation produces NaN or ±inf, the track holds the most
//! recent key with a finite value (the type's neutral value when there is
//! none) — `0.0`, `Vec3::ZERO`, or `Quat::IDENTITY`. Quaternion samples that
//! are non-finite or zero-length follow the same rule. Morph weights keep
//! their documented weight domain instead: the sampled value is clamped to
//! `0..=1` and NaN collapses to zero.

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
///
/// The time is stored as given; track insert paths ignore non-finite times
/// (see the [module key policy](self)).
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
///
/// Total for every `f32`: NaN resolves to the last key (+ and − NaN alike),
/// and duplicate timestamps resolve to the last key at or before `time`.
/// Construction de-duplicates and drops non-finite times; duplicates or
/// non-finite times can only appear if callers push into the public `keys`
/// field directly.
fn find_segment<T>(keys: &[Keyframe<T>], time: f32) -> Option<usize> {
    if keys.is_empty() {
        return None;
    }
    debug_assert!(
        keys.windows(2)
            .all(|pair| pair[0].time.total_cmp(&pair[1].time).is_le()),
        "track keys must be sorted by time; construct through with_keys or add"
    );
    if time.is_nan() {
        return Some(keys.len() - 1);
    }
    let after = keys.partition_point(|k| k.time <= time);
    Some(after.saturating_sub(1))
}

/// The track's playback length: the largest finite key time (zero when none).
///
/// Deliberately not `keys.last()`: `keys` is public, so a caller can push a
/// key out of order, and the duration must still describe the longest key.
/// Non-finite times are excluded for the same reason they are rejected on
/// insert: they have no position on the timeline, and a NaN would poison every
/// downstream duration. The result is therefore always finite and describes
/// only accepted keys.
fn keys_duration<T>(keys: &[Keyframe<T>]) -> f32 {
    keys.iter()
        .map(|k| k.time)
        .filter(|time| time.is_finite())
        .max_by(|a, b| a.total_cmp(b))
        .unwrap_or(0.0)
}

/// Sorts keys by time and collapses duplicate timestamps, keeping the last
/// key authored for each time.
///
/// Keys with a non-finite time are dropped first: they have no position on
/// the timeline and would make `duration()` non-finite. Every track type
/// shares this one rule: for a repeated timestamp the last key wins, both in
/// [`with_keys`](ScalarTrack::with_keys) input order and in
/// [`add`](ScalarTrack::add) call order.
fn sort_and_dedup<T>(keys: &mut Vec<Keyframe<T>>) {
    keys.retain(|key| key.time.is_finite());
    // `-0.0` and `+0.0` are the same timestamp under `==` but distinct under
    // `total_cmp`; treating them as equal keeps the sort stable for them, so
    // input order (and therefore "last authored wins") survives.
    keys.sort_by(|a, b| {
        if a.time == b.time {
            std::cmp::Ordering::Equal
        } else {
            a.time.total_cmp(&b.time)
        }
    });
    keys.dedup_by(|later, earlier| {
        if later.time == earlier.time {
            // `dedup_by` drops `later`; move its value into the kept slot so
            // the last authored key wins.
            std::mem::swap(earlier, later);
            true
        } else {
            false
        }
    });
}

/// Inserts a key at its sorted position, replacing any key at the same time.
///
/// A key with a non-finite time is ignored: see the module key policy.
fn insert_key<T>(keys: &mut Vec<Keyframe<T>>, key: Keyframe<T>) {
    if !key.time.is_finite() {
        return;
    }
    keys.retain(|k| k.time != key.time);
    let pos = keys
        .partition_point(|k| k.time.total_cmp(&key.time).is_lt());
    keys.insert(pos, key);
}

/// Non-finite cubic tangents are treated as zero so they cannot poison a
/// segment (including its endpoints via `0 * NaN`).
fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// The span between two key times, or `None` when it is not finite.
///
/// Hermite tangents are slopes scaled by the span, so an infinite span turns
/// the default zero tangent into `0 * inf = NaN`. Key times are public input;
/// a non-finite span means there is no meaningful cubic segment.
fn finite_span(a: f32, b: f32) -> Option<f32> {
    let span = b - a;
    span.is_finite().then_some(span)
}

fn finite_vec3(value: Vec3) -> Vec3 {
    Vec3::new(
        finite_or_zero(value.x),
        finite_or_zero(value.y),
        finite_or_zero(value.z),
    )
}

fn is_finite_vec3(value: Vec3) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

/// A quaternion a sampler can return: finite components and non-zero length.
/// Zero is degenerate for a rotation even though it is finite.
fn is_usable_quat(value: Quat) -> bool {
    value.x.is_finite()
        && value.y.is_finite()
        && value.z.is_finite()
        && value.w.is_finite()
        && value.length() > 0.0
}

/// The most recent key value at or before `time` that `valid` accepts, or
/// `fallback` when no such key exists.
///
/// This is the documented fallback for a non-finite sample: an invalid key
/// value is skipped and the previous valid one is held, so authored data is
/// preserved without ever emitting NaN/±inf.
fn previous_valid<T: Copy>(
    keys: &[Keyframe<T>],
    time: f32,
    valid: impl Fn(T) -> bool,
    fallback: T,
) -> T {
    let end = find_segment(keys, time).map_or(0, |i| i + 1);
    keys[..end]
        .iter()
        .rev()
        .map(|key| key.value)
        .find(|value| valid(*value))
        .unwrap_or(fallback)
}

fn finite_scalar(value: f32, keys: &[Keyframe<f32>], time: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        previous_valid(keys, time, f32::is_finite, 0.0)
    }
}

fn finite_vec(value: Vec3, keys: &[Keyframe<Vec3>], time: f32) -> Vec3 {
    if is_finite_vec3(value) {
        value
    } else {
        previous_valid(keys, time, is_finite_vec3, Vec3::ZERO)
    }
}

fn finite_quat(value: Quat, keys: &[Keyframe<Quat>], time: f32) -> Quat {
    if is_usable_quat(value) {
        value
    } else {
        previous_valid(keys, time, is_usable_quat, Quat::IDENTITY)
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
    let span = b - a;
    if span.is_nan() || span <= 0.0 {
        // Duplicate, unsorted or NaN bounds: there is no segment to walk.
        return Some(0.0);
    }
    if time <= a {
        return Some(0.0);
    }
    if time >= b {
        return Some(1.0);
    }
    if !span.is_finite() {
        // An infinite bound leaves no finite parameter (`inf / inf` is NaN);
        // hold the segment start, matching the cubic finite-span fallback.
        return Some(0.0);
    }
    Some(((time - a) / span).clamp(0.0, 1.0))
}

/// Scalar keyframe track.
#[derive(Debug, Clone)]
pub struct ScalarTrack {
    /// Keys sorted by time. [`with_keys`](Self::with_keys) and
    /// [`add`](Self::add) maintain the order and drop non-finite times; push
    /// directly only if the new keys stay sorted, or sampling cannot
    /// binary-search them.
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

    /// Replaces the keys, sorting them, dropping non-finite times and keeping
    /// the last key for any duplicated timestamp.
    pub fn with_keys(mut self, keys: Vec<Keyframe<f32>>) -> Self {
        self.keys = keys;
        sort_and_dedup(&mut self.keys);
        self
    }

    /// Inserts a key, replacing any existing key at the same time. A key with
    /// a non-finite time is ignored.
    pub fn add(&mut self, key: Keyframe<f32>) {
        insert_key(&mut self.keys, key);
    }

    /// The playback length. Always finite: non-finite key times are not
    /// accepted, and are ignored even if pushed directly into `keys`.
    pub fn duration(&self) -> f32 {
        keys_duration(&self.keys)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Samples at `time`; an empty track yields `0.0`.
    ///
    /// Always finite: a non-finite interpolated value holds the most recent
    /// finite key, or zero when there is none.
    pub fn sample(&self, time: f32) -> f32 {
        sample_scalar(&self.keys, self.interpolation, time)
    }
}

/// Shared raw scalar sampling for [`ScalarTrack`] and [`MorphTrack`].
///
/// The result may be non-finite for non-finite key values; callers apply
/// their own output policy ([`sample_scalar`] or the morph weight domain).
fn sample_scalar_raw(keys: &[Keyframe<f32>], interpolation: Interpolation, time: f32) -> f32 {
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
            // Exact endpoints must return the key value: the Hermite basis is
            // zero for both tangents there, but `0 * NaN`/`0 * inf` is NaN.
            if t == 0.0 {
                return a.value;
            }
            if t == 1.0 {
                return b.value;
            }
            let Some(span) = finite_span(a.time, b.time) else {
                // Non-finite key times: hold the segment start rather than
                // feeding NaN through the Hermite basis.
                return a.value;
            };
            hermite(
                a.value,
                b.value,
                finite_or_zero(a.out_tangent) * span,
                finite_or_zero(b.in_tangent) * span,
                t,
            )
        }
    }
}

/// Scalar sampling with the module's finite-output policy: a non-finite
/// interpolated value holds the most recent finite key, or zero.
fn sample_scalar(keys: &[Keyframe<f32>], interpolation: Interpolation, time: f32) -> f32 {
    let value = sample_scalar_raw(keys, interpolation, time);
    finite_scalar(value, keys, time)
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
    /// Keys sorted by time; see [`ScalarTrack::keys`].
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

    /// Replaces the keys, sorting them, dropping non-finite times and keeping
    /// the last key for any duplicated timestamp.
    pub fn with_keys(mut self, keys: Vec<Keyframe<f32>>) -> Self {
        self.keys = keys;
        sort_and_dedup(&mut self.keys);
        self
    }

    /// Inserts a key, replacing any existing key at the same time. A key with
    /// a non-finite time is ignored.
    pub fn add(&mut self, key: Keyframe<f32>) {
        insert_key(&mut self.keys, key);
    }

    /// The playback length. Always finite: non-finite key times are not
    /// accepted, and are ignored even if pushed directly into `keys`.
    pub fn duration(&self) -> f32 {
        keys_duration(&self.keys)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Samples the weight, clamping to `0..=1` (cubic interpolation can
    /// overshoot) and collapsing NaN to zero. An empty track yields `0.0`.
    /// The output is always finite: ±inf saturates to the weight bounds.
    pub fn sample(&self, time: f32) -> f32 {
        let value = sample_scalar_raw(&self.keys, self.interpolation, time);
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

    /// Replaces the phoneme tracks; a later track for the same phoneme wins.
    pub fn with_phonemes(mut self, phonemes: Vec<MorphTrack>) -> Self {
        for track in phonemes {
            self.add_phoneme(track);
        }
        self
    }

    /// Adds a phoneme weight track. Its `target` is the phoneme key.
    ///
    /// There is one track per phoneme: adding a second track for an existing
    /// phoneme replaces the first, matching how a later clip morph channel
    /// wins for the same target.
    pub fn add_phoneme(&mut self, track: MorphTrack) {
        if let Some(existing) = self
            .phonemes
            .iter_mut()
            .find(|existing| existing.target == track.target)
        {
            *existing = track;
        } else {
            self.phonemes.push(track);
        }
    }

    /// The playback length. Always finite: each phoneme track's duration is
    /// finite (non-finite key times are not accepted).
    pub fn duration(&self) -> f32 {
        self.phonemes
            .iter()
            .map(MorphTrack::duration)
            .fold(0.0, f32::max)
    }

    /// Resolves every phoneme track at `time` into morph-target weights.
    ///
    /// Unmapped phonemes are ignored. Mapped phonemes always create their
    /// target entry, even at weight zero, so presence matches clip morph
    /// channels. Contributions to the same target are summed and clamped to
    /// `0..=1`.
    pub fn sample(&self, time: f32) -> MorphWeights {
        let mut weights = MorphWeights::new();
        for track in &self.phonemes {
            if let Some(target) = self.visemes.target(&track.target) {
                weights.add(target, track.sample(time));
            }
        }
        weights
    }
}

/// Vector keyframe track.
#[derive(Debug, Clone)]
pub struct VectorTrack {
    /// Keys sorted by time; see [`ScalarTrack::keys`].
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

    /// Replaces the keys, sorting them, dropping non-finite times and keeping
    /// the last key for any duplicated timestamp.
    pub fn with_keys(mut self, keys: Vec<Keyframe<Vec3>>) -> Self {
        self.keys = keys;
        sort_and_dedup(&mut self.keys);
        self
    }

    /// Inserts a key, replacing any existing key at the same time. A key with
    /// a non-finite time is ignored.
    pub fn add(&mut self, key: Keyframe<Vec3>) {
        insert_key(&mut self.keys, key);
    }

    /// The playback length. Always finite: non-finite key times are not
    /// accepted, and are ignored even if pushed directly into `keys`.
    pub fn duration(&self) -> f32 {
        keys_duration(&self.keys)
    }

    /// Samples at `time`; an empty track yields `Vec3::ZERO`.
    ///
    /// Always finite: a non-finite interpolated value holds the most recent
    /// finite key, or `Vec3::ZERO` when there is none.
    pub fn sample(&self, time: f32) -> Vec3 {
        let value = self.sample_raw(time);
        finite_vec(value, &self.keys, time)
    }

    /// Un-sanitised sampling; [`Self::sample`] applies the finite-output policy.
    fn sample_raw(&self, time: f32) -> Vec3 {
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
                if t == 0.0 {
                    return a.value;
                }
                if t == 1.0 {
                    return b.value;
                }
                let Some(span) = finite_span(a.time, b.time) else {
                    return a.value;
                };
                hermite_vec3(
                    a.value,
                    b.value,
                    finite_vec3(a.out_tangent) * span,
                    finite_vec3(b.in_tangent) * span,
                    t,
                )
            }
        }
    }
}

/// Quaternion keyframe track. Interpolating quaternions must use slerp; lerp
/// followed by renormalisation shrinks the rotation on fast spins.
#[derive(Debug, Clone)]
pub struct QuaternionTrack {
    /// Keys sorted by time; see [`ScalarTrack::keys`].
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

    /// Replaces the keys, sorting them, dropping non-finite times and keeping
    /// the last key for any duplicated timestamp.
    pub fn with_keys(mut self, keys: Vec<Keyframe<Quat>>) -> Self {
        self.keys = keys;
        sort_and_dedup(&mut self.keys);
        self
    }

    /// Inserts a key, replacing any existing key at the same time. A key with
    /// a non-finite time is ignored.
    pub fn add(&mut self, key: Keyframe<Quat>) {
        insert_key(&mut self.keys, key);
    }

    /// The playback length. Always finite: non-finite key times are not
    /// accepted, and are ignored even if pushed directly into `keys`.
    pub fn duration(&self) -> f32 {
        keys_duration(&self.keys)
    }

    /// Samples at `time`; an empty track yields `Quat::IDENTITY`.
    ///
    /// Always finite: a non-finite or zero-length result holds the most
    /// recent usable key, or `Quat::IDENTITY` when there is none.
    pub fn sample(&self, time: f32) -> Quat {
        let value = self.sample_raw(time);
        finite_quat(value, &self.keys, time)
    }

    /// Un-sanitised sampling; [`Self::sample`] applies the finite-output policy.
    fn sample_raw(&self, time: f32) -> Quat {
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

    /// Replaces the rotation keys (sorted, duplicates collapsed, non-finite
    /// times dropped).
    pub fn with_rotation_keys(mut self, keys: Vec<Keyframe<Quat>>) -> Self {
        self.rotation = QuaternionTrack::new(Interpolation::Linear).with_keys(keys);
        self
    }

    /// Replaces the translation keys (sorted, duplicates collapsed,
    /// non-finite times dropped).
    pub fn with_translation_keys(mut self, keys: Vec<Keyframe<Vec3>>) -> Self {
        self.translation = VectorTrack::new(Interpolation::Linear).with_keys(keys);
        self
    }

    /// The playback length. Always finite: each sub-track duration is finite.
    pub fn duration(&self) -> f32 {
        self.translation
            .duration()
            .max(self.rotation.duration())
            .max(self.scale.duration())
    }

    /// Samples translation, rotation and scale.
    ///
    /// An empty scale sub-track means "unauthored" and yields `Vec3::ONE`
    /// (identity) rather than `Vec3::ZERO`, which would flatten the bone.
    pub fn sample(&self, time: f32) -> Transform {
        let scale = if self.scale.keys.is_empty() {
            Vec3::ONE
        } else {
            self.scale.sample(time)
        };
        Transform::new(
            self.translation.sample(time),
            self.rotation.sample(time),
            scale,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_are_total_for_nan_times() {
        let scalar = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 10.0),
        ]);
        let vector = VectorTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO),
            Keyframe::new(1.0, Vec3::new(3.0, 0.0, 0.0)),
        ]);
        let last_quat = Quat::from_axis_angle(Vec3::UP, 1.0);
        let quaternion = QuaternionTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Quat::IDENTITY),
            Keyframe::new(1.0, last_quat),
        ]);
        let morph = MorphTrack::new("FACIAL_X", Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 0.75),
        ]);

        for time in [f32::NAN, -f32::NAN] {
            // Both NaN signs resolve to the last key instead of panicking.
            assert_eq!(scalar.sample(time), 10.0);
            assert_eq!(vector.sample(time), Vec3::new(3.0, 0.0, 0.0));
            assert!(quaternion.sample(time).dot(&last_quat).abs() > 0.9999);
            assert_eq!(morph.sample(time), 0.75);
        }
    }

    #[test]
    fn duplicate_key_times_resolve_last_wins() {
        // with_keys: the last key in input order wins for a repeated time.
        let linear = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(1.0, 10.0),
            Keyframe::new(1.0, 20.0),
            Keyframe::new(1.0, 30.0),
            Keyframe::new(0.0, 0.0),
            Keyframe::new(2.0, 40.0),
        ]);
        assert_eq!(linear.keys.len(), 3, "duplicate timestamps are collapsed");
        assert!((linear.sample(0.999) - 30.0 * 0.999).abs() < 1e-4);
        assert_eq!(linear.sample(1.0), 30.0);

        // Step mode follows the same rule.
        let step = ScalarTrack::new(Interpolation::Step).with_keys(vec![
            Keyframe::new(1.0, 10.0),
            Keyframe::new(1.0, 30.0),
        ]);
        assert_eq!(step.keys.len(), 1);
        assert_eq!(step.sample(1.0), 30.0);

        // add(): a later insertion replaces the earlier key, so both
        // construction paths agree.
        let mut added = ScalarTrack::new(Interpolation::Linear);
        added.add(Keyframe::new(1.0, 10.0));
        added.add(Keyframe::new(1.0, 20.0));
        added.add(Keyframe::new(1.0, 30.0));
        assert_eq!(added.keys.len(), 1);
        assert_eq!(added.sample(1.0), 30.0);

        // -0.0 and +0.0 are the same time: the later key wins.
        let signed = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(-0.0, 10.0),
            Keyframe::new(0.0, 20.0),
            Keyframe::new(1.0, 30.0),
        ]);
        assert_eq!(signed.keys.len(), 2);
        assert_eq!(signed.sample(0.0), 20.0);
        assert_eq!(signed.sample(-0.0), 20.0);

        // The opposite authoring order must still keep the last key: -0.0 and
        // +0.0 compare equal, so a stable sort has to preserve input order
        // instead of total_cmp's -0 < +0 ordering.
        let reversed = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 20.0),
            Keyframe::new(-0.0, 10.0),
            Keyframe::new(1.0, 30.0),
        ]);
        assert_eq!(reversed.keys.len(), 2);
        assert_eq!(
            reversed.sample(0.0),
            10.0,
            "the later-authored -0.0 key must win"
        );
    }

    #[test]
    fn cubic_tracks_ignore_non_finite_tangents() {
        let scalar = ScalarTrack::new(Interpolation::Cubic).with_keys(vec![
            Keyframe::new(0.0, 0.0).with_tangents(0.0, f32::NAN),
            Keyframe::new(1.0, 1.0).with_tangents(f32::INFINITY, 0.0),
        ]);
        assert_eq!(scalar.sample(0.0), 0.0);
        assert_eq!(scalar.sample(1.0), 1.0);
        assert!(scalar.sample(0.5).is_finite());

        let morph = MorphTrack::new("FACIAL_X", Interpolation::Cubic).with_keys(vec![
            Keyframe::new(0.0, 0.0).with_tangents(0.0, f32::NEG_INFINITY),
            Keyframe::new(1.0, 1.0).with_tangents(f32::NAN, 0.0),
        ]);
        assert_eq!(morph.sample(0.0), 0.0);
        assert_eq!(morph.sample(1.0), 1.0);
        assert!(morph.sample(0.5).is_finite());

        let vector = VectorTrack::new(Interpolation::Cubic).with_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO).with_tangents(Vec3::ZERO, Vec3::new(f32::NAN, 0.0, 0.0)),
            Keyframe::new(1.0, Vec3::new(1.0, 0.0, 0.0))
                .with_tangents(Vec3::new(f32::INFINITY, 0.0, 0.0), Vec3::ZERO),
        ]);
        assert_eq!(vector.sample(0.0), Vec3::ZERO);
        assert_eq!(vector.sample(1.0), Vec3::new(1.0, 0.0, 0.0));
        let mid = vector.sample(0.5);
        assert!(mid.x.is_finite() && mid.y.is_finite() && mid.z.is_finite());
    }

    #[test]
    fn cubic_tracks_stay_finite_when_key_times_span_infinity() {
        // `keys` is public, so hostile key times reach the sampler. An
        // infinite span used to turn the default zero tangents into
        // `0 * inf = NaN`. The insert paths now drop non-finite times, so
        // this data is pushed directly to keep pinning the sampler itself.
        let mut scalar = ScalarTrack::new(Interpolation::Cubic);
        scalar.keys.push(Keyframe::new(f32::NEG_INFINITY, 0.0));
        scalar.keys.push(Keyframe::new(0.0, 1.0));
        assert!(
            scalar.sample(-1.0).is_finite(),
            "infinite span produced {}",
            scalar.sample(-1.0)
        );

        let mut vector = VectorTrack::new(Interpolation::Cubic);
        vector.keys.push(Keyframe::new(f32::NEG_INFINITY, Vec3::ZERO));
        vector.keys.push(Keyframe::new(0.0, Vec3::ONE));
        let sampled = vector.sample(-1.0);
        assert!(
            sampled.x.is_finite() && sampled.y.is_finite() && sampled.z.is_finite(),
            "infinite span produced {sampled:?}"
        );

        // Finite times can still span to infinity by overflow.
        let wide = ScalarTrack::new(Interpolation::Cubic).with_keys(vec![
            Keyframe::new(-f32::MAX, 0.0),
            Keyframe::new(f32::MAX, 1.0),
        ]);
        assert!(
            wide.sample(1e38).is_finite(),
            "overflowing span produced {}",
            wide.sample(1e38)
        );
    }

    #[test]
    fn tracks_stay_finite_when_a_key_time_is_infinite() {
        // `keys` is public input: an infinite bound turns the parameter
        // `(time - a) / (b - a)` into `inf / inf = NaN` for every sample
        // inside the segment. The insert paths now drop non-finite times, so
        // the hostile keys are pushed directly to keep pinning the sampler.
        let mut scalar = ScalarTrack::new(Interpolation::Linear);
        scalar.keys.push(Keyframe::new(f32::NEG_INFINITY, 3.0));
        scalar.keys.push(Keyframe::new(0.0, 10.0));
        assert_eq!(scalar.sample(-1.0), 3.0);
        assert_eq!(scalar.sample(f32::NEG_INFINITY), 3.0);

        let mut vector = VectorTrack::new(Interpolation::Linear);
        vector.keys.push(Keyframe::new(f32::NEG_INFINITY, Vec3::ONE));
        vector.keys.push(Keyframe::new(0.0, Vec3::splat(10.0)));
        assert_eq!(vector.sample(-1.0), Vec3::ONE);

        let mut quaternion = QuaternionTrack::new(Interpolation::Linear);
        quaternion.keys.push(Keyframe::new(f32::NEG_INFINITY, Quat::IDENTITY));
        quaternion
            .keys
            .push(Keyframe::new(0.0, Quat::from_axis_angle(Vec3::UP, 1.0)));
        let rotation = quaternion.sample(-1.0);
        assert!(
            rotation.x.is_finite()
                && rotation.y.is_finite()
                && rotation.z.is_finite()
                && rotation.w.is_finite(),
            "infinite key time produced {rotation:?}"
        );

        let mut morph = MorphTrack::new("FACIAL_X", Interpolation::Linear);
        morph.keys.push(Keyframe::new(f32::NEG_INFINITY, 0.25));
        morph.keys.push(Keyframe::new(0.0, 0.75));
        assert_eq!(morph.sample(-1.0), 0.25);

        // An infinite upper bound has no finite parameter either: finite
        // samples hold the segment start, and an exact +inf sample lands on
        // the last key through `find_segment`.
        let mut open_end = ScalarTrack::new(Interpolation::Linear);
        open_end.keys.push(Keyframe::new(0.0, 4.0));
        open_end.keys.push(Keyframe::new(f32::INFINITY, 9.0));
        assert_eq!(open_end.sample(1.0), 4.0);
        assert_eq!(open_end.sample(f32::INFINITY), 9.0);
    }

    #[test]
    fn non_finite_key_times_are_ignored_and_duration_stays_finite() {
        let hostile = [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

        // with_keys: only finite times are inserted, so duration describes
        // exactly the accepted keys.
        for time in hostile {
            let scalar = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, 1.0),
                Keyframe::new(time, 2.0),
                Keyframe::new(1.0, 3.0),
            ]);
            assert_eq!(scalar.len(), 2, "time {time}");
            assert_eq!(scalar.duration(), 1.0, "time {time}");

            let vector = VectorTrack::new(Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, Vec3::ONE),
                Keyframe::new(time, Vec3::ZERO),
            ]);
            assert_eq!(vector.keys.len(), 1, "time {time}");
            assert_eq!(vector.duration(), 0.0, "time {time}");

            let quaternion = QuaternionTrack::new(Interpolation::Linear).with_keys(vec![
                Keyframe::new(time, Quat::IDENTITY),
                Keyframe::new(2.0, Quat::IDENTITY),
            ]);
            assert_eq!(quaternion.keys.len(), 1, "time {time}");
            assert_eq!(quaternion.duration(), 2.0, "time {time}");

            let morph = MorphTrack::new("FACIAL_X", Interpolation::Linear).with_keys(vec![
                Keyframe::new(time, 1.0),
                Keyframe::new(3.0, 0.5),
            ]);
            assert_eq!(morph.len(), 1, "time {time}");
            assert_eq!(morph.duration(), 3.0, "time {time}");
        }

        // A track made only of rejected keys is empty, and its duration is 0.
        let only_hostile = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(f32::NAN, 1.0),
            Keyframe::new(f32::INFINITY, 2.0),
        ]);
        assert!(only_hostile.is_empty());
        assert_eq!(only_hostile.duration(), 0.0);

        // add(): a rejected key never grows the track; an accepted one does.
        let mut added = ScalarTrack::new(Interpolation::Step);
        for time in hostile {
            added.add(Keyframe::new(time, 1.0));
        }
        assert_eq!(added.len(), 0);
        assert_eq!(added.duration(), 0.0);
        added.add(Keyframe::new(1.0, 1.0));
        assert_eq!(added.len(), 1);
        assert_eq!(added.duration(), 1.0);

        // The builders go through with_keys, so they filter too.
        let transform = TransformTrack::new(Interpolation::Linear)
            .with_translation_keys(vec![
                Keyframe::new(f32::NAN, Vec3::ONE),
                Keyframe::new(0.0, Vec3::ONE),
            ])
            .with_rotation_keys(vec![
                Keyframe::new(f32::INFINITY, Quat::IDENTITY),
                Keyframe::new(0.0, Quat::IDENTITY),
            ]);
        assert_eq!(transform.translation.keys.len(), 1);
        assert_eq!(transform.rotation.keys.len(), 1);
        assert!(transform.duration().is_finite());

        // Direct pushes bypass the filter; duration still stays finite and
        // ignores the unaccepted times.
        let mut pushed = ScalarTrack::new(Interpolation::Linear);
        pushed.keys.push(Keyframe::new(f32::NAN, 1.0));
        pushed.keys.push(Keyframe::new(f32::INFINITY, 2.0));
        pushed.keys.push(Keyframe::new(2.0, 3.0));
        assert_eq!(pushed.duration(), 2.0);
        assert!(pushed.duration().is_finite());

        // Composed durations stay finite as well.
        let mut hostile_morph = MorphTrack::new("AA", Interpolation::Linear);
        hostile_morph.keys.push(Keyframe::new(f32::INFINITY, 1.0));
        let mut viseme = VisemeTrack::new(VisemeMap::new());
        viseme.add_phoneme(hostile_morph);
        assert_eq!(viseme.duration(), 0.0);
        assert!(viseme.duration().is_finite());
    }

    #[test]
    fn non_finite_key_values_sample_to_the_documented_fallback() {
        // Scalar: the most recent finite key is held; with no finite key the
        // fallback is zero.
        let scalar = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 5.0),
            Keyframe::new(1.0, f32::NAN),
            Keyframe::new(2.0, f32::INFINITY),
        ]);
        for time in [0.5, 1.0, 1.5, 2.0] {
            assert_eq!(scalar.sample(time), 5.0, "at {time}");
        }
        let no_valid_key = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, f32::NAN),
            Keyframe::new(1.0, f32::INFINITY),
        ]);
        for time in [0.0, 0.5, 1.0] {
            assert_eq!(no_valid_key.sample(time), 0.0, "at {time}");
        }

        // Vector: a value with any non-finite component is replaced as a
        // whole by the most recent finite key.
        let vector = VectorTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Vec3::new(1.0, 2.0, 3.0)),
            Keyframe::new(1.0, Vec3::new(f32::INFINITY, 0.0, 0.0)),
            Keyframe::new(2.0, Vec3::new(0.0, f32::NAN, 0.0)),
        ]);
        for time in [0.5, 1.0, 1.5, 2.0] {
            assert_eq!(vector.sample(time), Vec3::new(1.0, 2.0, 3.0), "at {time}");
        }
        let empty_vector = VectorTrack::new(Interpolation::Linear)
            .with_keys(vec![Keyframe::new(0.0, Vec3::new(f32::NAN, 0.0, 0.0))]);
        assert_eq!(empty_vector.sample(0.0), Vec3::ZERO);

        // Quaternion: non-finite and zero-length values are degenerate; the
        // most recent usable key is held, else identity.
        let start = Quat::from_axis_angle(Vec3::UP, 0.5);
        let quaternion = QuaternionTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, start),
            Keyframe::new(1.0, Quat::new(f32::NAN, 0.0, 0.0, 0.0)),
            Keyframe::new(2.0, Quat::new(0.0, 0.0, 0.0, 0.0)),
        ]);
        for time in [0.5, 1.0, 1.5, 2.0] {
            let rotation = quaternion.sample(time);
            assert_eq!(rotation, start, "at {time}");
            assert!(
                rotation.x.is_finite()
                    && rotation.y.is_finite()
                    && rotation.z.is_finite()
                    && rotation.w.is_finite(),
                "at {time}: {rotation:?}"
            );
        }
        let degenerate = QuaternionTrack::new(Interpolation::Step)
            .with_keys(vec![Keyframe::new(0.0, Quat::new(0.0, 0.0, 0.0, 0.0))]);
        assert_eq!(degenerate.sample(0.0), Quat::IDENTITY);

        // Morph keeps its documented weight domain: NaN collapses to zero,
        // ±inf saturates to the bounds.
        let morph = MorphTrack::new("FACIAL_X", Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.5),
            Keyframe::new(1.0, f32::NAN),
        ]);
        assert_eq!(morph.sample(0.5), 0.0);
        assert_eq!(morph.sample(1.0), 0.0);
        assert_eq!(MorphTrack::constant("FACIAL_Y", f32::INFINITY).sample(0.0), 1.0);
        assert_eq!(
            MorphTrack::constant("FACIAL_Z", f32::NEG_INFINITY).sample(0.0),
            0.0
        );

        // A composed transform never leaks a non-finite component.
        let transform = TransformTrack::new(Interpolation::Linear)
            .with_translation_keys(vec![Keyframe::new(0.0, Vec3::new(f32::NAN, 1.0, 2.0))])
            .with_rotation_keys(vec![Keyframe::new(
                0.0,
                Quat::new(f32::NAN, 0.0, 0.0, 1.0),
            )]);
        let sampled = transform.sample(0.0);
        assert!(
            sampled.position.x.is_finite()
                && sampled.position.y.is_finite()
                && sampled.position.z.is_finite(),
            "{:?}",
            sampled.position
        );
        assert_eq!(sampled.rotation, Quat::IDENTITY);
    }

    #[test]
    fn valid_tracks_keep_their_exact_samples() {
        // Finite times and values take exactly the same arithmetic as before
        // the policy: sanitising only runs on an invalid result, so valid
        // samples keep their bits.
        let scalar = ScalarTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 10.0),
        ]);
        assert_eq!(scalar.sample(0.25).to_bits(), 2.5f32.to_bits());

        let step = ScalarTrack::new(Interpolation::Step).with_keys(vec![
            Keyframe::new(0.0, 3.0),
            Keyframe::new(1.0, 4.0),
        ]);
        assert_eq!(step.sample(0.75).to_bits(), 3.0f32.to_bits());

        let cubic = ScalarTrack::new(Interpolation::Cubic).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 1.0),
        ]);
        assert_eq!(cubic.sample(0.5).to_bits(), 0.5f32.to_bits());

        let vector = VectorTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO),
            Keyframe::new(1.0, Vec3::new(2.0, 4.0, 6.0)),
        ]);
        assert_eq!(vector.sample(0.25), Vec3::new(0.5, 1.0, 1.5));

        let a = Quat::from_axis_angle(Vec3::UP, 0.5);
        let b = Quat::from_axis_angle(Vec3::UP, 2.5);
        let quaternion = QuaternionTrack::new(Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, a),
            Keyframe::new(1.0, b),
        ]);
        let sampled = quaternion.sample(0.3);
        let expected = a.slerp(&b, 0.3);
        for (got, want) in [
            (sampled.x, expected.x),
            (sampled.y, expected.y),
            (sampled.z, expected.z),
            (sampled.w, expected.w),
        ] {
            assert_eq!(got.to_bits(), want.to_bits());
        }
    }

    #[test]
    fn transform_track_treats_empty_scale_as_identity() {
        let mut track = TransformTrack::new(Interpolation::Linear);
        track.scale = VectorTrack::new(Interpolation::Linear);
        assert_eq!(track.sample(0.0).scale, Vec3::ONE);
    }

    #[test]
    fn viseme_track_keeps_mapped_zero_weights_and_replaces_duplicates() {
        let map = VisemeMap::from_pairs([("AA", "FACIAL_MOUTH_AA")]);

        // Duplicate phoneme tracks replace rather than double-count.
        let mut track = VisemeTrack::new(map.clone());
        track.add_phoneme(MorphTrack::constant("AA", 0.4));
        track.add_phoneme(MorphTrack::constant("AA", 0.4));
        assert_eq!(track.phonemes.len(), 1);
        let weights = track.sample(0.0);
        assert!(weights.contains("FACIAL_MOUTH_AA"));
        assert_eq!(weights.get("FACIAL_MOUTH_AA"), 0.4);

        // A mapped phoneme at weight zero still creates its target entry.
        let zero = VisemeTrack::new(map).with_phonemes(vec![MorphTrack::constant("AA", 0.0)]);
        let weights = zero.sample(0.0);
        assert!(weights.contains("FACIAL_MOUTH_AA"));
        assert_eq!(weights.get("FACIAL_MOUTH_AA"), 0.0);

        // Unmapped phonemes still vanish.
        let unmapped =
            VisemeTrack::new(VisemeMap::new()).with_phonemes(vec![MorphTrack::constant("OH", 0.5)]);
        assert!(unmapped.sample(0.0).is_empty());
    }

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

    #[test]
    fn duration_describes_the_largest_key_even_when_keys_are_pushed_unsorted() {
        // `keys` is public, so a caller can bypass with_keys/add and break the
        // sorted invariant. duration() must still report the longest key
        // (sampling itself signals the misuse through a debug assertion).
        let mut scalar = ScalarTrack::new(Interpolation::Linear);
        scalar.keys.push(Keyframe::new(2.0, 20.0));
        scalar.keys.push(Keyframe::new(0.0, 0.0));
        scalar.keys.push(Keyframe::new(1.0, 10.0));
        assert_eq!(scalar.duration(), 2.0, "last() would have reported 1.0");

        let mut vector = VectorTrack::new(Interpolation::Linear);
        vector.keys.push(Keyframe::new(3.0, Vec3::ONE));
        vector.keys.push(Keyframe::new(1.0, Vec3::ZERO));
        assert_eq!(vector.duration(), 3.0);

        let mut quaternion = QuaternionTrack::new(Interpolation::Linear);
        quaternion.keys.push(Keyframe::new(0.5, Quat::IDENTITY));
        quaternion.keys.push(Keyframe::new(-1.0, Quat::IDENTITY));
        assert_eq!(quaternion.duration(), 0.5);

        let mut morph = MorphTrack::new("FACIAL_X", Interpolation::Linear);
        morph.keys.push(Keyframe::new(4.0, 1.0));
        morph.keys.push(Keyframe::new(2.0, 0.0));
        assert_eq!(morph.duration(), 4.0);
    }
}
