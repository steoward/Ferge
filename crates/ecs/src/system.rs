
/// A pipeline stage. The variants are declared in execution order, which is
/// also the derived `Ord` order (`PreUpdate` first, `PostRender` last).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SystemStage {
    PreUpdate,
    Update,
    PostUpdate,
    PreRender,
    Render,
    PostRender,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SystemPriority(pub i32);

impl SystemPriority {
    pub const HIGHEST: Self = Self(i32::MIN);
    pub const HIGH: Self = Self(-1000);
    pub const NORMAL: Self = Self(0);
    pub const LOW: Self = Self(1000);
    pub const LOWEST: Self = Self(i32::MAX);
}

pub trait System: Send + Sync {
    fn stage(&self) -> SystemStage {
        SystemStage::Update
    }

    fn priority(&self) -> SystemPriority {
        SystemPriority::NORMAL
    }

    fn run(&self, world: &mut crate::World, dt: f32);
}

pub trait SystemGroup: Send + Sync {
    fn add_system<S: System + 'static>(&mut self, system: S);
    fn run_systems(&self, stage: SystemStage, world: &mut crate::World, dt: f32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_constants_are_ordered() {
        assert!(SystemPriority::HIGHEST < SystemPriority::HIGH);
        assert!(SystemPriority::HIGH < SystemPriority::NORMAL);
        assert!(SystemPriority::NORMAL < SystemPriority::LOW);
        assert!(SystemPriority::LOW < SystemPriority::LOWEST);
        assert_eq!(SystemPriority(-5), SystemPriority(-5));
    }

    #[test]
    fn stages_compare_by_value() {
        let stages = [
            SystemStage::PreUpdate,
            SystemStage::Update,
            SystemStage::PostUpdate,
            SystemStage::PreRender,
            SystemStage::Render,
            SystemStage::PostRender,
        ];
        for (index, stage) in stages.iter().enumerate() {
            assert_eq!(stages.iter().position(|s| s == stage), Some(index));
        }
    }

    #[test]
    fn stages_have_a_canonical_pipeline_order() {
        let expected = [
            SystemStage::PreUpdate,
            SystemStage::Update,
            SystemStage::PostUpdate,
            SystemStage::PreRender,
            SystemStage::Render,
            SystemStage::PostRender,
        ];
        for pair in expected.windows(2) {
            assert!(pair[0] < pair[1], "{:?} must sort before {:?}", pair[0], pair[1]);
        }

        // Ordering is total and independent of insertion: a shuffled list sorts
        // back into the canonical pipeline order.
        let mut shuffled = [
            SystemStage::Render,
            SystemStage::PreUpdate,
            SystemStage::PostRender,
            SystemStage::Update,
            SystemStage::PreRender,
            SystemStage::PostUpdate,
        ];
        shuffled.sort();
        assert_eq!(shuffled, expected);
    }

    #[test]
    fn system_trait_defaults_are_update_and_normal() {
        struct Defaults;
        impl System for Defaults {
            fn run(&self, _world: &mut crate::World, _dt: f32) {}
        }
        let system = Defaults;
        assert_eq!(system.stage(), SystemStage::Update);
        assert_eq!(system.priority(), SystemPriority::NORMAL);
    }

    #[test]
    fn priorities_sort_from_highest_to_lowest() {
        let mut priorities = [
            SystemPriority::LOW,
            SystemPriority::LOWEST,
            SystemPriority::NORMAL,
            SystemPriority::HIGHEST,
            SystemPriority::HIGH,
            SystemPriority(-7),
        ];
        priorities.sort();
        assert_eq!(
            priorities,
            [
                SystemPriority::HIGHEST,
                SystemPriority::HIGH,
                SystemPriority(-7),
                SystemPriority::NORMAL,
                SystemPriority::LOW,
                SystemPriority::LOWEST,
            ]
        );
        assert_eq!(SystemPriority::HIGHEST.0, i32::MIN);
        assert_eq!(SystemPriority::LOWEST.0, i32::MAX);
    }

    /// A recorder that logs its name when its stage runs.
    struct StageRecorder {
        name: &'static str,
        stage: SystemStage,
        priority: SystemPriority,
        log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
    }

    impl System for StageRecorder {
        fn stage(&self) -> SystemStage {
            self.stage
        }

        fn priority(&self) -> SystemPriority {
            self.priority
        }

        fn run(&self, _world: &mut crate::World, _dt: f32) {
            self.log.lock().unwrap().push(self.name);
        }
    }

    #[test]
    fn running_stages_in_ord_order_beats_cross_stage_priority() {
        use std::sync::{Arc, Mutex};

        let mut world = crate::world::World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        // Priorities deliberately disagree with stage order: the render system
        // is the highest priority, the update system the lowest.
        for (name, stage, priority) in [
            ("render-high", SystemStage::Render, SystemPriority::HIGH),
            ("update-low", SystemStage::Update, SystemPriority::LOW),
            (
                "preupdate-normal",
                SystemStage::PreUpdate,
                SystemPriority::NORMAL,
            ),
        ] {
            world.add_system(StageRecorder {
                name,
                stage,
                priority,
                log: Arc::clone(&log),
            });
        }

        let mut stages = [
            SystemStage::PostRender,
            SystemStage::Update,
            SystemStage::Render,
            SystemStage::PreUpdate,
            SystemStage::PostUpdate,
            SystemStage::PreRender,
        ];
        stages.sort();
        for stage in stages {
            world.run_systems(stage, 0.016);
        }

        assert_eq!(
            *log.lock().unwrap(),
            vec!["preupdate-normal", "update-low", "render-high"]
        );
    }
}
