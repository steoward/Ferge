//! Animation clips: a set of bone tracks plus morph-target tracks.
//!
//! A clip owns one track per animated bone, indexed to match the skeleton.
//! Bones without a track simply hold their bind pose. Morph (blend shape)
//! tracks are keyed by target name and sampled alongside the bones, so one
//! clip can drive both a body and a face.

use crate::morph::MorphWeights;
use crate::track::{Interpolation, MorphTrack, TransformTrack};
use ow_math::Transform;

/// One channel of animated bone transforms, indexed by skeleton bone index.
#[derive(Debug, Clone)]
pub struct ClipChannel {
    pub bone: usize,
    pub track: TransformTrack,
}

/// The result of sampling a clip at a specific time.
#[derive(Debug, Clone)]
pub struct ClipSample {
    /// Local-space transform per bone. Bones with no channel keep
    /// `Transform::identity()`.
    pub locals: Vec<Transform>,
    /// Morph-target weights keyed by target name.
    pub morphs: MorphWeights,
    /// The sampled time, in seconds, after looping/clamping.
    pub normalized_time: f32,
}

/// How a clip behaves at the end of its duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WrapMode {
    /// Freeze on the last frame.
    Once,
    /// Jump back to the first frame.
    Loop,
    /// Ping-pong between first and last frame.
    PingPong,
}

/// A source animation: bone tracks, morph tracks, and timing metadata.
///
/// The fields are public, but `duration` is only maintained by
/// [`add_channel`](Self::add_channel) and
/// [`add_morph_channel`](Self::add_morph_channel). Pushing into `channels` /
/// `morph_channels` directly (or overwriting `duration`) bypasses that: a
/// zero/negative/non-finite duration has no time domain, so every sample
/// freezes on the first frame. Call [`refresh_duration`](Self::refresh_duration)
/// after mutating the channel vectors directly.
#[derive(Debug, Clone)]
pub struct AnimationClip {
    pub name: String,
    /// Bone channels. Later channels for the same bone win when sampled.
    pub channels: Vec<ClipChannel>,
    /// Facial / blend-shape channels, keyed by morph target name. Later
    /// channels for the same target win when sampled.
    pub morph_channels: Vec<MorphTrack>,
    /// Clip length in seconds, kept in sync by the `add_*` methods. A
    /// non-finite, zero or negative value maps every playback time to `0`
    /// (see [`map_time`](Self::map_time)).
    pub duration: f32,
    pub interpolation: Interpolation,
    pub wrap_mode: WrapMode,
    /// Playback speed multiplier. NaN behaves as `0` in
    /// [`map_time`](Self::map_time); infinities clamp to the ends.
    pub speed: f32,
}

impl AnimationClip {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            channels: Vec::new(),
            morph_channels: Vec::new(),
            duration: 0.0,
            interpolation: Interpolation::Linear,
            wrap_mode: WrapMode::Loop,
            speed: 1.0,
        }
    }

    /// Adds a channel animating `bone`.
    pub fn add_channel(&mut self, bone: usize, channel_track: TransformTrack) {
        let duration = channel_track.duration();
        self.channels.push(ClipChannel {
            bone,
            track: channel_track,
        });
        self.duration = self.duration.max(duration);
    }

    /// Adds a morph-target channel.
    ///
    /// A later channel for the same target wins when sampled, matching how a
    /// later bone channel for the same bone wins.
    pub fn add_morph_channel(&mut self, track: MorphTrack) {
        self.duration = self.duration.max(track.duration());
        self.morph_channels.push(track);
    }

    /// Recomputes `duration` as the longest bone or morph channel.
    ///
    /// The `add_*` methods already do this; call it after pushing into
    /// `channels` / `morph_channels` by hand (or after assigning `duration`
    /// directly), otherwise playback may be frozen at the first frame.
    pub fn refresh_duration(&mut self) {
        self.duration = self
            .channels
            .iter()
            .map(|channel| channel.track.duration())
            .chain(self.morph_channels.iter().map(MorphTrack::duration))
            .fold(0.0, f32::max);
    }

    pub fn with_wrap_mode(mut self, mode: WrapMode) -> Self {
        self.wrap_mode = mode;
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn bone_count(&self) -> usize {
        self.channels.len()
    }

    pub fn morph_channel_count(&self) -> usize {
        self.morph_channels.len()
    }

    /// Maps a raw playback time into the clip's time domain, honouring the
    /// wrap mode. Returns the effective time to sample at, always in
    /// `0..=duration` for a usable duration.
    ///
    /// Degenerate inputs are sanitised: a non-finite, zero or negative
    /// duration has no time domain and maps to `0`; a NaN time or speed
    /// (including the `0 * inf` product) maps to `0`; a non-NaN infinite
    /// product maps to the end for [`WrapMode::Once`] and to `0` for the
    /// wrapping modes. Ping-pong handles negative times by bouncing
    /// (`rem_euclid`) rather than mirroring below zero.
    pub fn map_time(&self, time: f32) -> f32 {
        map_playback_time(self.duration, self.speed, self.wrap_mode, time)
    }

    /// Samples the clip at raw playback `time` into an existing buffer,
    /// returning the morph weights.
    ///
    /// The first `bone_count` entries of `out` are overwritten (fewer when
    /// `out` is shorter); entries past `bone_count` are left untouched. This
    /// is the allocation-free sampling path for per-frame playback. The
    /// normalized time is not returned; call [`map_time`](Self::map_time)
    /// when it is needed.
    pub fn sample_into(
        &self,
        time: f32,
        bone_count: usize,
        out: &mut [Transform],
    ) -> MorphWeights {
        let sampled = self.map_time(time);
        let count = bone_count.min(out.len());

        for local in out.iter_mut().take(count) {
            *local = Transform::identity();
        }
        for channel in &self.channels {
            if channel.bone < count {
                out[channel.bone] = channel.track.sample(sampled);
            }
        }

        let mut morphs = MorphWeights::new();
        for track in &self.morph_channels {
            morphs.set(&track.target, track.sample(sampled));
        }
        morphs
    }

    /// Samples the clip at raw playback `time`, allocating a buffer sized to
    /// `bone_count`.
    pub fn sample(&self, time: f32, bone_count: usize) -> ClipSample {
        let mut locals = vec![Transform::identity(); bone_count];
        let morphs = self.sample_into(time, bone_count, &mut locals);

        let sampled = self.map_time(time);
        ClipSample {
            locals,
            morphs,
            normalized_time: if self.duration > 0.0 {
                sampled / self.duration
            } else {
                0.0
            },
        }
    }
}

/// Maps a raw playback time into `0..=duration` for an explicit wrap mode and
/// speed.
///
/// [`AnimationClip::map_time`] is the method form using the clip's own
/// settings; state machines use this directly to override looping per state.
/// Degenerate inputs follow the same rules as the method: a non-finite, zero
/// or negative duration has no time domain and maps to `0`; a NaN time or
/// speed (including the `0 * inf` product) maps to `0`; a non-NaN infinite
/// product maps to the end for [`WrapMode::Once`] and to `0` for the wrapping
/// modes.
pub fn map_playback_time(duration: f32, speed: f32, wrap_mode: WrapMode, time: f32) -> f32 {
    // Keep the f32 multiplication so existing callers see exactly the same
    // overflow/rounding behaviour, then map in f64.
    let t = time * speed;
    map_time_value(duration as f64, t as f64, wrap_mode) as f32
}

/// f64 variant of [`map_playback_time`], used by long-running state-machine
/// clocks where accumulating in f32 would overflow to infinity or lose small
/// frame deltas to the ULP.
pub(crate) fn map_playback_time_f64(
    duration: f64,
    speed: f64,
    wrap_mode: WrapMode,
    time: f64,
) -> f64 {
    map_time_value(duration, time * speed, wrap_mode)
}

/// Shared mapping for the f32 and f64 entry points, computed in f64 so huge
/// durations cannot overflow the Loop remainder.
fn map_time_value(duration: f64, t: f64, wrap_mode: WrapMode) -> f64 {
    let d = duration;
    if !d.is_finite() || d <= 0.0 {
        return 0.0;
    }
    if t.is_nan() {
        return 0.0;
    }
    match wrap_mode {
        WrapMode::Once => t.clamp(0.0, d),
        WrapMode::Loop => {
            if !t.is_finite() {
                return 0.0;
            }
            t.rem_euclid(d)
        }
        WrapMode::PingPong => {
            if !t.is_finite() {
                return 0.0;
            }
            let m = t.rem_euclid(2.0 * d);
            if m <= d {
                m
            } else {
                2.0 * d - m
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::Keyframe;
    use ow_math::Vec3;

    fn bone_track(translation: Vec3, end: f32) -> TransformTrack {
        TransformTrack::new(Interpolation::Linear).with_translation_keys(vec![
            Keyframe::new(0.0, Vec3::ZERO),
            Keyframe::new(end, translation),
        ])
    }

    #[test]
    fn clip_samples_bone_and_morph_channels() {
        let mut clip = AnimationClip::new("mixed");
        clip.add_channel(0, bone_track(Vec3::new(10.0, 0.0, 0.0), 2.0));
        clip.add_morph_channel(
            MorphTrack::new("FACIAL_JAW_OPEN", Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, 0.0),
                Keyframe::new(1.0, 1.0),
            ]),
        );

        assert_eq!(clip.channel_count(), 1);
        assert_eq!(clip.morph_channel_count(), 1);
        assert_eq!(clip.duration, 2.0, "duration covers the longest channel");

        let sample = clip.sample(0.5, 2);
        assert!((sample.locals[0].position.x - 2.5).abs() < 1e-5);
        assert_eq!(sample.locals[1], Transform::identity(), "unkeyed bone stays at identity");
        assert!((sample.morphs.get("FACIAL_JAW_OPEN") - 0.5).abs() < 1e-5);
        assert_eq!(sample.morphs.get("FACIAL_UNKNOWN"), 0.0);
    }

    #[test]
    fn morph_channel_extends_clip_duration() {
        let mut clip = AnimationClip::new("morph_only");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 1.0));
        clip.add_morph_channel(MorphTrack::new("FACIAL_BROW", Interpolation::Step).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(3.0, 1.0),
        ]));
        assert_eq!(clip.duration, 3.0);

        // A morph-only clip still samples without any bones.
        let morph_only = {
            let mut c = AnimationClip::new("morph_only");
            c.add_morph_channel(MorphTrack::constant("FACIAL_SMILE", 0.25));
            c
        };
        let sample = morph_only.sample(0.0, 0);
        assert!(sample.locals.is_empty());
        assert_eq!(sample.morphs.get("FACIAL_SMILE"), 0.25);
    }

    #[test]
    fn clip_wrap_applies_to_morph_sampling() {
        let mut clip = AnimationClip::new("loop_morph");
        clip.add_morph_channel(MorphTrack::new("FACIAL_JAW", Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(2.0, 1.0),
        ]));

        // Loop: t = 3 wraps to 1, the midpoint of the track.
        assert!((clip.sample(3.0, 0).morphs.get("FACIAL_JAW") - 0.5).abs() < 1e-5);

        clip.wrap_mode = WrapMode::Once;
        assert_eq!(clip.sample(3.0, 0).morphs.get("FACIAL_JAW"), 1.0);
    }

    #[test]
    fn later_morph_channel_for_the_same_target_wins() {
        let mut clip = AnimationClip::new("duplicate");
        clip.add_morph_channel(MorphTrack::constant("FACIAL_JAW", 0.25));
        clip.add_morph_channel(MorphTrack::constant("FACIAL_JAW", 0.75));
        assert_eq!(clip.sample(0.0, 0).morphs.get("FACIAL_JAW"), 0.75);
    }

    #[test]
    fn sample_into_matches_sample_exactly() {
        let mut clip = AnimationClip::new("compare");
        clip.add_channel(0, bone_track(Vec3::new(4.0, 0.0, 0.0), 1.0));
        clip.add_channel(2, bone_track(Vec3::new(0.0, -2.0, 0.0), 2.0));
        clip.add_morph_channel(MorphTrack::new("FACIAL_JAW", Interpolation::Linear).with_keys(vec![
            Keyframe::new(0.0, 0.0),
            Keyframe::new(1.0, 0.8),
        ]));

        for time in [-0.5, 0.0, 0.25, 1.0, 2.75] {
            let expected = clip.sample(time, 3);
            let mut buffer = vec![Transform::identity(); 3];
            let morphs = clip.sample_into(time, 3, &mut buffer);

            assert_eq!(buffer, expected.locals, "locals differ at {time}");
            assert_eq!(morphs, expected.morphs, "morphs differ at {time}");
        }
    }

    #[test]
    fn sample_into_respects_short_buffers_and_leaves_extra_entries() {
        let mut clip = AnimationClip::new("short").with_wrap_mode(WrapMode::Once);
        clip.add_channel(0, bone_track(Vec3::new(2.0, 0.0, 0.0), 1.0));
        clip.add_channel(2, bone_track(Vec3::new(3.0, 0.0, 0.0), 1.0));

        // Short buffer: only the first two bones fit; bone 2 is skipped.
        let mut short = vec![Transform::identity(); 2];
        clip.sample_into(1.0, 3, &mut short);
        assert_eq!(short[0].position, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(short[1], Transform::identity());

        // Long buffer: entries past bone_count are untouched.
        let sentinel = Transform::new(Vec3::new(9.0, 9.0, 9.0), ow_math::Quat::IDENTITY, Vec3::ONE);
        let mut long = vec![sentinel; 4];
        clip.sample_into(1.0, 2, &mut long);
        assert_eq!(long[0].position, Vec3::new(2.0, 0.0, 0.0));
        assert_eq!(long[2], sentinel);
        assert_eq!(long[3], sentinel);
    }

    #[test]
    fn ping_pong_bounces_negative_times() {
        let mut clip = AnimationClip::new("pp");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 2.0));
        clip.wrap_mode = WrapMode::PingPong;

        // Duration 2 -> 4-second cycle, mirrored on the way back.
        for (time, expected) in [(-0.5, 0.5), (-1.0, 1.0), (-2.0, 2.0), (-3.0, 1.0), (-5.0, 1.0)] {
            assert!(
                (clip.map_time(time) - expected).abs() < 1e-5,
                "t={time}: got {}, want {expected}",
                clip.map_time(time)
            );
        }
        assert!((clip.map_time(5.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn map_time_sanitizes_non_finite_inputs() {
        let mut clip = AnimationClip::new("sanitize");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 2.0));

        for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
            clip.wrap_mode = mode;
            for time in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mapped = clip.map_time(time);
                assert!(mapped.is_finite(), "{mode:?} at {time} mapped to {mapped}");
                assert!((0.0..=clip.duration).contains(&mapped), "{mode:?} at {time}");
            }
            for speed in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                clip.speed = speed;
                assert!(clip.map_time(1.0).is_finite(), "{mode:?} speed {speed}");
            }
            clip.speed = 1.0;
        }

        // A non-finite duration has no time domain: always the first frame.
        for duration in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            clip.duration = duration;
            for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
                clip.wrap_mode = mode;
                assert_eq!(clip.map_time(1.0), 0.0, "{mode:?} duration {duration}");
            }
        }
    }

    #[test]
    fn map_time_handles_negative_times_in_every_wrap_mode() {
        let mut clip = AnimationClip::new("negative");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 2.0));

        // Loop wraps negatives into the same domain as their positive phase.
        clip.wrap_mode = WrapMode::Loop;
        for (time, expected) in [(-0.5, 1.5), (-2.0, 0.0), (-3.0, 1.0), (-5.0, 1.0)] {
            let mapped = clip.map_time(time);
            assert!(
                (mapped - expected).abs() < 1e-5,
                "Loop t={time}: got {mapped}, want {expected}"
            );
        }

        // Reversed playback is the same path with a negative speed.
        clip.speed = -1.0;
        assert!((clip.map_time(1.0) - 1.0).abs() < 1e-5);
        clip.speed = 1.0;

        // Once clamps anything before the start to the first frame.
        clip.wrap_mode = WrapMode::Once;
        assert_eq!(clip.map_time(-0.5), 0.0);
        assert_eq!(clip.map_time(-100.0), 0.0);
    }

    #[test]
    fn ping_pong_hits_turnaround_boundaries_exactly() {
        let mut clip = AnimationClip::new("pp-boundary");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 1.0));
        clip.wrap_mode = WrapMode::PingPong;

        for (time, expected) in [
            (0.0, 0.0),
            (0.5, 0.5),
            (1.0, 1.0),
            (1.5, 0.5),
            (2.0, 0.0),
            (3.0, 1.0),
            (-1.0, 1.0),
            (-2.0, 0.0),
        ] {
            let mapped = clip.map_time(time);
            assert!(
                (mapped - expected).abs() < 1e-5,
                "t={time}: got {mapped}, want {expected}"
            );
        }
    }

    #[test]
    fn map_time_with_zero_duration_is_always_the_first_frame() {
        let clip = AnimationClip::new("empty");
        assert_eq!(clip.duration, 0.0);
        for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
            for time in [-1.0, -0.0, 0.0, 1.0, f32::MAX, -f32::MAX] {
                assert_eq!(clip.map_time(time), 0.0, "{mode:?} at {time}");
            }
        }
    }

    #[test]
    fn map_time_stays_finite_for_huge_durations_in_every_wrap_mode() {
        let mut clip = AnimationClip::new("huge");
        clip.duration = f32::MAX;

        for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
            clip.wrap_mode = mode;
            for time in [0.0, 0.5, f32::MAX, f32::MAX / 2.0, -f32::MAX, -0.5] {
                let mapped = clip.map_time(time);
                assert!(mapped.is_finite(), "{mode:?} at {time} mapped to {mapped}");
                assert!(
                    (0.0..=clip.duration).contains(&mapped),
                    "{mode:?} at {time} mapped to {mapped}"
                );
            }
        }
    }

    #[test]
    fn nan_key_times_do_not_poison_clip_duration() {
        // The track insert paths now drop non-finite key times (see the
        // `track` module key policy), so a NaN can only reach a clip through
        // the documented bypass: pushing into a track's public `keys` field.
        // Keep this pin on that route rather than retiring it: it is the last
        // way hostile times can enter, and the clip must still stay finite.
        let mut clip = AnimationClip::new("nan-keys");
        let mut track = TransformTrack::new(Interpolation::Linear);
        track.translation.keys.push(Keyframe::new(0.0, Vec3::ZERO));
        track
            .translation
            .keys
            .push(Keyframe::new(1.0, Vec3::new(1.0, 0.0, 0.0)));
        // NaN goes last so the sorted order the sampler debug-asserts still
        // holds: `total_cmp` orders every finite time before NaN.
        track
            .translation
            .keys
            .push(Keyframe::new(f32::NAN, Vec3::new(2.0, 0.0, 0.0)));
        assert!(
            track.translation.keys[2].time.is_nan(),
            "the bypass must actually place a NaN key"
        );
        clip.add_channel(0, track);

        // The duration ignores the unaccepted time: the clip keeps its
        // usable domain instead of being poisoned to NaN.
        assert_eq!(clip.duration, 1.0, "duration {}", clip.duration);
        assert!(clip.duration.is_finite(), "duration {}", clip.duration);
        clip.refresh_duration();
        assert_eq!(clip.duration, 1.0, "duration {}", clip.duration);
        for time in [f32::NAN, -f32::NAN, 0.0, 0.5, 1.0, f32::INFINITY] {
            let sample = clip.sample(time, 1);
            let position = sample.locals[0].position;
            assert!(
                position.x.is_finite() && position.y.is_finite() && position.z.is_finite(),
                "at {time}: {position:?}"
            );
            assert!(sample.normalized_time.is_finite(), "at {time}");
        }
    }

    #[test]
    fn map_time_loop_stays_finite_for_huge_durations() {
        let mut clip = AnimationClip::new("huge");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 1.0));
        clip.duration = f32::MAX;
        clip.wrap_mode = WrapMode::Loop;

        for time in [0.0, 0.5, f32::MAX, f32::MAX / 2.0, -f32::MAX] {
            let mapped = clip.map_time(time);
            assert!(mapped.is_finite(), "time {time} mapped to {mapped}");
            assert!((0.0..=clip.duration).contains(&mapped), "time {time}");
        }
    }

    #[test]
    fn clip_samples_non_finite_times_without_panicking() {
        let mut clip = AnimationClip::new("inf");
        clip.add_channel(0, bone_track(Vec3::new(1.0, 0.0, 0.0), 1.0));
        clip.add_morph_channel(
            MorphTrack::new("FACIAL_X", Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, 0.0),
                Keyframe::new(1.0, 0.5),
            ]),
        );

        for mode in [WrapMode::Once, WrapMode::Loop, WrapMode::PingPong] {
            clip.wrap_mode = mode;
            for time in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -f32::NAN] {
                let sample = clip.sample(time, 1);
                assert!(sample.normalized_time.is_finite(), "{mode:?} at {time}");
                assert!((0.0..=1.0).contains(&sample.normalized_time));
                assert!(sample.morphs.get("FACIAL_X").is_finite());
            }
        }
    }

    #[test]
    fn refresh_duration_recovers_clips_built_by_pushing_channels() {
        let mut clip = AnimationClip::new("pushed");
        clip.channels.push(ClipChannel {
            bone: 0,
            track: bone_track(Vec3::new(4.0, 0.0, 0.0), 2.0),
        });
        assert_eq!(clip.duration, 0.0, "direct pushes do not update duration");

        // A zero duration has no time domain: sampling is frozen at t=0.
        assert_eq!(clip.sample(1.0, 1).locals[0].position, Vec3::ZERO);

        clip.refresh_duration();
        assert_eq!(clip.duration, 2.0);
        assert!((clip.sample(1.0, 1).locals[0].position.x - 2.0).abs() < 1e-5);

        // Morph channels participate in the recomputed duration too.
        clip.morph_channels
            .push(MorphTrack::new("FACIAL_X", Interpolation::Linear).with_keys(vec![
                Keyframe::new(0.0, 0.0),
                Keyframe::new(3.0, 1.0),
            ]));
        clip.refresh_duration();
        assert_eq!(clip.duration, 3.0);
    }
}
