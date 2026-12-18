use ow_math::Vec3;

use crate::mixer::{sanitize_direction, sanitize_vec3};

#[derive(Debug, Clone)]
pub struct AudioListener {
    pub position: Vec3,
    pub forward: Vec3,
    pub up: Vec3,
    pub velocity: Vec3,
    pub volume: f32,
}

impl AudioListener {
    pub fn new() -> Self {
        Self {
            position: Vec3::ZERO,
            forward: Vec3::FORWARD,
            up: Vec3::UP,
            velocity: Vec3::ZERO,
            volume: 1.0,
        }
    }

    /// Non-finite positions keep the previous value.
    pub fn with_position(mut self, position: Vec3) -> Self {
        self.position = sanitize_vec3(position, self.position);
        self
    }

    /// Non-finite (or degenerate) directions keep the previous orientation.
    pub fn with_orientation(mut self, forward: Vec3, up: Vec3) -> Self {
        self.forward = sanitize_direction(forward, self.forward);
        self.up = sanitize_direction(up, self.up);
        self
    }

    /// Non-finite velocities become zero.
    pub fn with_velocity(mut self, velocity: Vec3) -> Self {
        self.velocity = sanitize_vec3(velocity, Vec3::ZERO);
        self
    }

    /// Clamps to `0..=1`; non-finite values silence the listener.
    pub fn with_volume(mut self, volume: f32) -> Self {
        self.volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    pub fn get_right(&self) -> Vec3 {
        // Normalise each axis first: the raw cross product of two huge finite
        // vectors overflows to infinity and would collapse to the fallback.
        let forward = sanitize_direction(self.forward, Vec3::ZERO);
        let up = sanitize_direction(self.up, Vec3::ZERO);
        // Degenerate orientations fall back to zero (centre pan) instead of an
        // arbitrary world axis, which would pan hard right regardless of the
        // listener's actual facing.
        sanitize_direction(forward.cross(up), Vec3::ZERO)
    }
}

impl Default for AudioListener {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_right_is_unit_for_a_huge_forward() {
        // AV2-13: a huge finite direction must not collapse to zero.
        let listener = AudioListener::new().with_orientation(Vec3::new(1.0e30, 0.0, 0.0), Vec3::UP);
        let right = listener.get_right();
        assert!(
            (right.length() - 1.0).abs() < 1.0e-5,
            "not unit length: {right:?}"
        );
    }

    #[test]
    fn get_right_is_unit_for_two_huge_axes() {
        // The cross product of two huge finite axes overflows to infinity
        // before normalisation, so both axes must be normalised first.
        let listener = AudioListener::new()
            .with_orientation(Vec3::new(1.0e30, 0.0, 0.0), Vec3::new(0.0, 1.0e30, 0.0));
        let right = listener.get_right();
        assert!(
            (right.length() - 1.0).abs() < 1.0e-5,
            "not unit length: {right:?}"
        );
        assert!(
            (right.dot(&listener.forward)).abs() < 1.0e-5
                && (right.dot(&listener.up)).abs() < 1.0e-5,
            "right is not perpendicular to the axes: {right:?}"
        );
    }

    #[test]
    fn degenerate_orientation_pans_to_the_centre() {
        // AV2-13: a parallel forward/up pair used to fall back to world +X,
        // which panned every source hard right regardless of facing.
        let listener = AudioListener::new().with_orientation(Vec3::UP, Vec3::UP);
        assert_eq!(listener.get_right(), Vec3::ZERO);
        assert_eq!(
            crate::mixer::spatial_pan(Vec3::new(5.0, 0.0, 0.0), listener.get_right()),
            0.0
        );
    }

    // -- Hostile-input sweep ------------------------------------------------

    /// xorshift32: deterministic, dependency-free, identical on every run.
    struct Rng(u32);

    impl Rng {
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

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next_u32() as usize) % values.len()]
        }
    }

    /// The numeric worst cases a caller can write into the public surface.
    const HOSTILE: [f32; 16] = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.0e30,
        -1.0e30,
        1.0e-30,
        0.5,
    ];

    fn hostile_vec3(rng: &mut Rng) -> Vec3 {
        Vec3::new(
            rng.pick(&HOSTILE),
            rng.pick(&HOSTILE),
            rng.pick(&HOSTILE),
        )
    }

    fn is_finite(v: Vec3) -> bool {
        v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
    }

    #[test]
    fn listener_sweep_keeps_state_finite_and_orientation_usable() {
        let mut rng = Rng::new(0x0115_70E9);
        for _ in 0..20_000 {
            let listener = AudioListener::new()
                .with_position(hostile_vec3(&mut rng))
                .with_orientation(hostile_vec3(&mut rng), hostile_vec3(&mut rng))
                .with_velocity(hostile_vec3(&mut rng))
                .with_volume(rng.pick(&HOSTILE));
            assert!(
                is_finite(listener.position)
                    && is_finite(listener.forward)
                    && is_finite(listener.up)
                    && is_finite(listener.velocity),
                "non-finite listener state: {listener:?}"
            );
            assert!(
                listener.volume.is_finite() && (0.0..=1.0).contains(&listener.volume),
                "volume {}",
                listener.volume
            );

            let right = listener.get_right();
            assert!(is_finite(right), "non-finite right vector: {right:?}");
            let length = right.length();
            assert!(
                length == 0.0 || (length - 1.0).abs() < 1.0e-4,
                "right vector is neither zero nor unit: {right:?} (length {length})"
            );
            if length > 0.0 {
                assert!(
                    right.dot(&listener.forward).abs() < 1.0e-4
                        && right.dot(&listener.up).abs() < 1.0e-4,
                    "right is not perpendicular to the axes: {right:?}"
                );
                let pan = crate::mixer::spatial_pan(Vec3::new(5.0, 0.0, 0.0), right);
                assert!(pan.is_finite() && (-1.0..=1.0).contains(&pan), "pan {pan}");
            }
        }
    }

    #[test]
    fn degenerate_and_garbage_inputs_are_neutral() {
        // Parallel axes: no meaningful right vector, so centre pan.
        let parallel = AudioListener::new().with_orientation(Vec3::UP, Vec3::UP);
        assert_eq!(parallel.get_right(), Vec3::ZERO);
        // Zero axes are degenerate too: the previous orientation is kept.
        let zero = AudioListener::new().with_orientation(Vec3::ZERO, Vec3::ZERO);
        assert_eq!(zero.forward, Vec3::FORWARD);
        assert_eq!(zero.up, Vec3::UP);
        assert!((zero.get_right().length() - 1.0).abs() < 1.0e-5);
        // Garbage keeps the previous orientation instead of poisoning it.
        let garbage = AudioListener::new()
            .with_orientation(Vec3::splat(f32::NAN), Vec3::splat(f32::INFINITY));
        assert_eq!(garbage.forward, Vec3::FORWARD);
        assert_eq!(garbage.up, Vec3::UP);
        assert!((garbage.get_right().length() - 1.0).abs() < 1.0e-5);
        // Absurd positions/velocities/volumes are sanitised.
        let absurd = AudioListener::new()
            .with_position(Vec3::splat(f32::NAN))
            .with_velocity(Vec3::splat(f32::INFINITY))
            .with_volume(f32::NAN);
        assert_eq!(absurd.position, Vec3::ZERO);
        assert_eq!(absurd.velocity, Vec3::ZERO);
        assert_eq!(absurd.volume, 0.0);
        // A huge finite axis still yields a unit right vector.
        let huge = AudioListener::new()
            .with_orientation(Vec3::new(1.0e30, 0.0, 0.0), Vec3::new(0.0, 1.0e30, 0.0));
        assert!((huge.get_right().length() - 1.0).abs() < 1.0e-5);
    }

    #[test]
    fn the_listener_sweep_replays_deterministically() {
        fn run(seed: u32) -> Vec<u32> {
            let mut rng = Rng::new(seed);
            let mut bits = Vec::with_capacity(6_000);
            for _ in 0..2_000 {
                let listener = AudioListener::new()
                    .with_position(hostile_vec3(&mut rng))
                    .with_orientation(hostile_vec3(&mut rng), hostile_vec3(&mut rng))
                    .with_velocity(hostile_vec3(&mut rng))
                    .with_volume(rng.pick(&HOSTILE));
                let right = listener.get_right();
                bits.extend([right.x.to_bits(), right.y.to_bits(), right.z.to_bits()]);
            }
            bits
        }
        assert_eq!(run(0x1157_1234), run(0x1157_1234), "same seed, same output");
        assert_ne!(run(0x1157_1234), run(0x4321_7511), "the seed must matter");
    }
}
