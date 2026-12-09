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
    pub fn new(max: f32) -> Self {
        Self { current: max, max }
    }

    pub fn is_alive(&self) -> bool {
        self.current > 0.0
    }

    /// Applies damage, clamping the result into `[0, max]`. Negative damage
    /// (a misuse) can never push health above its maximum.
    pub fn take_damage(&mut self, damage: f32) {
        let upper = self.max.max(0.0);
        self.current = (self.current - damage).clamp(0.0, upper);
    }

    /// Applies healing, clamping the result into `[0, max]`. Negative healing
    /// (a misuse) can never push health below zero.
    pub fn heal(&mut self, amount: f32) {
        let upper = self.max.max(0.0);
        self.current = (self.current + amount).clamp(0.0, upper);
    }

    pub fn ratio(&self) -> f32 {
        if self.max > 0.0 {
            (self.current / self.max).clamp(0.0, 1.0)
        } else {
            0.0
        }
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
    fn ratio_never_leaves_unit_range() {
        let mut health = Health::new(10.0);
        health.current = 100.0;
        assert_eq!(health.ratio(), 1.0);
        health.current = -5.0;
        assert_eq!(health.ratio(), 0.0);
    }
}
