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

/// Current and maximum health.
///
/// There is no engine-side upper bound on `max`: the maximum is a game-design
/// value owned by the caller, not an engine invariant. Only finiteness is
/// guaranteed here — `Health::new` coerces a non-finite or negative maximum to
/// `0`, and `sanitize_current` keeps `current` finite and within `0..=max`.
///
/// Liveness is defined on the normalized value: [`Health::is_alive`] is
/// exactly `ratio() > 0.0`, and [`Health::ratio`] is the single source of
/// truth for both.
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

    /// Whether the entity is alive: exactly `ratio() > 0.0`.
    ///
    /// [`Health::ratio`] is the single source of truth, so liveness and the
    /// normalized value can never disagree, even for poisoned `current`/`max`
    /// (they are public fields). The quotient is computed in `f32`: a positive
    /// `current` that is vanishingly small relative to `max` (for example
    /// `f32::from_bits(1)` against `f32::MAX`) underflows to zero and is
    /// reported as not alive.
    pub fn is_alive(&self) -> bool {
        self.ratio() > 0.0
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
    ///
    /// This is the single source of truth for liveness
    /// ([`Health::is_alive`] is exactly `ratio() > 0.0`). The quotient is
    /// computed in `f32`, so a positive result smaller than half the smallest
    /// positive subnormal rounds to zero; such health counts as dead.
    pub fn ratio(&self) -> f32 {
        let max = max_bound(self.max);
        if max == 0.0 {
            return 0.0;
        }
        (sanitize_current(self.current, self.max) / max).clamp(0.0, 1.0)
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

    #[test]
    fn is_alive_agrees_with_ratio_for_poisoned_state() {
        let cases = [
            (f32::NAN, 100.0),
            (f32::INFINITY, 100.0),
            (f32::NEG_INFINITY, 100.0),
            (-1.0, 100.0),
            (0.0, 100.0),
            (1.0, 100.0),
            (200.0, 100.0),
            (f32::INFINITY, 0.0),
            (1.0, 0.0),
            (f32::NAN, f32::NAN),
            (1.0, f32::INFINITY),
            (1.0, -10.0),
            // Subnormal extremes: the smallest positive value against the
            // largest finite max underflows to a zero quotient.
            (f32::from_bits(1), f32::MAX),
            (f32::from_bits(1), 2.0),
            (f32::from_bits(1), f32::from_bits(1)),
            (f32::from_bits(1), 1.0),
            (f32::MAX, f32::MAX),
            (f32::MAX, f32::from_bits(1)),
        ];
        for (current, max) in cases {
            let health = Health { current, max };
            assert_eq!(
                health.is_alive(),
                health.ratio() > 0.0,
                "current={current} max={max} ratio={}",
                health.ratio()
            );
        }
    }

    /// Pins the documented contract at the `f32` extremes: liveness is
    /// exactly `ratio() > 0`, so a positive `current` whose quotient
    /// underflows to zero is dead, while every representable positive ratio is
    /// alive. This is the table `is_alive_agrees_with_ratio_for_poisoned_state`
    /// cannot pin on its own (it only checks agreement, not direction).
    #[test]
    fn liveness_is_pinned_at_the_f32_extremes() {
        let cases = [
            // current, max, expected ratio, expected alive
            // Smallest subnormal against the largest max: underflows to 0.
            (f32::from_bits(1), f32::MAX, 0.0, false),
            // The same current is representable against smaller maxima.
            (f32::from_bits(1), 1.0, f32::from_bits(1), true),
            (f32::from_bits(1), f32::from_bits(1), 1.0, true),
            // Positive max against max, and clamping against a subnormal max.
            (f32::MAX, f32::MAX, 1.0, true),
            (f32::MAX, f32::from_bits(1), 1.0, true),
            // Zero, negative, NaN and infinity on both sides.
            (0.0, f32::MAX, 0.0, false),
            (-f32::from_bits(1), f32::MAX, 0.0, false),
            (f32::NAN, f32::MAX, 0.0, false),
            (f32::INFINITY, f32::MAX, 1.0, true),
            (f32::MAX, f32::INFINITY, 0.0, false),
            (f32::MAX, f32::NAN, 0.0, false),
            (f32::MAX, 0.0, 0.0, false),
            (f32::MAX, -f32::from_bits(1), 0.0, false),
        ];
        for (current, max, expected_ratio, expected_alive) in cases {
            let health = Health { current, max };
            assert_eq!(
                health.ratio().to_bits(),
                expected_ratio.to_bits(),
                "ratio(current={current}, max={max})"
            );
            assert_eq!(
                health.is_alive(),
                expected_alive,
                "is_alive(current={current}, max={max})"
            );
            // The one rule, checked independently of the pinned values.
            assert_eq!(health.is_alive(), health.ratio() > 0.0);
        }
    }

    #[test]
    fn operations_never_produce_nan_or_escape_bounds() {
        let values = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
            f32::from_bits(1),
            -1.0,
            -0.0,
            0.0,
            0.5,
            100.0,
        ];
        for &max in &values {
            for &current in &values {
                for &amount in &values {
                    let ratio = Health { current, max }.ratio();
                    assert!(
                        ratio.is_finite() && (0.0..=1.0).contains(&ratio),
                        "ratio({current}, {max}) = {ratio}"
                    );

                    let mut damaged = Health { current, max };
                    damaged.take_damage(amount);
                    let mut healed = Health { current, max };
                    healed.heal(amount);
                    if amount.is_finite() {
                        // A finite amount always leaves a usable value.
                        assert!(
                            !damaged.current.is_nan(),
                            "take_damage({amount}) on ({current}, {max}) produced NaN"
                        );
                        assert!(
                            !healed.current.is_nan(),
                            "heal({amount}) on ({current}, {max}) produced NaN"
                        );
                    } else {
                        // Non-finite amounts are documented no-ops.
                        assert_eq!(damaged.current.to_bits(), current.to_bits());
                        assert_eq!(healed.current.to_bits(), current.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn distinct_component_types_with_identical_layout_do_not_collide() {
        use crate::entity::{Entity, EntityId};

        #[derive(Debug, Clone, PartialEq)]
        struct Meters(f32);
        #[derive(Debug, Clone, PartialEq)]
        struct Seconds(f32);

        let entity = Entity::new(EntityId::new(0));
        entity.add_component(Meters(1.5));
        entity.add_component(Seconds(2.5));

        // Same size and alignment, different `TypeId`: both are retained.
        assert_eq!(entity.component_count(), 2);
        assert_eq!(entity.get_component::<Meters>(), Some(Meters(1.5)));
        assert_eq!(entity.get_component::<Seconds>(), Some(Seconds(2.5)));

        // Registering the same type again replaces, never duplicates.
        entity.add_component(Meters(4.0));
        assert_eq!(entity.component_count(), 2);
        assert_eq!(entity.get_component::<Meters>(), Some(Meters(4.0)));
    }
}
