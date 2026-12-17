use std::collections::HashMap;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::Arc;
use parking_lot::RwLock;

/// Handle to a registered resource.
///
/// Handles are identifiers, not capabilities: ids are sequential and
/// predictable, so a forged handle can refer to a real resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceHandle {
    pub id: u64,
    pub resource_type: &'static str,
}

pub trait Resource: Send + Sync + 'static {
    fn resource_type(&self) -> &'static str;
    fn size_in_bytes(&self) -> usize;
    fn is_loaded(&self) -> bool;
    /// Releases the resource. The manager calls this under the resource's own
    /// write lock ([`ResourceManager::unregister`] / [`ResourceManager::unload_all`]),
    /// so implementations must not call back into `get` or `unregister` for
    /// the same resource.
    fn unload(&mut self);
}

struct ResourceEntry {
    resource: Arc<RwLock<Box<dyn Resource>>>,
    resource_type: &'static str,
    /// Size reported at registration time; used for memory accounting so a
    /// resource whose size changes while alive cannot underflow the total.
    registered_size: usize,
}

pub struct ResourceManager {
    resources: RwLock<HashMap<u64, ResourceEntry>>,
    next_id: RwLock<u64>,
    /// Exact running sum, kept in `u128` so removing one resource after the
    /// public `usize` view saturated still leaves the correct remainder.
    total_memory: RwLock<u128>,
}

impl ResourceManager {
    pub fn new() -> Self {
        Self {
            resources: RwLock::new(HashMap::new()),
            next_id: RwLock::new(0),
            total_memory: RwLock::new(0),
        }
    }

    /// Registers `resource` and returns its handle.
    ///
    /// # Panics
    ///
    /// Panics if the `u64` resource id space is exhausted: wrapping would reuse
    /// an id and make a stale handle alias a newly registered resource.
    pub fn register<R: Resource + 'static>(&self, resource: R) -> ResourceHandle {
        let id = {
            let mut next_id = self.next_id.write();
            let id = *next_id;
            *next_id = next_id
                .checked_add(1)
                .expect("ResourceManager: resource id space exhausted");
            id
        };

        let resource_type = resource.resource_type();
        let size = resource.size_in_bytes();
        let entry = ResourceEntry {
            resource: Arc::new(RwLock::new(Box::new(resource))),
            resource_type,
            registered_size: size,
        };

        // Insert and account under one lock acquisition (resources -> total
        // ordering, same as `unregister`/`unload_all`) so a concurrent
        // `unload_all` can never zero the total after the entry was inserted.
        let mut resources = self.resources.write();
        let mut total_memory = self.total_memory.write();
        resources.insert(id, entry);
        *total_memory = total_memory.saturating_add(size as u128);

        ResourceHandle { id, resource_type }
    }

    /// Removes the resource and unloads it. Returns `false` (and leaves the
    /// registry untouched) for stale handles or handles of the wrong type.
    ///
    /// The resource's own write lock is taken to run `unload`, so do not hold
    /// a guard from [`Self::get`] for the same resource while calling this.
    ///
    /// The entry is removed and its bytes are subtracted *before* `unload`
    /// runs: if `unload` panics, the panic propagates but the registry and its
    /// accounting are already consistent (the resource is gone).
    pub fn unregister(&self, handle: ResourceHandle) -> bool {
        let entry = {
            let mut resources = self.resources.write();
            match resources.get(&handle.id) {
                Some(entry) if entry.resource_type == handle.resource_type => {}
                _ => return false,
            }
            let entry = resources.remove(&handle.id).expect("entry checked above");
            // Update the accounting while still holding the map lock so
            // `unload_all` cannot interleave and zero the counter first.
            let mut total_memory = self.total_memory.write();
            let remaining = total_memory.saturating_sub(entry.registered_size as u128);
            *total_memory = remaining;
            entry
        };

        // Unload outside the map lock: a resource may be slow to release and
        // must not block other registry operations.
        entry.resource.write().unload();
        true
    }

    /// Returns the shared resource behind `handle`, or `None` when the handle
    /// is stale or refers to a different resource type.
    ///
    /// The returned guard is the resource's own lock: holding it while calling
    /// back into the manager (e.g. [`Self::unregister`]) can deadlock.
    pub fn get(&self, handle: ResourceHandle) -> Option<Arc<RwLock<Box<dyn Resource>>>> {
        let resources = self.resources.read();
        let entry = resources.get(&handle.id)?;
        if entry.resource_type != handle.resource_type {
            return None;
        }
        Some(Arc::clone(&entry.resource))
    }

    /// Typed retrieval is not supported by the untyped storage: resources are
    /// stored type-erased behind `Box<dyn Resource>` and an `Arc<RwLock<T>>`
    /// cannot be projected out of `Arc<RwLock<Box<dyn Resource>>>`. Use
    /// [`Self::get`] and downcast through the resource's own API instead.
    #[deprecated(
        note = "typed retrieval is unsupported by the untyped resource storage; use `get`"
    )]
    pub fn get_typed<T: Resource + 'static>(&self, _handle: ResourceHandle) -> Option<Arc<RwLock<T>>> {
        None
    }

    pub fn resource_count(&self) -> usize {
        self.resources.read().len()
    }

    /// Bytes accounted at registration time (the size reported by
    /// `size_in_bytes` when the resource was registered). It is a snapshot,
    /// not current usage, and saturates at `usize::MAX` if the sum overflows.
    pub fn total_memory(&self) -> usize {
        usize::try_from(*self.total_memory.read()).unwrap_or(usize::MAX)
    }

    pub fn get_resources_by_type(&self, resource_type: &'static str) -> Vec<ResourceHandle> {
        let resources = self.resources.read();
        let mut handles: Vec<ResourceHandle> = resources
            .iter()
            .filter(|(_, entry)| entry.resource_type == resource_type)
            .map(|(id, entry)| ResourceHandle {
                id: *id,
                resource_type: entry.resource_type,
            })
            .collect();
        handles.sort_unstable_by_key(|handle| handle.id);
        handles
    }

    /// Unloads and removes everything registered at the time of the call.
    /// Resources registered by an `unload` handler during the call (or
    /// concurrently afterwards) remain registered: "all" is a snapshot, not a
    /// barrier against new registrations.
    ///
    /// Every drained resource is unloaded even when one `unload` panics; the
    /// first panic is re-raised after the remaining resources were unloaded.
    pub fn unload_all(&self) {
        // Drain first, then unload outside the lock so a slow `unload` cannot
        // block (or deadlock with) other registry users.
        let entries: Vec<ResourceEntry> = {
            let mut resources = self.resources.write();
            *self.total_memory.write() = 0;
            resources.drain().map(|(_, entry)| entry).collect()
        };
        let mut first_panic = None;
        for entry in entries {
            // A panicking resource must not leak the rest of the drained
            // registry: isolate each unload and re-raise afterwards.
            let result = catch_unwind(AssertUnwindSafe(|| entry.resource.write().unload()));
            if let Err(payload) = result {
                first_panic.get_or_insert(payload);
            }
        }
        if let Some(payload) = first_panic {
            resume_unwind(payload);
        }
    }
}

impl Default for ResourceManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct TestResource {
        resource_type: &'static str,
        size: usize,
        loaded: bool,
        unloads: Arc<AtomicUsize>,
    }

    impl TestResource {
        fn new(resource_type: &'static str, size: usize) -> Self {
            Self {
                resource_type,
                size,
                loaded: true,
                unloads: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn with_unload_counter(
            resource_type: &'static str,
            size: usize,
            unloads: Arc<AtomicUsize>,
        ) -> Self {
            Self {
                resource_type,
                size,
                loaded: true,
                unloads,
            }
        }
    }

    impl Resource for TestResource {
        fn resource_type(&self) -> &'static str {
            self.resource_type
        }

        fn size_in_bytes(&self) -> usize {
            self.size
        }

        fn is_loaded(&self) -> bool {
            self.loaded
        }

        fn unload(&mut self) {
            self.loaded = false;
            self.unloads.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn register_then_get_returns_the_same_resource() {
        let manager = ResourceManager::new();
        let handle = manager.register(TestResource::new("texture", 128));
        assert_eq!(handle.id, 0);
        assert_eq!(handle.resource_type, "texture");
        assert_eq!(manager.resource_count(), 1);
        assert_eq!(manager.total_memory(), 128);

        let stored = manager.get(handle).expect("registered resource is reachable");
        assert!(stored.read().is_loaded());
        stored.write().unload();
        assert!(!manager.get(handle).unwrap().read().is_loaded());
        assert_eq!(manager.total_memory(), 128);
    }

    #[test]
    fn stale_and_forged_handles_are_rejected() {
        let manager = ResourceManager::new();
        let handle = manager.register(TestResource::new("mesh", 32));
        let forged = ResourceHandle {
            id: handle.id,
            resource_type: "texture",
        };
        assert!(manager.get(forged).is_none());
        assert!(!manager.unregister(forged));
        assert_eq!(manager.resource_count(), 1);

        let missing = ResourceHandle {
            id: 999,
            resource_type: "mesh",
        };
        assert!(manager.get(missing).is_none());
        assert!(!manager.unregister(missing));
    }

    #[test]
    fn unregister_unloads_and_updates_accounting() {
        let manager = ResourceManager::new();
        let unloads = Arc::new(AtomicUsize::new(0));
        let handle = manager.register(TestResource::with_unload_counter(
            "audio",
            64,
            Arc::clone(&unloads),
        ));
        let stored = manager.get(handle).unwrap();

        assert!(manager.unregister(handle));
        assert_eq!(unloads.load(Ordering::SeqCst), 1);
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        // The shared handle observes the unload, but the registry no longer
        // hands it out.
        assert!(!stored.read().is_loaded());
        assert!(manager.get(handle).is_none());
        assert!(!manager.unregister(handle));
    }

    #[test]
    fn ids_are_never_reused() {
        let manager = ResourceManager::new();
        let first = manager.register(TestResource::new("a", 1));
        assert!(manager.unregister(first));
        let second = manager.register(TestResource::new("a", 1));
        assert_ne!(first.id, second.id);
        assert!(manager.get(first).is_none());
        assert!(manager.get(second).is_some());
    }

    #[test]
    fn resource_id_exhaustion_panics_instead_of_reusing_ids() {
        let manager = ResourceManager::new();
        *manager.next_id.write() = u64::MAX;

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            manager.register(TestResource::new("exhausted", 1))
        }));
        assert!(result.is_err());
        // Nothing was inserted or accounted and the counter did not wrap.
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        assert_eq!(*manager.next_id.read(), u64::MAX);
    }

    #[test]
    fn size_changes_do_not_underflow_memory_accounting() {
        let manager = ResourceManager::new();
        let size = Arc::new(AtomicUsize::new(10));
        let resource = DynamicSizeResource {
            size: Arc::clone(&size),
        };
        let handle = manager.register(resource);
        assert_eq!(manager.total_memory(), 10);
        // The resource grows while alive; the manager only knows the size it
        // was registered with.
        size.store(20, Ordering::SeqCst);
        assert!(manager.unregister(handle));
        assert_eq!(manager.total_memory(), 0);
    }

    struct DynamicSizeResource {
        size: Arc<AtomicUsize>,
    }

    impl Resource for DynamicSizeResource {
        fn resource_type(&self) -> &'static str {
            "dynamic"
        }

        fn size_in_bytes(&self) -> usize {
            self.size.load(Ordering::SeqCst)
        }

        fn is_loaded(&self) -> bool {
            true
        }

        fn unload(&mut self) {}
    }

    #[test]
    fn resources_by_type_are_sorted_and_filtered() {
        let manager = ResourceManager::new();
        let texture_a = manager.register(TestResource::new("texture", 1));
        let mesh = manager.register(TestResource::new("mesh", 2));
        let texture_b = manager.register(TestResource::new("texture", 3));

        assert_eq!(
            manager.get_resources_by_type("texture"),
            vec![texture_a, texture_b]
        );
        assert_eq!(manager.get_resources_by_type("mesh"), vec![mesh]);
        assert!(manager.get_resources_by_type("audio").is_empty());
        assert_eq!(manager.total_memory(), 6);
    }

    #[test]
    fn unload_all_unloads_everything_and_resets() {
        let manager = ResourceManager::new();
        let unloads = Arc::new(AtomicUsize::new(0));
        let a = manager.register(TestResource::with_unload_counter(
            "a",
            4,
            Arc::clone(&unloads),
        ));
        let b = manager.register(TestResource::with_unload_counter(
            "b",
            6,
            Arc::clone(&unloads),
        ));

        manager.unload_all();
        assert_eq!(unloads.load(Ordering::SeqCst), 2);
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        assert!(manager.get(a).is_none());
        assert!(manager.get(b).is_none());

        // Registry remains usable afterwards.
        let c = manager.register(TestResource::new("c", 1));
        assert_eq!(manager.total_memory(), 1);
        assert!(manager.get(c).is_some());
    }

    #[test]
    #[allow(deprecated)]
    fn get_typed_is_documented_as_unsupported() {
        let manager = ResourceManager::new();
        let handle = manager.register(TestResource::new("texture", 1));
        assert!(manager.get_typed::<TestResource>(handle).is_none());
    }

    #[test]
    fn huge_sizes_saturate_instead_of_panicking() {
        let manager = ResourceManager::new();
        let huge = usize::MAX / 2 + 1;
        let a = manager.register(TestResource::new("huge", huge));
        let b = manager.register(TestResource::new("huge", huge));
        assert_eq!(manager.resource_count(), 2);
        assert_eq!(manager.total_memory(), usize::MAX);

        assert!(manager.unregister(a));
        assert!(manager.unregister(b));
        assert_eq!(manager.total_memory(), 0);
    }

    struct ReRegisteringResource {
        manager: Arc<ResourceManager>,
    }

    impl Resource for ReRegisteringResource {
        fn resource_type(&self) -> &'static str {
            "re-registering"
        }

        fn size_in_bytes(&self) -> usize {
            7
        }

        fn is_loaded(&self) -> bool {
            true
        }

        fn unload(&mut self) {
            self.manager.register(TestResource::new("spawned", 3));
        }
    }

    #[test]
    fn unload_all_is_a_snapshot_of_what_was_registered() {
        let manager = Arc::new(ResourceManager::new());
        let handle = manager.register(ReRegisteringResource {
            manager: Arc::clone(&manager),
        });

        manager.unload_all();
        assert!(manager.get(handle).is_none());
        // The resource registered by the unload handler survives: `unload_all`
        // is not a barrier against new registrations.
        assert_eq!(manager.resource_count(), 1);
        assert_eq!(manager.total_memory(), 3);

        manager.unload_all();
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
    }

    #[test]
    fn register_and_unload_all_keep_accounting_consistent() {
        let manager = Arc::new(ResourceManager::new());
        let stop = Arc::new(AtomicBool::new(false));

        std::thread::scope(|scope| {
            let unload_manager = Arc::clone(&manager);
            let unload_stop = Arc::clone(&stop);
            scope.spawn(move || {
                while !unload_stop.load(Ordering::Relaxed) {
                    unload_manager.unload_all();
                }
            });

            let mut workers = Vec::new();
            for _ in 0..4 {
                let register_manager = Arc::clone(&manager);
                workers.push(scope.spawn(move || {
                    for _ in 0..1000 {
                        register_manager.register(TestResource::new("tiny", 1));
                    }
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
            stop.store(true, Ordering::Relaxed);
        });

        // Invariant: the accounted bytes equal the sum of the registered sizes
        // (all 1) for whatever survived the concurrent unloads.
        assert_eq!(manager.total_memory(), manager.resource_count());
        manager.unload_all();
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
    }

    /// A reader must never observe a resource before its bytes are accounted:
    /// that torn view is what lets a later `unload_all` subtract a size that was
    /// never added. `register` therefore keeps the registry write guard for the
    /// whole insert-and-account step.
    ///
    /// Deterministic instead of a stress race: the test parks the accounting
    /// lock, which forces the registrar to sit inside its critical section while
    /// the reader probes. Splitting the step into two lock acquisitions makes the
    /// probe observe the unaccounted resource immediately.
    #[test]
    fn a_registration_is_never_visible_before_it_is_accounted() {
        let manager = Arc::new(ResourceManager::new());
        let accounting = manager.total_memory.write();
        let registrar = {
            let manager = Arc::clone(&manager);
            std::thread::spawn(move || manager.register(TestResource::new("tiny", 7)))
        };

        // Wait until the registrar has taken its id: it is then at, or just
        // before, the critical section.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while *manager.next_id.read() == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the registrar thread never started"
            );
            std::hint::spin_loop();
        }

        let mut torn = false;
        for _ in 0..100_000 {
            let visible = manager
                .resources
                .try_read()
                .is_some_and(|resources| !resources.is_empty());
            if visible {
                torn = true;
                break;
            }
        }

        // Release the accounting lock before asserting so the registrar always
        // finishes instead of leaking a blocked thread on failure.
        drop(accounting);
        let handle = registrar.join().expect("registrar thread");

        assert!(
            !torn,
            "a reader observed the resource before its bytes were accounted"
        );
        assert_eq!(manager.resource_count(), 1);
        assert_eq!(manager.total_memory(), 7);
        assert!(manager.get(handle).is_some());
    }

    #[test]
    fn concurrent_double_unregister_unloads_exactly_once() {
        let manager = Arc::new(ResourceManager::new());
        let unloads = Arc::new(AtomicUsize::new(0));
        let handle = manager.register(TestResource::with_unload_counter(
            "race",
            8,
            Arc::clone(&unloads),
        ));
        let barrier = Arc::new(std::sync::Barrier::new(2));

        let results: Vec<bool> = std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..2 {
                let manager = Arc::clone(&manager);
                let barrier = Arc::clone(&barrier);
                workers.push(scope.spawn(move || {
                    barrier.wait();
                    manager.unregister(handle)
                }));
            }
            workers
                .into_iter()
                .map(|worker| worker.join().expect("unregister worker"))
                .collect()
        });

        assert_eq!(results.iter().filter(|removed| **removed).count(), 1);
        assert_eq!(unloads.load(Ordering::SeqCst), 1);
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        assert!(!manager.unregister(handle));
    }

    #[test]
    fn accounting_remains_exact_after_the_usize_view_saturated() {
        let manager = ResourceManager::new();
        let huge = usize::MAX / 2 + 1;
        let a = manager.register(TestResource::new("huge", huge));
        let b = manager.register(TestResource::new("huge", huge));
        assert_eq!(manager.total_memory(), usize::MAX);

        assert!(manager.unregister(a));
        // Exact remainder, not `usize::MAX - huge` (which is one less).
        assert_eq!(manager.total_memory(), huge);
        assert!(manager.unregister(b));
        assert_eq!(manager.total_memory(), 0);
    }

    struct PanickingResource {
        unloads: Arc<AtomicUsize>,
    }

    impl Resource for PanickingResource {
        fn resource_type(&self) -> &'static str {
            "panicking"
        }

        fn size_in_bytes(&self) -> usize {
            5
        }

        fn is_loaded(&self) -> bool {
            true
        }

        fn unload(&mut self) {
            self.unloads.fetch_add(1, Ordering::SeqCst);
            panic!("unload boom");
        }
    }

    #[test]
    fn unregister_keeps_accounting_consistent_when_unload_panics() {
        let manager = ResourceManager::new();
        let unloads = Arc::new(AtomicUsize::new(0));
        let handle = manager.register(PanickingResource {
            unloads: Arc::clone(&unloads),
        });
        assert_eq!(manager.total_memory(), 5);

        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| manager.unregister(handle)));
        assert!(result.is_err());
        // The entry and its bytes were removed before `unload` ran, so the
        // panic leaves neither a phantom resource nor phantom accounting.
        assert_eq!(unloads.load(Ordering::SeqCst), 1);
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        assert!(manager.get(handle).is_none());
        assert!(!manager.unregister(handle));
    }

    #[test]
    fn unload_all_keeps_unloading_after_a_panicking_unload() {
        let manager = ResourceManager::new();
        let panics = Arc::new(AtomicUsize::new(0));
        let survivors = Arc::new(AtomicUsize::new(0));
        manager.register(PanickingResource {
            unloads: Arc::clone(&panics),
        });
        let first = manager.register(TestResource::with_unload_counter(
            "a",
            4,
            Arc::clone(&survivors),
        ));
        let second = manager.register(TestResource::with_unload_counter(
            "b",
            6,
            Arc::clone(&survivors),
        ));

        // Drain order is a HashMap order, so the panicking resource may come
        // first or last; either way every other resource must be unloaded.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| manager.unload_all()));
        assert!(result.is_err());
        assert_eq!(panics.load(Ordering::SeqCst), 1);
        assert_eq!(survivors.load(Ordering::SeqCst), 2);
        assert_eq!(manager.resource_count(), 0);
        assert_eq!(manager.total_memory(), 0);
        assert!(manager.get(first).is_none());
        assert!(manager.get(second).is_none());
    }
}
