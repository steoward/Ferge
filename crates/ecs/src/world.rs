use std::collections::HashMap;
use parking_lot::RwLock;
use crate::entity::{Entity, EntityId};
use crate::system::{System, SystemStage, SystemPriority};

pub type SystemEntry = (SystemStage, SystemPriority, Box<dyn System>);

pub struct World {
    entities: RwLock<HashMap<EntityId, Entity>>,
    systems: RwLock<Vec<SystemEntry>>,
    next_entity_id: RwLock<u64>,
    /// Slots freed by `destroy_entity`, with the generation the next entity in
    /// that slot must use. Kept separate from `entities` so a stale handle can
    /// never destroy (or read) a newer entity that reused its slot.
    free_entity_slots: RwLock<Vec<(u64, u32)>>,
    /// Systems temporarily removed from `systems` while `run_systems` runs
    /// them; lets `system_count` stay accurate during a run.
    in_flight_systems: RwLock<usize>,
}

impl World {
    pub fn new() -> Self {
        Self {
            entities: RwLock::new(HashMap::new()),
            systems: RwLock::new(Vec::new()),
            next_entity_id: RwLock::new(0),
            free_entity_slots: RwLock::new(Vec::new()),
            in_flight_systems: RwLock::new(0),
        }
    }

    /// Creates an entity, reusing a destroyed slot (with a new generation)
    /// when one is free.
    ///
    /// # Panics
    ///
    /// Panics when the `u64` id space is exhausted and no free slot exists.
    /// Ids never wrap, so existing entities stay valid but no new ones can be
    /// created.
    pub fn create_entity(&self) -> EntityId {
        let reused = self.free_entity_slots.write().pop();
        let id = match reused {
            Some((id, generation)) => EntityId { id, generation },
            None => {
                let mut next_id = self.next_entity_id.write();
                let id = EntityId {
                    id: *next_id,
                    generation: 0,
                };
                *next_id = next_id
                    .checked_add(1)
                    .expect("World: entity id space exhausted");
                id
            }
        };

        self.entities.write().insert(id, Entity::new(id));
        id
    }

    /// Destroys an entity.
    ///
    /// A stale handle for the same slot (an older generation) is a no-op and
    /// can never remove the newer occupant. The component store is cleared so
    /// retained [`Entity`] clones become inert, and the slot is recycled with
    /// `generation + 1` (retired at `u32::MAX` instead of wrapping).
    ///
    /// Clearing waits for outstanding component borrows to end. Do not call
    /// this while holding a component guard on the same thread (that
    /// deadlocks); from another thread it simply blocks until the borrow is
    /// released.
    pub fn destroy_entity(&self, id: EntityId) {
        let removed = self.entities.write().remove(&id);
        if let Some(entity) = removed {
            // Retained `Entity` clones share this store; clearing it makes them
            // inert instead of silently usable after the entity is gone.
            entity.component_store().write().clear();
            // Retire the slot instead of wrapping the generation counter: a
            // wrapped generation would let stale handles alias new entities.
            if let Some(next_generation) = id.generation.checked_add(1) {
                self.free_entity_slots.write().push((id.id, next_generation));
            }
        }
    }

    pub fn get_entity(&self, id: EntityId) -> Option<Entity> {
        self.entities.read().get(&id).cloned()
    }

    /// Returns the entity's shared component store, or `None` when `id` is
    /// not a live entity.
    ///
    /// Do not hold a guard on the returned store while calling
    /// [`World::destroy_entity`] on the same thread: destroy needs the store's
    /// write lock and would deadlock.
    pub fn get_component_store(&self, id: EntityId) -> Option<crate::entity::ComponentStore> {
        self.entities.read().get(&id).map(|e| e.component_store())
    }

    pub fn add_system<S: System + 'static>(&self, system: S) {
        self.systems.write().push((
            system.stage(),
            system.priority(),
            Box::new(system),
        ));
    }

    /// Runs the systems registered for `stage`, in priority order (ties keep
    /// insertion order), with `dt` seconds.
    ///
    /// The system list is snapshotted for the run: systems added mid-run (even
    /// from a running system) start on the next run. A panicking system does
    /// not lose the list; the panic resumes after the systems are restored.
    pub fn run_systems(&mut self, stage: SystemStage, dt: f32) {
        let mut systems = {
            let mut guard = self.systems.write();
            let taken = std::mem::take(&mut *guard);
            *self.in_flight_systems.write() += taken.len();
            taken
        };
        systems.sort_by_key(|(_, priority, _)| *priority);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for (system_stage, _, system) in systems.iter_mut() {
                if *system_stage == stage {
                    system.run(self, dt);
                }
            }
        }));

        // Restore on both the normal and the unwinding path: a panicking
        // system must not strip the world of its systems. Systems added while
        // running stay *after* the existing ones so equal-priority systems
        // keep their insertion order on later runs.
        {
            let mut current = self.systems.write();
            // Subtract exactly what this invocation added: a system may run a
            // nested `run_systems`, which must not reset the outer count.
            let in_flight = systems.len();
            *self.in_flight_systems.write() -= in_flight;
            systems.append(&mut *current);
            *current = systems;
        }

        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }

    pub fn entity_count(&self) -> usize {
        self.entities.read().len()
    }

    pub fn system_count(&self) -> usize {
        let systems = self.systems.read();
        let in_flight = self.in_flight_systems.read();
        systems.len() + *in_flight
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

pub struct WorldBuilder {
    world: World,
}

impl WorldBuilder {
    pub fn new() -> Self {
        Self {
            world: World::new(),
        }
    }

    pub fn with_system<S: System + 'static>(self, system: S) -> Self {
        self.world.add_system(system);
        self
    }

    pub fn build(self) -> World {
        self.world
    }
}

impl Default for WorldBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct RecordSystem {
        name: &'static str,
        stage: SystemStage,
        priority: SystemPriority,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl System for RecordSystem {
        fn stage(&self) -> SystemStage {
            self.stage
        }

        fn priority(&self) -> SystemPriority {
            self.priority
        }

        fn run(&self, _world: &mut World, _dt: f32) {
            self.log.lock().unwrap().push(self.name);
        }
    }

    fn recorder(
        name: &'static str,
        priority: SystemPriority,
        log: &Arc<Mutex<Vec<&'static str>>>,
    ) -> RecordSystem {
        RecordSystem {
            name,
            stage: SystemStage::Update,
            priority,
            log: Arc::clone(log),
        }
    }

    #[test]
    fn destroyed_ids_are_reused_with_a_new_generation() {
        let world = World::new();
        let first = world.create_entity();
        world.destroy_entity(first);
        let second = world.create_entity();

        assert_eq!(second.id, first.id);
        assert_eq!(second.generation, first.generation + 1);
        assert!(world.get_entity(first).is_none());
        assert!(world.get_entity(second).is_some());

        // A stale handle must not destroy the entity that reused its slot.
        world.destroy_entity(first);
        assert!(world.get_entity(second).is_some());
        assert_eq!(world.entity_count(), 1);
    }

    #[test]
    fn entity_id_exhaustion_panics_instead_of_reusing_ids() {
        let world = World::new();
        *world.next_entity_id.write() = u64::MAX;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            world.create_entity()
        }));
        assert!(result.is_err());
        assert_eq!(world.entity_count(), 0);
        assert_eq!(*world.next_entity_id.read(), u64::MAX);
    }

    #[test]
    fn generation_exhaustion_retires_the_slot_instead_of_wrapping() {
        let world = World::new();
        // Force slot 7 to its last generation and keep the "new id" space
        // ahead of it so a fresh allocation is unambiguous.
        *world.next_entity_id.write() = 8;
        world.free_entity_slots.write().push((7, u32::MAX));

        let retired = world.create_entity();
        assert_eq!(
            retired,
            EntityId {
                id: 7,
                generation: u32::MAX
            }
        );

        world.destroy_entity(retired);
        // No wrapped generation-0 handle is ever handed out for the slot.
        let fresh = world.create_entity();
        assert_eq!(
            fresh,
            EntityId {
                id: 8,
                generation: 0
            }
        );
        assert!(world.get_entity(retired).is_none());
        assert!(world.get_entity(fresh).is_some());
    }

    #[test]
    fn forged_generation_cannot_read_or_destroy_a_live_entity() {
        let world = World::new();
        let live = world.create_entity();
        let future = EntityId {
            id: live.id,
            generation: live.generation + 1,
        };

        assert!(world.get_entity(future).is_none());
        world.destroy_entity(future);
        assert!(world.get_entity(live).is_some());
        assert_eq!(world.entity_count(), 1);
    }

    #[test]
    fn destroying_twice_is_a_no_op() {
        let world = World::new();
        let id = world.create_entity();
        world.destroy_entity(id);
        world.destroy_entity(id);
        assert_eq!(world.entity_count(), 0);
        let reused = world.create_entity();
        assert_eq!(reused.id, id.id);
    }

    #[test]
    fn component_stores_are_per_entity_and_invalidated_on_destroy() {
        let world = World::new();
        let a = world.create_entity();
        let b = world.create_entity();
        let store_a = world.get_component_store(a).unwrap();
        let store_b = world.get_component_store(b).unwrap();
        assert!(!Arc::ptr_eq(&store_a, &store_b));

        world.destroy_entity(a);
        assert!(world.get_component_store(a).is_none());
        assert!(world.get_component_store(b).is_some());
    }

    #[test]
    fn destroy_waits_for_component_borrows_to_end() {
        use std::sync::mpsc;
        use std::time::Duration;

        let world = Arc::new(World::new());
        let id = world.create_entity();
        let store = world.get_component_store(id).unwrap();

        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let reader = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                let guard = store.read();
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                drop(guard);
            })
        };
        locked_rx.recv().unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let destroyer = {
            let world = Arc::clone(&world);
            std::thread::spawn(move || {
                world.destroy_entity(id);
                done_tx.send(()).unwrap();
            })
        };

        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "destroy completed while the component store was still borrowed"
        );
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("destroy did not finish after the borrow ended");
        reader.join().unwrap();
        destroyer.join().unwrap();
        assert!(world.get_entity(id).is_none());
    }

    #[test]
    fn systems_run_by_priority_then_insertion_order() {
        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(recorder("low", SystemPriority::LOW, &log));
        world.add_system(recorder("first", SystemPriority::NORMAL, &log));
        world.add_system(recorder("second", SystemPriority::NORMAL, &log));
        world.add_system(recorder("high", SystemPriority::HIGH, &log));

        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(
            *log.lock().unwrap(),
            vec!["high", "first", "second", "low"]
        );

        log.lock().unwrap().clear();
        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(
            *log.lock().unwrap(),
            vec!["high", "first", "second", "low"]
        );
    }

    #[test]
    fn systems_only_run_for_their_stage() {
        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(recorder("update", SystemPriority::NORMAL, &log));
        world.add_system(RecordSystem {
            name: "render",
            stage: SystemStage::Render,
            priority: SystemPriority::NORMAL,
            log: Arc::clone(&log),
        });

        world.run_systems(SystemStage::Render, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["render"]); // priority tie: render was added later but stage filter
        log.lock().unwrap().clear();
        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["update"]);
        log.lock().unwrap().clear();
        world.run_systems(SystemStage::PreUpdate, 0.016);
        assert!(log.lock().unwrap().is_empty());
    }

    #[derive(Clone)]
    struct SpawnSystem {
        log: Arc<Mutex<Vec<&'static str>>>,
        spawned: Arc<Mutex<bool>>,
    }

    impl System for SpawnSystem {
        fn run(&self, world: &mut World, _dt: f32) {
            self.log.lock().unwrap().push("spawner");
            let mut spawned = self.spawned.lock().unwrap();
            if !*spawned {
                *spawned = true;
                world.add_system(recorder(
                    "late",
                    SystemPriority::NORMAL,
                    &self.log,
                ));
            }
        }
    }

    #[test]
    fn systems_added_while_running_keep_insertion_order() {
        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(recorder("a", SystemPriority::NORMAL, &log));
        world.add_system(SpawnSystem {
            log: Arc::clone(&log),
            spawned: Arc::new(Mutex::new(false)),
        });

        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["a", "spawner"]);

        log.lock().unwrap().clear();
        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["a", "spawner", "late"]);
        assert_eq!(world.system_count(), 3);
    }

    struct PanicSystem;

    impl System for PanicSystem {
        fn run(&self, _world: &mut World, _dt: f32) {
            panic!("system boom");
        }
    }

    #[test]
    fn panicking_system_restores_the_system_list() {
        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(recorder("before", SystemPriority::HIGH, &log));
        world.add_system(PanicSystem);
        world.add_system(recorder("after", SystemPriority::LOW, &log));

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            world.run_systems(SystemStage::Update, 0.016);
        }));
        assert!(result.is_err());
        // The system after the panicking one did not run, but nothing was lost.
        assert_eq!(*log.lock().unwrap(), vec!["before"]);
        assert_eq!(world.system_count(), 3);
    }

    struct CountingSystem {
        observed: Arc<Mutex<Vec<usize>>>,
        added: Arc<Mutex<bool>>,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl System for CountingSystem {
        fn run(&self, world: &mut World, _dt: f32) {
            self.observed.lock().unwrap().push(world.system_count());
            let mut added = self.added.lock().unwrap();
            if !*added {
                *added = true;
                world.add_system(recorder("late", SystemPriority::NORMAL, &self.log));
            }
            drop(added);
            self.observed.lock().unwrap().push(world.system_count());
        }
    }

    #[test]
    fn system_count_is_accurate_during_a_run() {
        let mut world = World::new();
        let observed = Arc::new(Mutex::new(Vec::new()));
        let added = Arc::new(Mutex::new(false));
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(CountingSystem {
            observed: Arc::clone(&observed),
            added: Arc::clone(&added),
            log: Arc::clone(&log),
        });

        world.run_systems(SystemStage::Update, 0.016);
        // One system in flight, then one added mid-run.
        assert_eq!(*observed.lock().unwrap(), vec![1, 2]);
        assert_eq!(world.system_count(), 2);
    }

    #[test]
    fn destroying_an_entity_clears_retained_clones() {
        use crate::component::Health;

        let world = World::new();
        let id = world.create_entity();
        let entity = world.get_entity(id).unwrap();
        let clone = entity.clone();
        entity.add_component(Health::new(42.0));
        assert_eq!(clone.get_component::<Health>().unwrap().max, 42.0);

        world.destroy_entity(id);
        assert!(world.get_entity(id).is_none());
        assert_eq!(clone.component_count(), 0);
        assert!(clone.get_component::<Health>().is_none());
    }

    #[test]
    fn systems_added_before_a_panic_are_restored() {
        struct AddOnceThenPanicSystem {
            panicked: Arc<Mutex<bool>>,
            log: Arc<Mutex<Vec<&'static str>>>,
        }

        impl System for AddOnceThenPanicSystem {
            fn run(&self, world: &mut World, _dt: f32) {
                let mut panicked = self.panicked.lock().unwrap();
                if *panicked {
                    return;
                }
                *panicked = true;
                drop(panicked);
                world.add_system(recorder("late", SystemPriority::NORMAL, &self.log));
                panic!("boom after adding a system");
            }
        }

        let mut world = World::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(AddOnceThenPanicSystem {
            panicked: Arc::new(Mutex::new(false)),
            log: Arc::clone(&log),
        });

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            world.run_systems(SystemStage::Update, 0.016);
        }));
        assert!(result.is_err());
        assert_eq!(world.system_count(), 2);

        // The system added just before the panic survived and runs next time.
        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["late"]);
    }

    #[test]
    fn nested_run_systems_keeps_system_count_accurate() {
        struct NestedRunSystem {
            nested: Arc<Mutex<bool>>,
            counts: Arc<Mutex<Vec<usize>>>,
            log: Arc<Mutex<Vec<&'static str>>>,
        }

        impl System for NestedRunSystem {
            fn run(&self, world: &mut World, dt: f32) {
                self.log.lock().unwrap().push("outer");
                {
                    let mut nested = self.nested.lock().unwrap();
                    if *nested {
                        return;
                    }
                    *nested = true;
                }
                world.add_system(recorder("inner", SystemPriority::NORMAL, &self.log));
                self.counts.lock().unwrap().push(world.system_count());
                world.run_systems(SystemStage::Update, dt);
                self.counts.lock().unwrap().push(world.system_count());
            }
        }

        let mut world = World::new();
        let counts = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        world.add_system(NestedRunSystem {
            nested: Arc::new(Mutex::new(false)),
            counts: Arc::clone(&counts),
            log: Arc::clone(&log),
        });

        world.run_systems(SystemStage::Update, 0.016);
        // Both the outer and the nested frame are in flight before and after
        // the nested run, so the count must stay at 2 (it used to drop to 1).
        assert_eq!(*counts.lock().unwrap(), vec![2, 2]);
        assert_eq!(world.system_count(), 2);
        assert_eq!(*log.lock().unwrap(), vec!["outer", "inner"]);
    }

    #[test]
    fn stale_clone_cannot_touch_the_reused_slot() {
        use crate::component::Health;

        let world = World::new();
        let old = world.create_entity();
        let stale = world.get_entity(old).unwrap();
        stale.add_component(Health::new(10.0));
        world.destroy_entity(old);

        // The slot is recycled with a fresh store, not the stale clone's.
        let new = world.create_entity();
        assert_eq!(new.id, old.id);
        assert_ne!(new.generation, old.generation);
        let fresh = world.get_entity(new).unwrap();
        assert!(!fresh.has_component::<Health>());

        // Writes through the stale clone only repopulate its dead store.
        stale.add_component(Health::new(99.0));
        assert_eq!(stale.get_component::<Health>().unwrap().max, 99.0);
        assert!(!fresh.has_component::<Health>());
        assert!(!world.get_entity(new).unwrap().has_component::<Health>());
    }

    #[test]
    fn randomized_create_destroy_matches_a_model() {
        let world = World::new();
        let mut rng = Lcg::new(0xE7);
        let mut live: Vec<EntityId> = Vec::new();
        let mut dead: Vec<EntityId> = Vec::new();
        let mut seen: HashSet<EntityId> = HashSet::new();

        for _ in 0..2000 {
            if live.is_empty() || rng.below(100) < 55 {
                let id = world.create_entity();
                assert!(world.get_entity(id).is_some());
                assert!(seen.insert(id), "entity ids must never repeat");
                live.push(id);
            } else {
                let index = rng.below(live.len() as u32) as usize;
                let id = live.swap_remove(index);
                world.destroy_entity(id);
                dead.push(id);
                assert!(world.get_entity(id).is_none());
            }
            assert_eq!(world.entity_count(), live.len());
            for &id in &dead {
                assert!(world.get_entity(id).is_none(), "dead handle became live");
            }
        }
    }

    #[test]
    fn concurrent_interleaved_create_destroy_never_aliases_ids() {
        let world = World::new();
        let seen = Arc::new(Mutex::new(HashSet::new()));
        std::thread::scope(|scope| {
            for thread in 0..8u64 {
                let world = &world;
                let seen = Arc::clone(&seen);
                scope.spawn(move || {
                    let mut rng = Lcg::new(0x51ED + thread);
                    let mut live: Vec<EntityId> = Vec::new();
                    for _ in 0..500 {
                        if live.is_empty() || rng.below(100) < 50 {
                            let id = world.create_entity();
                            assert!(
                                seen.lock().unwrap().insert(id),
                                "id handed out twice: {id:?}"
                            );
                            assert!(world.get_entity(id).is_some());
                            live.push(id);
                        } else {
                            let index = rng.below(live.len() as u32) as usize;
                            let id = live.swap_remove(index);
                            world.destroy_entity(id);
                            assert!(world.get_entity(id).is_none());
                        }
                    }
                    for id in live {
                        world.destroy_entity(id);
                    }
                });
            }
        });
        assert_eq!(world.entity_count(), 0);
    }

    #[test]
    fn concurrent_create_destroy_is_consistent() {
        let world = World::new();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let mut ids = Vec::new();
                    for _ in 0..100 {
                        ids.push(world.create_entity());
                    }
                    for id in ids {
                        world.destroy_entity(id);
                    }
                });
            }
        });
        assert_eq!(world.entity_count(), 0);
        // Slots were recycled, so the id space stayed small.
        let id = world.create_entity();
        assert!(id.id < 800);
    }

    /// `WorldBuilder` was the one untested entry point into system
    /// registration; it forwards to `add_system`, so pin that a built world
    /// actually runs what it was given and that `system_count` is back to the
    /// registered count once the stage has run (`in_flight_systems` restored).
    #[test]
    fn world_builder_registers_the_systems_it_is_given() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut world = WorldBuilder::new()
            .with_system(RecordSystem {
                name: "builder",
                stage: SystemStage::Update,
                priority: SystemPriority::NORMAL,
                log: Arc::clone(&log),
            })
            .build();

        assert_eq!(world.system_count(), 1);

        world.run_systems(SystemStage::Update, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["builder"]);
        assert_eq!(world.system_count(), 1, "the run must not consume the system");

        // A different stage must not run an `Update` system.
        world.run_systems(SystemStage::Render, 0.016);
        assert_eq!(*log.lock().unwrap(), vec!["builder"]);
    }
}
