use std::collections::HashMap;
use std::any::{Any, TypeId};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use parking_lot::RwLock;

pub type ComponentStore = Arc<RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>>;

/// Entity handle.
///
/// Entity ids are identifiers, not capabilities: they are predictable, so a
/// forged id can refer to a real entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityId {
    pub id: u64,
    pub generation: u32,
}

impl EntityId {
    pub fn new(id: u64) -> Self {
        Self { id, generation: 0 }
    }
}

/// Cloning an `Entity` shares its component store with the original.
/// `World::destroy_entity` clears that store, so retained clones become
/// inert; a clone can still write to the shared store afterwards, so do not
/// treat clones as owning a destroyed entity.
///
/// Component access takes the store's `RwLock`. A closure or guard obtained
/// from one `Entity` must not call back into the same entity, and must not be
/// held while `World::destroy_entity` runs on the same thread: both deadlock.
#[derive(Clone)]
pub struct Entity {
    pub id: EntityId,
    components: ComponentStore,
}

impl Entity {
    pub fn new(id: EntityId) -> Self {
        Self {
            id,
            components: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn from_components(id: EntityId, components: ComponentStore) -> Self {
        Self { id, components }
    }

    /// Returns the shared component store.
    ///
    /// Guards taken from it follow the same rule as the accessors: do not call
    /// back into this entity, and do not hold one across
    /// [`crate::World::destroy_entity`] on the same thread.
    pub fn component_store(&self) -> ComponentStore {
        Arc::clone(&self.components)
    }

    pub fn add_component<T: Any + Send + Sync>(&self, component: T) {
        self.components
            .write()
            .insert(TypeId::of::<T>(), Box::new(component));
    }

    pub fn get_component<T: Any + Send + Sync + Clone>(&self) -> Option<T> {
        let guard = self.components.read();
        let boxed = guard.get(&TypeId::of::<T>())?;
        boxed.downcast_ref::<T>().cloned()
    }

    /// Runs `f` on a shared borrow of the component.
    ///
    /// The closure runs while the store's read lock is held: calling back into
    /// this entity (for example `add_component`, or another read while a
    /// writer waits) deadlocks.
    pub fn with_component<T: Any + Send + Sync, R>(
        &self,
        f: impl FnOnce(&T) -> R,
    ) -> Option<R> {
        let guard = self.components.read();
        let boxed = guard.get(&TypeId::of::<T>())?;
        boxed.downcast_ref::<T>().map(f)
    }

    /// Runs `f` on a mutable borrow of the component.
    ///
    /// The closure runs while the store's write lock is held: calling back
    /// into this entity (even a read like `get_component`) deadlocks.
    pub fn with_component_mut<T: Any + Send + Sync, R>(
        &self,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        let mut guard = self.components.write();
        let boxed = guard.get_mut(&TypeId::of::<T>())?;
        boxed.downcast_mut::<T>().map(f)
    }

    pub fn has_component<T: Any + Send + Sync>(&self) -> bool {
        self.components.read().contains_key(&TypeId::of::<T>())
    }

    pub fn remove_component<T: Any + Send + Sync>(&self) -> bool {
        self.components.write().remove(&TypeId::of::<T>()).is_some()
    }

    pub fn component_count(&self) -> usize {
        self.components.read().len()
    }
}

/// Fallback ids for builders that were not given one: a global counter means
/// two default builders never produce the same `EntityId`.
static NEXT_BUILDER_ENTITY_ID: AtomicU64 = AtomicU64::new(0);

/// Hands out the next fallback id. Panics instead of wrapping on exhaustion:
/// a wrapped id would collide with a live builder entity id.
fn allocate_builder_id(counter: &AtomicU64) -> u64 {
    counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("EntityBuilder: entity id space exhausted")
}

pub struct EntityBuilder {
    entity_id: Option<EntityId>,
    components: Vec<Box<dyn Any + Send + Sync>>,
}

impl EntityBuilder {
    pub fn new() -> Self {
        Self {
            entity_id: None,
            components: Vec::new(),
        }
    }

    pub fn with_id(mut self, id: EntityId) -> Self {
        self.entity_id = Some(id);
        self
    }

    pub fn with_component<T: Any + Send + Sync>(mut self, component: T) -> Self {
        self.components.push(Box::new(component));
        self
    }

    /// Builds the entity, returning its id and the collected components.
    ///
    /// # Panics
    ///
    /// Panics if no id was supplied with [`EntityBuilder::with_id`] and the
    /// process-wide fallback id space (`u64`) is exhausted. Ids are never
    /// wrapped: a wrapped id would alias a live builder entity.
    pub fn build(self) -> (EntityId, Vec<Box<dyn Any + Send + Sync>>) {
        let id = self
            .entity_id
            .unwrap_or_else(|| EntityId::new(allocate_builder_id(&NEXT_BUILDER_ENTITY_ID)));
        (id, self.components)
    }
}

impl Default for EntityBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{Health, Name};
    use std::collections::HashSet;

    #[test]
    fn components_roundtrip_overwrite_and_remove() {
        let entity = Entity::new(EntityId::new(1));
        assert_eq!(entity.component_count(), 0);

        entity.add_component(Health::new(50.0));
        assert!(entity.has_component::<Health>());
        assert_eq!(entity.get_component::<Health>().unwrap().max, 50.0);

        // Same type replaces the previous value.
        entity.add_component(Health::new(80.0));
        assert_eq!(entity.component_count(), 1);
        assert_eq!(entity.get_component::<Health>().unwrap().max, 80.0);

        assert!(entity.remove_component::<Health>());
        assert!(!entity.remove_component::<Health>());
        assert!(!entity.has_component::<Health>());
        assert_eq!(entity.component_count(), 0);
    }

    #[test]
    fn with_component_variants_expose_borrows() {
        let entity = Entity::new(EntityId::new(2));
        entity.add_component(Name("hero".to_string()));

        assert_eq!(
            entity.with_component::<Name, _>(|name| name.0.clone()),
            Some("hero".to_string())
        );
        entity.with_component_mut::<Name, _>(|name| name.0.push('!'));
        assert_eq!(entity.get_component::<Name>().unwrap().0, "hero!");

        // Missing components yield None.
        assert_eq!(entity.with_component::<Health, _>(|h| h.max), None);
        assert_eq!(entity.with_component_mut::<Health, _>(|h| h.max = 1.0), None);
    }

    #[test]
    fn wrong_type_downcast_returns_none() {
        let entity = Entity::new(EntityId::new(3));
        entity.add_component(42u32);
        assert!(entity.get_component::<i64>().is_none());
        assert!(entity.get_component::<u32>().is_some());
    }

    #[test]
    fn clones_share_the_component_store() {
        let entity = Entity::new(EntityId::new(4));
        let clone = entity.clone();
        entity.add_component(Health::new(10.0));
        assert_eq!(clone.get_component::<Health>().unwrap().max, 10.0);
        assert!(Arc::ptr_eq(
            &entity.component_store(),
            &clone.component_store()
        ));
    }

    #[test]
    fn from_components_adopts_an_existing_store() {
        let id = EntityId::new(5);
        let store: ComponentStore = Arc::new(RwLock::new(HashMap::new()));
        store
            .write()
            .insert(TypeId::of::<u32>(), Box::new(7u32));
        let entity = Entity::from_components(id, Arc::clone(&store));
        assert_eq!(entity.get_component::<u32>(), Some(7));
        assert_eq!(entity.id, id);
    }

    #[test]
    fn builder_collects_components_and_id() {
        let id = EntityId { id: 9, generation: 3 };
        let (built_id, components) = EntityBuilder::new()
            .with_id(id)
            .with_component(Health::new(1.0))
            .with_component(Name("n".to_string()))
            .build();
        assert_eq!(built_id, id);
        assert_eq!(components.len(), 2);

        let (first, empty) = EntityBuilder::default().build();
        let (second, _) = EntityBuilder::new().build();
        assert_ne!(first, second, "default builder ids must not collide");
        assert_eq!(first.generation, 0);
        assert!(empty.is_empty());
    }

    #[test]
    fn builder_id_exhaustion_panics_instead_of_wrapping() {
        // Local counter: never touch the global one from a parallel test.
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(allocate_builder_id(&counter), u64::MAX - 1);
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);

        let result = std::panic::catch_unwind(|| allocate_builder_id(&counter));
        assert!(result.is_err());
        assert_eq!(counter.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn default_builder_ids_are_unique_across_threads() {
        // The global counter is shared with other tests running in parallel;
        // uniqueness holds regardless of which thread gets which id.
        let seen = Arc::new(std::sync::Mutex::new(HashSet::new()));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let seen = Arc::clone(&seen);
                scope.spawn(move || {
                    for _ in 0..100 {
                        let (id, components) = EntityBuilder::new().build();
                        assert!(components.is_empty());
                        assert!(seen.lock().unwrap().insert(id), "duplicate builder id {id:?}");
                    }
                });
            }
        });
        assert_eq!(seen.lock().unwrap().len(), 800);
    }
}
