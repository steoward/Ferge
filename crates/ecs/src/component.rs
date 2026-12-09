use ow_math::{Vec3, Quat, Transform};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position(pub Vec3);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rotation(pub Quat);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale(pub Vec3);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Velocity(pub Vec3);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformComponent(pub Transform);

#[derive(Debug, Clone, PartialEq)]
pub struct Name(pub String);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Health {
    pub current: f32,
    pub max: f32,
}

impl Health {
    /// Creates full health. Non-finite or negative maxima are coerced to 0
    /// (`current` is stored as `max`).
    pub fn new(max: f32) -> Self {
        let max = max_bound(max);
        Self { current: max, max }
    }

    pub fn is_alive(&self) -> bool {
        self.current > 0.0
    }

    /// Applies damage, clamping the result into `[0, max]`. Non-finite
    /// amounts are ignored; a NaN `current` (possible because the fields are
    /// public) is treated as 0 and recovers through healing.
    pub fn take_damage(&mut self, damage: f32) {
        if !damage.is_finite() {
            return;
        }
        let current = sanitize_current(self.current, self.max);
        self.current = (current - damage).clamp(0.0, max_bound(self.max));
    }

    /// Applies healing, clamping the result into `[0, max]`. Non-finite
    /// amounts are ignored; a NaN `current` is treated as 0.
    pub fn heal(&mut self, amount: f32) {
        if !amount.is_finite() {
            return;
        }
        let current = sanitize_current(self.current, self.max);
        self.current = (current + amount).clamp(0.0, max_bound(self.max));
    }

    /// `current / max` in `[0, 1]`, or 0 for a non-positive/non-finite max or
    /// a NaN current.
    pub fn ratio(&self) -> f32 {
        if !self.max.is_finite() || self.max <= 0.0 {
            return 0.0;
        }
        if self.current.is_nan() {
            return 0.0;
        }
        (self.current / self.max).clamp(0.0, 1.0)
    }
}

fn max_bound(max: f32) -> f32 {
    if max.is_finite() && max > 0.0 {
        max
    } else {
        0.0
    }
}

fn sanitize_current(current: f32, max: f32) -> f32 {
    if current.is_nan() {
        0.0
    } else {
        current.clamp(0.0, max_bound(max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_and_heal_clamp_to_bounds() {
        let mut health = Health::new(100.0);
        health.take_damage(30.0);
        assert_eq!(health.current, 70.0);
        assert_eq!(health.ratio(), 0.7);

        health.take_damage(999.0);
        assert_eq!(health.current, 0.0);
        assert!(!health.is_alive());

        health.heal(10.0);
        assert!(health.is_alive());
        assert_eq!(health.current, 10.0);

        health.heal(999.0);
        assert_eq!(health.current, health.max);
    }

    #[test]
    fn negative_damage_cannot_exceed_max() {
        let mut health = Health::new(100.0);
        health.take_damage(-50.0);
        assert_eq!(health.current, 100.0);
    }

    #[test]
    fn negative_heal_cannot_drop_below_zero() {
        let mut health = Health::new(100.0);
        health.take_damage(60.0);
        health.heal(-100.0);
        assert_eq!(health.current, 0.0);
    }

    #[test]
    fn zero_or_negative_max_is_handled() {
        for max in [0.0, -10.0] {
            let mut health = Health::new(max);
            assert_eq!(health.ratio(), 0.0);
            health.heal(10.0);
            assert_eq!(health.current, 0.0);
            health.take_damage(10.0);
            assert_eq!(health.current, 0.0);
            assert!(!health.is_alive());
        }
    }

    #[test]
    fn non_finite_inputs_do_not_poison_state() {
        let mut health = Health::new(100.0);
        for amount in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            health.take_damage(amount);
            health.heal(amount);
        }
        assert_eq!(health.current, 100.0);

        // Direct field poisoning (fields are public) is recoverable.
        health.current = f32::NAN;
        assert_eq!(health.ratio(), 0.0);
        health.heal(10.0);
        assert_eq!(health.current, 10.0);

        health.current = f32::INFINITY;
        assert_eq!(health.ratio(), 1.0);
        health.take_damage(0.0);
        assert_eq!(health.current, 100.0);
    }

    #[test]
    fn non_finite_or_negative_max_is_coerced() {
        for max in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -5.0] {
            let health = Health::new(max);
            assert_eq!(health.max, 0.0);
            assert_eq!(health.current, 0.0);
            assert_eq!(health.ratio(), 0.0);
            assert!(!health.is_alive());
        }
    }

    #[test]
    fn ratio_never_leaves_unit_range() {
        let mut health = Health::new(10.0);
        health.current = 100.0;
        assert_eq!(health.ratio(), 1.0);
        health.current = -5.0;
        assert_eq!(health.ratio(), 0.0);
    }
}
