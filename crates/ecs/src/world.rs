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
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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

    // ------------------------------------------------------------------
    // Deterministic model check
    //
    // An independent reference model of everything `World` exposes -
    // alive entities with their generations, one component store per
    // entity, the system queue with its stages/priorities, and the
    // resources systems register while running - is driven by a
    // fixed-seed operation sequence. After every operation the real
    // world is asserted against the model, including its internal
    // bookkeeping (id counter, free slot stack, in-flight count), so a
    // divergence points at the exact operation that introduced it.
    // ------------------------------------------------------------------

    /// Four distinct component types (`TypeId`s), selected by `kind`.
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct ModelComponent<const K: u8>(i64);

    const COMPONENT_KINDS: u8 = 4;

    fn add_model_component(entity: &Entity, kind: u8, value: i64) {
        match kind {
            0 => entity.add_component(ModelComponent::<0>(value)),
            1 => entity.add_component(ModelComponent::<1>(value)),
            2 => entity.add_component(ModelComponent::<2>(value)),
            3 => entity.add_component(ModelComponent::<3>(value)),
            _ => unreachable!("component kind {kind}"),
        }
    }

    fn get_model_component(entity: &Entity, kind: u8) -> Option<i64> {
        match kind {
            0 => entity.get_component::<ModelComponent<0>>().map(|c| c.0),
            1 => entity.get_component::<ModelComponent<1>>().map(|c| c.0),
            2 => entity.get_component::<ModelComponent<2>>().map(|c| c.0),
            3 => entity.get_component::<ModelComponent<3>>().map(|c| c.0),
            _ => unreachable!("component kind {kind}"),
        }
    }

    fn remove_model_component(entity: &Entity, kind: u8) -> bool {
        match kind {
            0 => entity.remove_component::<ModelComponent<0>>(),
            1 => entity.remove_component::<ModelComponent<1>>(),
            2 => entity.remove_component::<ModelComponent<2>>(),
            3 => entity.remove_component::<ModelComponent<3>>(),
            _ => unreachable!("component kind {kind}"),
        }
    }

    /// A retained `Entity` clone with the store id the model gave it.
    type Retained = (EntityId, Entity, u64);

    /// Shared observables the real systems write and the model predicts.
    #[derive(Clone)]
    struct ModelCtx {
        log: Arc<Mutex<Vec<String>>>,
        resources: Arc<Mutex<BTreeMap<String, i64>>>,
        observed_counts: Arc<Mutex<Vec<usize>>>,
        /// Entities the churn systems created and kept: each execution
        /// destroys the previous one and creates a new one.
        churn: Arc<Mutex<Vec<EntityId>>>,
    }

    impl ModelCtx {
        fn new() -> Self {
            Self {
                log: Arc::new(Mutex::new(Vec::new())),
                resources: Arc::new(Mutex::new(BTreeMap::new())),
                observed_counts: Arc::new(Mutex::new(Vec::new())),
                churn: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl Default for ModelCtx {
        fn default() -> Self {
            Self::new()
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ModelSystemKind {
        Record,
        Register,
        Observe,
        Spawn,
        Nested,
        Panic,
        /// Creates and destroys entities from inside a running system.
        Churn,
    }

    /// The real system handed to the world; each one updates the shared
    /// observables the reference model predicts.
    struct ModelSystemImpl {
        stage: SystemStage,
        priority: SystemPriority,
        kind: ModelSystemKind,
        label: String,
        value: i64,
        ctx: ModelCtx,
        spawned: Arc<AtomicBool>,
        nested_used: Arc<AtomicBool>,
        registered: Arc<AtomicBool>,
        panics_left: Arc<AtomicU32>,
    }

    impl System for ModelSystemImpl {
        fn stage(&self) -> SystemStage {
            self.stage
        }

        fn priority(&self) -> SystemPriority {
            self.priority
        }

        fn run(&self, world: &mut World, _dt: f32) {
            match self.kind {
                ModelSystemKind::Record => {
                    self.ctx.log.lock().unwrap().push(self.label.clone());
                }
                ModelSystemKind::Register => {
                    if !self.registered.swap(true, Ordering::SeqCst) {
                        let previous = self
                            .ctx
                            .resources
                            .lock()
                            .unwrap()
                            .insert(self.label.clone(), self.value);
                        assert!(
                            previous.is_none(),
                            "resource {} registered twice",
                            self.label
                        );
                    }
                }
                ModelSystemKind::Observe => {
                    self.ctx
                        .observed_counts
                        .lock()
                        .unwrap()
                        .push(world.system_count());
                }
                ModelSystemKind::Spawn => {
                    if !self.spawned.swap(true, Ordering::SeqCst) {
                        world.add_system(ModelSystemImpl {
                            stage: SystemStage::Update,
                            priority: SystemPriority::NORMAL,
                            kind: ModelSystemKind::Record,
                            label: format!("spawn{}", self.label),
                            value: 0,
                            ctx: self.ctx.clone(),
                            spawned: Arc::new(AtomicBool::new(false)),
                            nested_used: Arc::new(AtomicBool::new(false)),
                            registered: Arc::new(AtomicBool::new(false)),
                            panics_left: Arc::new(AtomicU32::new(0)),
                        });
                    }
                }
                ModelSystemKind::Nested => {
                    if !self.nested_used.swap(true, Ordering::SeqCst) {
                        world.run_systems(SystemStage::Update, 0.016);
                    }
                }
                ModelSystemKind::Panic => {
                    let should_panic = self
                        .panics_left
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                        .is_ok();
                    if should_panic {
                        panic!("model panic system {}", self.label);
                    }
                }
                ModelSystemKind::Churn => {
                    let mut churn = self.ctx.churn.lock().unwrap();
                    if let Some(old) = churn.pop() {
                        world.destroy_entity(old);
                    }
                    churn.push(world.create_entity());
                }
            }
        }
    }

    /// The model's copy of a registered system.
    struct ModelSystem {
        stage: SystemStage,
        priority: SystemPriority,
        kind: ModelSystemKind,
        label: String,
        value: i64,
        spawned: bool,
        nested_used: bool,
        registered: bool,
        panics_left: u32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct SlotModel {
        /// Generation of the live entity, or of the next entity when free.
        generation: u32,
        alive: bool,
        /// A slot destroyed at `u32::MAX` is retired for good: its
        /// generation never wraps back to 0.
        retired: bool,
    }

    struct StoreModel {
        /// The live entity owning this store, if any.
        owner: Option<EntityId>,
        /// Address of the shared `RwLock`; set when first observed.
        pointer: usize,
        /// Keeps the allocation alive for the whole run so a recycled heap
        /// address can never be mistaken for an alias.
        keep_alive: Option<crate::entity::ComponentStore>,
        components: BTreeMap<u8, i64>,
    }

    struct WorldModel {
        step: usize,
        next_id: u64,
        next_store: u64,
        next_system: usize,
        slots: Vec<SlotModel>,
        free: Vec<(u64, u32)>,
        stores: BTreeMap<u64, StoreModel>,
        alive: HashMap<EntityId, u64>,
        dead: HashSet<EntityId>,
        systems: Vec<ModelSystem>,
        in_flight: Vec<usize>,
        log: Vec<String>,
        resources: BTreeMap<String, i64>,
        observed: Vec<usize>,
        churn: Vec<EntityId>,
        coverage: BTreeMap<&'static str, usize>,
    }

    impl WorldModel {
        fn new() -> Self {
            Self {
                step: 0,
                next_id: 0,
                next_store: 0,
                next_system: 0,
                slots: Vec::new(),
                free: Vec::new(),
                stores: BTreeMap::new(),
                alive: HashMap::new(),
                dead: HashSet::new(),
                systems: Vec::new(),
                in_flight: Vec::new(),
                log: Vec::new(),
                resources: BTreeMap::new(),
                observed: Vec::new(),
                churn: Vec::new(),
                coverage: BTreeMap::new(),
            }
        }

        fn coverage(&mut self, area: &'static str) {
            *self.coverage.entry(area).or_insert(0) += 1;
        }

        /// Mirrors `create_entity`: reuse the most recently freed slot with
        /// its pending generation, otherwise take a fresh id at generation 0.
        fn create(&mut self) -> EntityId {
            let id = match self.free.pop() {
                Some((id, generation)) => {
                    let slot = &mut self.slots[id as usize];
                    assert_eq!(
                        slot.generation, generation,
                        "reference model free stack desync"
                    );
                    assert!(!slot.alive && !slot.retired);
                    slot.alive = true;
                    EntityId { id, generation }
                }
                None => {
                    let id = self.next_id;
                    self.next_id = id.checked_add(1).expect("model id space exhausted");
                    self.slots.push(SlotModel {
                        generation: 0,
                        alive: true,
                        retired: false,
                    });
                    EntityId { id, generation: 0 }
                }
            };
            let store = self.next_store;
            self.next_store += 1;
            self.stores.insert(
                store,
                StoreModel {
                    owner: Some(id),
                    pointer: 0,
                    keep_alive: None,
                    components: BTreeMap::new(),
                },
            );
            self.alive.insert(id, store);
            id
        }

        /// Mirrors `destroy_entity`: a stale handle is a no-op; a live one
        /// clears its store and requeues the slot at `generation + 1`, or
        /// retires it at `u32::MAX`.
        fn destroy(&mut self, id: EntityId) {
            let Some(store_id) = self.alive.remove(&id) else {
                return; // stale handle: a no-op in the world too
            };
            self.dead.insert(id);
            let slot = &mut self.slots[id.id as usize];
            assert!(slot.alive && slot.generation == id.generation);
            slot.alive = false;
            if id.generation == u32::MAX {
                slot.retired = true;
            } else {
                let next_generation = id.generation + 1;
                slot.generation = next_generation;
                self.free.push((id.id, next_generation));
            }
            let store = self.stores.get_mut(&store_id).unwrap();
            store.owner = None;
            store.components.clear();
        }

        fn random_alive(&self, rng: &mut Lcg) -> Option<EntityId> {
            if self.alive.is_empty() {
                return None;
            }
            let mut ids: Vec<EntityId> = self.alive.keys().copied().collect();
            ids.sort_by_key(|id| (id.id, id.generation));
            Some(ids[rng.below(ids.len() as u32) as usize])
        }

        fn random_dead(&self, rng: &mut Lcg) -> EntityId {
            let mut ids: Vec<EntityId> = self.dead.iter().copied().collect();
            ids.sort_by_key(|id| (id.id, id.generation));
            ids[rng.below(ids.len() as u32) as usize]
        }

        /// Replays one `run_systems(stage)` on the model. Returns whether the
        /// run must unwind (a panic system ran).
        fn simulate_run(&mut self, stage: SystemStage, depth: usize) -> bool {
            assert!(depth < 64, "model recursion depth");
            let mut snapshot = std::mem::take(&mut self.systems);
            snapshot.sort_by_key(|system| system.priority);
            self.in_flight.push(snapshot.len());

            let mut panicked = false;
            for system in snapshot.iter_mut() {
                if system.stage != stage {
                    continue;
                }
                match system.kind {
                    ModelSystemKind::Record => self.log.push(system.label.clone()),
                    ModelSystemKind::Register => {
                        if !system.registered {
                            system.registered = true;
                            let previous =
                                self.resources.insert(system.label.clone(), system.value);
                            assert!(previous.is_none(), "model registered a resource twice");
                            self.coverage("register");
                        }
                    }
                    ModelSystemKind::Observe => {
                        let count = self.systems.len() + self.in_flight.iter().sum::<usize>();
                        self.observed.push(count);
                        self.coverage("observe");
                    }
                    ModelSystemKind::Spawn => {
                        if !system.spawned {
                            system.spawned = true;
                            self.systems.push(ModelSystem {
                                stage: SystemStage::Update,
                                priority: SystemPriority::NORMAL,
                                kind: ModelSystemKind::Record,
                                label: format!("spawn{}", system.label),
                                value: 0,
                                spawned: false,
                                nested_used: false,
                                registered: false,
                                panics_left: 0,
                            });
                            self.coverage("spawn");
                        }
                    }
                    ModelSystemKind::Nested => {
                        if !system.nested_used {
                            system.nested_used = true;
                            self.coverage("nested-run");
                            if self.simulate_run(SystemStage::Update, depth + 1) {
                                panicked = true;
                                break;
                            }
                        }
                    }
                    ModelSystemKind::Panic => {
                        if system.panics_left > 0 {
                            system.panics_left -= 1;
                            panicked = true;
                            break;
                        }
                    }
                    ModelSystemKind::Churn => {
                        if let Some(old) = self.churn.pop() {
                            self.destroy(old);
                        }
                        let new = self.create();
                        self.churn.push(new);
                        self.coverage("churn");
                    }
                }
            }

            self.in_flight.pop();
            snapshot.append(&mut self.systems);
            self.systems = snapshot;
            panicked
        }

        fn assert_world(
            &mut self,
            world: &World,
            ctx: &ModelCtx,
            retained: &[Retained],
        ) {
            let step = self.step;

            // 1. The alive set and generations, exactly.
            {
                let entities = world.entities.read();
                let world_ids: HashSet<EntityId> = entities.keys().copied().collect();
                let model_ids: HashSet<EntityId> = self.alive.keys().copied().collect();
                assert_eq!(world_ids, model_ids, "step {step}: alive set diverged");
            }
            assert_eq!(world.entity_count(), self.alive.len(), "step {step}");
            assert_eq!(
                *world.next_entity_id.read(),
                self.next_id,
                "step {step}: id counter diverged"
            );
            assert_eq!(
                *world.free_entity_slots.read(),
                self.free,
                "step {step}: free slot stack diverged"
            );
            assert_eq!(*world.in_flight_systems.read(), 0, "step {step}");
            assert_eq!(
                world.system_count(),
                self.systems.len(),
                "step {step}: system count diverged"
            );

            // 2. Every id ever issued is alive, free, or retired - never
            //    lost and never registered twice.
            assert_eq!(self.slots.len() as u64, self.next_id);
            for (id, slot) in self.slots.iter().enumerate() {
                let free_entries = self
                    .free
                    .iter()
                    .filter(|(free_id, _)| *free_id == id as u64)
                    .count();
                if slot.alive || slot.retired {
                    assert_eq!(
                        free_entries, 0,
                        "step {step}: slot {id} is both free and {slot:?}"
                    );
                } else {
                    assert_eq!(
                        free_entries, 1,
                        "step {step}: slot {id} leaked (not alive, not free, not retired)"
                    );
                }
            }

            // 3. Per-entity component maps and store identity.
            let mut alive_pointers = HashSet::new();
            let mut alive_ids: Vec<EntityId> = self.alive.keys().copied().collect();
            alive_ids.sort_by_key(|id| (id.id, id.generation));
            for id in alive_ids {
                let store_id = self.alive[&id];
                let entity = world
                    .get_entity(id)
                    .unwrap_or_else(|| panic!("step {step}: modeled entity {id:?} missing"));
                assert_eq!(entity.id, id);
                let store = self.stores.get_mut(&store_id).unwrap();
                assert_eq!(
                    entity.component_count(),
                    store.components.len(),
                    "step {step}: {id:?} component count"
                );
                for kind in 0..COMPONENT_KINDS {
                    assert_eq!(
                        get_model_component(&entity, kind),
                        store.components.get(&kind).copied(),
                        "step {step}: {id:?} component {kind}"
                    );
                }
                let store_handle = entity.component_store();
                let pointer = Arc::as_ptr(&store_handle) as usize;
                if store.pointer == 0 {
                    store.pointer = pointer;
                } else {
                    assert_eq!(
                        store.pointer, pointer,
                        "step {step}: {id:?} store identity changed"
                    );
                }
                if store.keep_alive.is_none() {
                    store.keep_alive = Some(store_handle);
                }
                alive_pointers.insert(pointer);

                // A live slot never resolves at a neighbouring generation.
                if id.generation > 0 {
                    assert!(
                        world
                            .get_entity(EntityId {
                                id: id.id,
                                generation: id.generation - 1,
                            })
                            .is_none(),
                        "step {step}: {id:?} aliases its previous generation"
                    );
                }
                if id.generation < u32::MAX {
                    assert!(
                        world
                            .get_entity(EntityId {
                                id: id.id,
                                generation: id.generation + 1,
                            })
                            .is_none(),
                        "step {step}: {id:?} aliases its next generation"
                    );
                }
            }

            // 4. Destroyed handles never come back, and no dead store
            //    aliases a live entity's store.
            let mut dead: Vec<EntityId> = self.dead.iter().copied().collect();
            dead.sort_by_key(|id| (id.id, id.generation));
            for id in dead {
                assert!(
                    world.get_entity(id).is_none(),
                    "step {step}: destroyed handle {id:?} is alive"
                );
                assert!(
                    world.get_component_store(id).is_none(),
                    "step {step}: destroyed handle {id:?} has a store"
                );
            }
            for (store_id, store) in &self.stores {
                if store.owner.is_none() && store.pointer != 0 {
                    assert!(
                        !alive_pointers.contains(&store.pointer),
                        "step {step}: dead store {store_id} aliases a live entity"
                    );
                }
            }

            // 5. Retained handles keep sharing their original store.
            for (id, entity, store_id) in retained {
                let store = self.stores.get(store_id).unwrap();
                assert_eq!(entity.id, *id);
                let pointer = Arc::as_ptr(&entity.component_store()) as usize;
                assert_eq!(
                    pointer, store.pointer,
                    "step {step}: retained {id:?} store changed"
                );
                assert_eq!(entity.component_count(), store.components.len());
                for kind in 0..COMPONENT_KINDS {
                    assert_eq!(
                        get_model_component(entity, kind),
                        store.components.get(&kind).copied(),
                        "step {step}: retained {id:?} component {kind}"
                    );
                }
                match self.alive.get(id) {
                    Some(current) => assert_eq!(
                        *current, *store_id,
                        "step {step}: retained clone of live {id:?} diverged"
                    ),
                    None => assert!(
                        !alive_pointers.contains(&pointer),
                        "step {step}: stale clone {id:?} aliases a live entity"
                    ),
                }
            }

            // 6. Systems and resources.
            assert_eq!(
                *ctx.log.lock().unwrap(),
                self.log,
                "step {step}: system log diverged"
            );
            assert_eq!(
                *ctx.resources.lock().unwrap(),
                self.resources,
                "step {step}: resource map diverged"
            );
            assert_eq!(
                *ctx.observed_counts.lock().unwrap(),
                self.observed,
                "step {step}: system_count during runs diverged"
            );
            assert_eq!(
                *ctx.churn.lock().unwrap(),
                self.churn,
                "step {step}: entities created from systems diverged"
            );
        }
    }

    impl Default for WorldModel {
        fn default() -> Self {
            Self::new()
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum ModelOp {
        Create,
        Destroy,
        StaleDestroy,
        ComponentWrite,
        ComponentRemove,
        StaleWrite,
        AddSystem,
        RunStage,
        DestroyDuringIteration,
    }

    #[test]
    fn model_check_drives_the_world_against_a_reference_model() {
        const STEPS: usize = 2000;
        let mut world = World::new();
        let mut model = WorldModel::new();
        let ctx = ModelCtx::new();
        let mut retained: Vec<Retained> = Vec::new();
        let mut rng = Lcg::new(0x5EED_1CE5);

        for step in 0..STEPS {
            model.step = step;
            let op = if model.alive.len() >= 48 {
                ModelOp::Destroy
            } else if model.alive.is_empty() && model.dead.is_empty() {
                ModelOp::Create
            } else {
                match rng.below(100) {
                    0..=27 => ModelOp::Create,
                    28..=43 => ModelOp::Destroy,
                    44..=49 => ModelOp::StaleDestroy,
                    50..=63 => ModelOp::ComponentWrite,
                    64..=67 => ModelOp::ComponentRemove,
                    68..=73 => ModelOp::StaleWrite,
                    74..=83 => ModelOp::AddSystem,
                    84..=93 => ModelOp::RunStage,
                    _ => ModelOp::DestroyDuringIteration,
                }
            };

            match op {
                ModelOp::Create => {
                    let id = world.create_entity();
                    assert_eq!(id, model.create(), "step {step}: create diverged");
                    model.coverage("create");
                }
                ModelOp::Destroy => {
                    if let Some(id) = model.random_alive(&mut rng) {
                        let entity = world.get_entity(id).unwrap();
                        let store = model.alive[&id];
                        world.destroy_entity(id);
                        model.destroy(id);
                        retained.push((id, entity, store));
                        model.coverage("destroy");
                    }
                }
                ModelOp::StaleDestroy => {
                    // Double destroy of a real handle, or a forged
                    // neighbouring generation: all must be no-ops.
                    let target = match rng.below(3) {
                        0 if !model.dead.is_empty() => Some(model.random_dead(&mut rng)),
                        1 => model.random_alive(&mut rng).map(|id| EntityId {
                            id: id.id,
                            generation: id.generation.wrapping_add(1),
                        }),
                        _ => model.random_alive(&mut rng).map(|id| EntityId {
                            id: id.id,
                            generation: id.generation.wrapping_sub(1),
                        }),
                    };
                    if let Some(target) = target {
                        assert!(
                            world.get_entity(target).is_none(),
                            "step {step}: stale handle {target:?} resolved"
                        );
                        let before = world.entity_count();
                        world.destroy_entity(target);
                        assert!(world.get_entity(target).is_none());
                        assert_eq!(
                            world.entity_count(),
                            before,
                            "step {step}: stale destroy changed the world"
                        );
                        model.coverage("double-destroy");
                    }
                }
                ModelOp::ComponentWrite => {
                    if let Some(id) = model.random_alive(&mut rng) {
                        let entity = world.get_entity(id).unwrap();
                        let kind = rng.below(COMPONENT_KINDS as u32) as u8;
                        let value = rng.next_u32() as i64;
                        add_model_component(&entity, kind, value);
                        let store = model.alive[&id];
                        model
                            .stores
                            .get_mut(&store)
                            .unwrap()
                            .components
                            .insert(kind, value);
                        model.coverage("component-write");
                    }
                }
                ModelOp::ComponentRemove => {
                    if let Some(id) = model.random_alive(&mut rng) {
                        let entity = world.get_entity(id).unwrap();
                        let kind = rng.below(COMPONENT_KINDS as u32) as u8;
                        let removed = remove_model_component(&entity, kind);
                        let store = model.alive[&id];
                        let expected = model
                            .stores
                            .get_mut(&store)
                            .unwrap()
                            .components
                            .remove(&kind)
                            .is_some();
                        assert_eq!(
                            removed, expected,
                            "step {step}: component remove diverged"
                        );
                        model.coverage("component-remove");
                    }
                }
                ModelOp::StaleWrite => {
                    let stale: Vec<usize> = retained
                        .iter()
                        .enumerate()
                        .filter(|(_, (id, _, _))| !model.alive.contains_key(id))
                        .map(|(index, _)| index)
                        .collect();
                    if !stale.is_empty() {
                        let (id, entity, store) =
                            &retained[stale[rng.below(stale.len() as u32) as usize]];
                        let kind = rng.below(COMPONENT_KINDS as u32) as u8;
                        let value = rng.next_u32() as i64;
                        add_model_component(entity, kind, value);
                        model
                            .stores
                            .get_mut(store)
                            .unwrap()
                            .components
                            .insert(kind, value);
                        // Any newer occupant of the slot is a different store.
                        if let Some(new) = model.alive.get(id) {
                            assert_ne!(new, store);
                        }
                        model.coverage("stale-write");
                    }
                }
                ModelOp::AddSystem => {
                    if model.systems.len() < 24 {
                        let kind = match rng.below(100) {
                            0..=24 => ModelSystemKind::Record,
                            25..=37 => ModelSystemKind::Register,
                            38..=49 => ModelSystemKind::Observe,
                            50..=61 => ModelSystemKind::Spawn,
                            62..=73 => ModelSystemKind::Nested,
                            74..=87 => ModelSystemKind::Churn,
                            _ => ModelSystemKind::Panic,
                        };
                        let stage = match rng.below(100) {
                            0..=59 => SystemStage::Update,
                            60..=74 => SystemStage::Render,
                            75..=84 => SystemStage::PreUpdate,
                            _ => [
                                SystemStage::PostUpdate,
                                SystemStage::PreRender,
                                SystemStage::PostRender,
                            ][rng.below(3) as usize],
                        };
                        let priority = match rng.below(100) {
                            0..=39 => SystemPriority::NORMAL,
                            40..=59 => SystemPriority::HIGH,
                            60..=79 => SystemPriority::LOW,
                            _ => SystemPriority(rng.next_u32() as i32 % 5 - 2),
                        };
                        let seq = model.next_system;
                        model.next_system += 1;
                        let label = format!(
                            "{}{seq}",
                            match kind {
                                ModelSystemKind::Record => "r",
                                ModelSystemKind::Register => "res",
                                ModelSystemKind::Observe => "o",
                                ModelSystemKind::Spawn => "s",
                                ModelSystemKind::Nested => "n",
                                ModelSystemKind::Panic => "p",
                                ModelSystemKind::Churn => "c",
                            }
                        );
                        let panics_left = if kind == ModelSystemKind::Panic {
                            1 + rng.below(2)
                        } else {
                            0
                        };
                        world.add_system(ModelSystemImpl {
                            stage,
                            priority,
                            kind,
                            label: label.clone(),
                            value: seq as i64,
                            ctx: ctx.clone(),
                            spawned: Arc::new(AtomicBool::new(false)),
                            nested_used: Arc::new(AtomicBool::new(false)),
                            registered: Arc::new(AtomicBool::new(false)),
                            panics_left: Arc::new(AtomicU32::new(panics_left)),
                        });
                        model.systems.push(ModelSystem {
                            stage,
                            priority,
                            kind,
                            label,
                            value: seq as i64,
                            spawned: false,
                            nested_used: false,
                            registered: false,
                            panics_left,
                        });
                        model.coverage("system-add");
                    }
                }
                ModelOp::RunStage => {
                    let stage = match rng.below(100) {
                        0..=49 => SystemStage::Update,
                        50..=69 => SystemStage::Render,
                        70..=84 => SystemStage::PreUpdate,
                        _ => [
                            SystemStage::PostUpdate,
                            SystemStage::PreRender,
                            SystemStage::PostRender,
                        ][rng.below(3) as usize],
                    };
                    let expected_panic = model.simulate_run(stage, 0);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        world.run_systems(stage, 0.016);
                    }));
                    assert_eq!(
                        result.is_err(),
                        expected_panic,
                        "step {step}: panic mismatch running {stage:?}"
                    );
                    assert_eq!(
                        *ctx.log.lock().unwrap(),
                        model.log,
                        "step {step}: system log diverged"
                    );
                    assert_eq!(
                        *ctx.resources.lock().unwrap(),
                        model.resources,
                        "step {step}: resource map diverged"
                    );
                    assert_eq!(
                        *ctx.observed_counts.lock().unwrap(),
                        model.observed,
                        "step {step}: system_count during runs diverged"
                    );
                    assert_eq!(
                        world.system_count(),
                        model.systems.len(),
                        "step {step}: system count after run"
                    );
                    assert_eq!(
                        *world.in_flight_systems.read(),
                        0,
                        "step {step}: in-flight count leaked"
                    );
                    model.coverage(if expected_panic { "run-panic" } else { "run-ok" });
                }
                ModelOp::DestroyDuringIteration => {
                    let mut ids: Vec<EntityId> = model.alive.keys().copied().collect();
                    ids.sort_by_key(|id| (id.id, id.generation));
                    for (index, id) in ids.iter().enumerate() {
                        // Destroying earlier entities must not invalidate
                        // handles to the ones not yet visited.
                        assert!(
                            world.get_entity(*id).is_some(),
                            "step {step}: iteration lost {id:?}"
                        );
                        if index % 2 == 0 {
                            world.destroy_entity(*id);
                            model.destroy(*id);
                        }
                    }
                    for (index, id) in ids.iter().enumerate() {
                        assert_eq!(
                            world.get_entity(*id).is_some(),
                            index % 2 == 1,
                            "step {step}: iteration survivor {id:?}"
                        );
                    }
                    model.coverage("destroy-during-iteration");
                }
            }

            if retained.len() > 96 {
                retained.remove(0);
            }
            model.assert_world(&world, &ctx, &retained);
        }

        // The sequence must actually have exercised every modelled area.
        let required = [
            "create",
            "destroy",
            "double-destroy",
            "stale-write",
            "component-write",
            "component-remove",
            "system-add",
            "run-ok",
            "run-panic",
            "nested-run",
            "spawn",
            "observe",
            "register",
            "churn",
            "destroy-during-iteration",
        ];
        for area in required {
            assert!(
                model.coverage.get(area).copied().unwrap_or(0) >= 1,
                "model check never exercised {area}: {:?}",
                model.coverage
            );
        }
    }

    #[test]
    fn model_check_hostile_id_and_generation_caps() {
        use crate::component::Health;

        // --- the u64 id space ---
        let world = World::new();
        let existing = world.create_entity();
        *world.next_entity_id.write() = u64::MAX - 1;

        let last = world.create_entity();
        assert_eq!(
            last,
            EntityId {
                id: u64::MAX - 1,
                generation: 0
            }
        );
        assert_eq!(*world.next_entity_id.read(), u64::MAX);

        // At the cap, create panics instead of wrapping to id 0.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| world.create_entity()));
        assert!(result.is_err(), "create at the id cap must panic");
        assert_eq!(*world.next_entity_id.read(), u64::MAX);
        assert_eq!(world.entity_count(), 2);
        assert!(world.get_entity(existing).is_some());
        assert!(world.get_entity(last).is_some());
        // `u64::MAX` itself is never handed out: the increment panics first,
        // so no handle can alias it later.
        assert!(world
            .get_entity(EntityId {
                id: u64::MAX,
                generation: 0
            })
            .is_none());

        // The world stays usable: existing entities keep working and free
        // slots are still recyclable even at the cap.
        world.destroy_entity(existing);
        let reused = world.create_entity();
        assert_eq!(
            reused,
            EntityId {
                id: existing.id,
                generation: 1
            }
        );
        let entity = world.get_entity(reused).unwrap();
        entity.add_component(Health::new(5.0));
        assert_eq!(entity.get_component::<Health>().unwrap().max, 5.0);

        // Draining the free list returns to the documented panic.
        world.destroy_entity(last);
        world.destroy_entity(reused);
        assert_eq!(
            world.create_entity(),
            EntityId {
                id: reused.id,
                generation: 2
            }
        );
        assert_eq!(
            world.create_entity(),
            EntityId {
                id: last.id,
                generation: 1
            }
        );
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| world.create_entity()))
            .is_err());

        // --- the u32 generation space ---
        let world = World::new();
        *world.next_entity_id.write() = 1;
        world.free_entity_slots.write().push((0, u32::MAX - 1));

        let penultimate = world.create_entity();
        assert_eq!(
            penultimate,
            EntityId {
                id: 0,
                generation: u32::MAX - 1
            }
        );
        world.destroy_entity(penultimate);
        let final_generation = world.create_entity();
        assert_eq!(
            final_generation,
            EntityId {
                id: 0,
                generation: u32::MAX
            }
        );
        let clone = world.get_entity(final_generation).unwrap();

        world.destroy_entity(final_generation);
        // Double destroy and the older stale handle are no-ops.
        world.destroy_entity(final_generation);
        world.destroy_entity(penultimate);

        // The slot retires instead of wrapping back to generation 0.
        let fresh = world.create_entity();
        assert_eq!(
            fresh,
            EntityId {
                id: 1,
                generation: 0
            }
        );
        assert!(world
            .get_entity(EntityId {
                id: 0,
                generation: 0
            })
            .is_none());
        assert!(world.get_entity(penultimate).is_none());
        assert!(world.get_entity(final_generation).is_none());
        assert_eq!(clone.component_count(), 0);
        assert_eq!(world.entity_count(), 1);
    }
}
