use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::marker::PhantomData;

/// Handle to a pooled item.
///
/// Handles are identifiers, not capabilities: index/generation are
/// predictable, so a forged handle can refer to a real item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PoolHandle {
    pub index: u32,
    pub generation: u32,
}

pub struct Pool<T> {
    items: Vec<Option<T>>,
    generations: Vec<u32>,
    /// Free slots as a min-heap, so `insert` always reuses the lowest slot
    /// regardless of the order slots were freed in.
    free_list: BinaryHeap<Reverse<u32>>,
    _phantom: PhantomData<T>,
}

impl<T> Pool<T> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            generations: Vec::new(),
            free_list: BinaryHeap::new(),
            _phantom: PhantomData,
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: Vec::with_capacity(capacity),
            generations: Vec::with_capacity(capacity),
            free_list: BinaryHeap::with_capacity(capacity),
            _phantom: PhantomData,
        }
    }

    /// Inserts `item`, reusing the lowest free slot when one exists.
    ///
    /// Slot reuse is deterministic regardless of the order slots were
    /// removed in, which keeps handle sequences reproducible.
    ///
    /// # Panics
    ///
    /// Panics if the slot index space is exhausted (more than `u32::MAX`
    /// slots); handles are `u32`-indexed, so a silent wrap is not an option.
    pub fn insert(&mut self, item: T) -> PoolHandle {
        if let Some(Reverse(index)) = self.free_list.pop() {
            let index = index as usize;
            self.items[index] = Some(item);
            PoolHandle {
                index: index as u32,
                generation: self.generations[index],
            }
        } else {
            let index = self.items.len();
            let slot = u32::try_from(index).expect("Pool: slot index space exhausted");
            self.items.push(Some(item));
            self.generations.push(0);
            PoolHandle {
                index: slot,
                generation: 0,
            }
        }
    }

    pub fn get(&self, handle: PoolHandle) -> Option<&T> {
        if handle.index as usize >= self.items.len() {
            return None;
        }
        let index = handle.index as usize;
        if self.generations[index] != handle.generation {
            return None;
        }
        self.items[index].as_ref()
    }

    pub fn get_mut(&mut self, handle: PoolHandle) -> Option<&mut T> {
        if handle.index as usize >= self.items.len() {
            return None;
        }
        let index = handle.index as usize;
        if self.generations[index] != handle.generation {
            return None;
        }
        self.items[index].as_mut()
    }

    pub fn remove(&mut self, handle: PoolHandle) -> Option<T> {
        if handle.index as usize >= self.items.len() {
            return None;
        }
        let index = handle.index as usize;
        if self.generations[index] != handle.generation {
            return None;
        }
        let item = self.items[index].take();
        if item.is_some() {
            // A slot whose generation counter is exhausted is retired instead of
            // wrapping around: reuse after a wrap would let stale handles alias
            // brand-new items (ABA).
            if let Some(next_generation) = self.generations[index].checked_add(1) {
                self.generations[index] = next_generation;
                self.free_list.push(Reverse(handle.index));
            } else {
                self.generations[index] = u32::MAX;
            }
        }
        item
    }

    pub fn len(&self) -> usize {
        self.items.iter().filter(|i| i.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.items.iter().filter_map(|i| i.as_ref())
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.items.iter_mut().filter_map(|i| i.as_mut())
    }

    /// Removes every item while keeping the slot table (and therefore the
    /// generation counters) alive, so handles handed out before the clear can
    /// never resolve to items inserted afterwards.
    ///
    /// Panic-safe per slot: a slot is emptied (with its generation bumped)
    /// *before* its item is dropped. If an element's `Drop` panics, the free
    /// list is rebuilt from the slot table before the panic is resumed, so
    /// every cleared slot is available exactly once and pops in
    /// lowest-slot-first order; slots not yet cleared keep their items.
    pub fn clear(&mut self) {
        let mut panic_payload = None;
        for index in 0..self.items.len() {
            let taken = self.items[index].take();
            if taken.is_some() {
                if let Some(next_generation) = self.generations[index].checked_add(1) {
                    self.generations[index] = next_generation;
                }
            }
            if let Some(taken) = taken {
                // May panic; the slot state above is already consistent.
                // AssertUnwindSafe is sound because the pool state is made
                // consistent *before* the drop and is rebuilt from the slot
                // table below, so no invariant is trusted across the unwind.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    drop(taken);
                }));
                if let Err(payload) = result {
                    panic_payload = Some(payload);
                    break;
                }
            }
        }
        // Rebuild from the slot table (the authority) instead of trusting the
        // incremental pushes: after a panic the loop stopped early, so slots
        // that were already empty may not have been pushed yet.
        self.free_list.clear();
        for index in 0..self.items.len() {
            if self.items[index].is_none() && self.generations[index] != u32::MAX {
                self.free_list.push(Reverse(index as u32));
            }
        }
        if let Some(payload) = panic_payload {
            std::panic::resume_unwind(payload);
        }
    }
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;

    #[test]
    fn insert_get_remove_reuses_slot_with_new_generation() {
        let mut pool = Pool::new();
        let a = pool.insert("a");
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.get(a), Some(&"a"));

        assert_eq!(pool.remove(a), Some("a"));
        assert_eq!(pool.remove(a), None);
        assert!(pool.get(a).is_none());

        let b = pool.insert("b");
        assert_eq!(b.index, a.index);
        assert_eq!(b.generation, a.generation + 1);
        assert!(pool.get(a).is_none());
        assert_eq!(pool.get(b), Some(&"b"));
    }

    #[test]
    fn insert_reuses_the_lowest_free_slot_not_the_most_recently_freed() {
        let mut pool = Pool::new();
        let a = pool.insert("a");
        let b = pool.insert("b");
        let c = pool.insert("c");
        assert_eq!((a.index, b.index, c.index), (0, 1, 2));

        // Freed in ascending order: a LIFO free list would hand out 2 first.
        assert_eq!(pool.remove(a), Some("a"));
        assert_eq!(pool.remove(b), Some("b"));
        assert_eq!(pool.remove(c), Some("c"));
        let d = pool.insert("d");
        let e = pool.insert("e");
        let f = pool.insert("f");
        assert_eq!((d.index, e.index, f.index), (0, 1, 2));
        assert_eq!(d.generation, a.generation + 1);
        assert!(pool.get(a).is_none());

        // Interleaved: a stale remove does not touch the free list, and
        // freeing 0 before 2 still hands out 0 first (LIFO would give 2).
        assert_eq!(pool.remove(d), Some("d"));
        assert_eq!(pool.remove(d), None);
        assert_eq!(pool.remove(f), Some("f"));
        let g = pool.insert("g");
        let h = pool.insert("h");
        assert_eq!((g.index, h.index), (0, 2));
        assert!(pool.get(d).is_none());
        assert!(pool.get(f).is_none());
        assert_eq!(pool.get(g), Some(&"g"));
        assert_eq!(pool.get(h), Some(&"h"));
    }

    #[test]
    fn get_mut_mutates_in_place() {
        let mut pool = Pool::new();
        let handle = pool.insert(10u32);
        *pool.get_mut(handle).unwrap() += 5;
        assert_eq!(pool.get(handle), Some(&15));
    }

    #[test]
    fn out_of_range_and_forged_handles_are_rejected() {
        let mut pool = Pool::new();
        let handle = pool.insert(1u32);
        assert!(pool.get(PoolHandle { index: 99, generation: 0 }).is_none());
        assert!(pool
            .get(PoolHandle {
                index: handle.index,
                generation: handle.generation.wrapping_add(1),
            })
            .is_none());
        assert!(pool
            .get_mut(PoolHandle {
                index: handle.index,
                generation: handle.generation.wrapping_add(1),
            })
            .is_none());
    }

    #[test]
    fn clear_invalidates_old_handles_permanently() {
        let mut pool = Pool::new();
        let a = pool.insert(1u32);
        let b = pool.insert(2u32);
        pool.clear();
        assert!(pool.is_empty());
        assert_eq!(pool.len(), 0);
        assert!(pool.get(a).is_none());
        assert!(pool.get(b).is_none());

        let c = pool.insert(3u32);
        // The slot may be recycled, but never with the old generation.
        assert_eq!(c.index, 0);
        assert_ne!(c.generation, a.generation);
        assert!(pool.get(a).is_none());
        assert!(pool.get(b).is_none());
        assert_eq!(pool.get(c), Some(&3));
    }

    #[test]
    fn iter_skips_free_slots_and_iter_mut_visits_every_live_item() {
        let mut pool = Pool::new();
        let a = pool.insert(1u32);
        let _b = pool.insert(2u32);
        let c = pool.insert(3u32);
        pool.remove(a);
        pool.remove(c);

        let values: Vec<u32> = pool.iter().copied().collect();
        assert_eq!(values, vec![2]);

        for value in pool.iter_mut() {
            *value *= 10;
        }
        assert_eq!(pool.iter().copied().collect::<Vec<_>>(), vec![20]);
    }

    #[test]
    fn with_capacity_and_capacity_reporting() {
        let mut pool: Pool<u32> = Pool::with_capacity(16);
        assert!(pool.capacity() >= 16);
        assert!(pool.is_empty());
        let handle = pool.insert(1);
        assert_eq!(pool.get(handle), Some(&1));
    }

    #[test]
    fn generation_exhaustion_retires_the_slot_instead_of_wrapping() {
        let mut pool = Pool::new();
        let first = pool.insert("first");
        // Force the slot to the last usable generation (tests have private
        // access; 2^32 real remove/insert cycles are not runtime-reachable).
        pool.generations[first.index as usize] = u32::MAX - 1;
        let near_max = PoolHandle {
            index: first.index,
            generation: u32::MAX - 1,
        };
        assert_eq!(pool.remove(near_max), Some("first"));

        // Recycled exactly once at generation MAX...
        let last = pool.insert("last");
        assert_eq!(
            last,
            PoolHandle {
                index: first.index,
                generation: u32::MAX,
            }
        );
        assert_eq!(pool.get(last), Some(&"last"));

        // ...then retired: a fresh insert must use a new slot and every old
        // handle stays invalid.
        assert_eq!(pool.remove(last), Some("last"));
        assert_eq!(pool.remove(last), None);
        let fresh = pool.insert("fresh");
        assert_ne!(fresh.index, first.index);
        assert!(pool.get(last).is_none());
        assert!(pool.get(first).is_none());
        assert_eq!(pool.get(fresh), Some(&"fresh"));
    }

    #[test]
    fn clear_retires_an_exhausted_generation_slot() {
        let mut pool = Pool::new();
        let handle = pool.insert(1u32);
        pool.generations[handle.index as usize] = u32::MAX;
        let forged = PoolHandle {
            index: handle.index,
            generation: u32::MAX,
        };
        assert_eq!(pool.get(forged), Some(&1));

        pool.clear();
        assert!(pool.get(forged).is_none());
        // A retired slot is never handed out again.
        let fresh = pool.insert(2u32);
        assert_ne!(fresh.index, handle.index);
        assert_eq!(pool.get(fresh), Some(&2));
    }

    #[test]
    fn pool_is_send_and_sync_when_items_are() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Pool<u32>>();
        assert_send_sync::<PoolHandle>();
    }

    struct PanicOnFirstDrop {
        panicked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Drop for PanicOnFirstDrop {
        fn drop(&mut self) {
            if !self.panicked.swap(true, std::sync::atomic::Ordering::SeqCst) {
                panic!("element drop boom");
            }
        }
    }

    #[test]
    fn a_panicking_element_drop_does_not_leak_the_slot() {
        let mut pool: Pool<PanicOnFirstDrop> = Pool::new();
        let panicked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let a = pool.insert(PanicOnFirstDrop {
            panicked: std::sync::Arc::clone(&panicked),
        });
        let b = pool.insert(PanicOnFirstDrop {
            panicked: std::sync::Arc::clone(&panicked),
        });

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool.clear()));
        assert!(result.is_err());
        // The clear stopped at the panicking element, but the slots it already
        // emptied are back in the free list with bumped generations: a stale
        // handle cannot alias anything and the slot is not leaked.
        assert!(pool.get(a).is_none());
        assert!(pool.get(b).is_some());

        let reused = pool.insert(PanicOnFirstDrop {
            panicked: std::sync::Arc::clone(&panicked),
        });
        assert_eq!(reused.index, a.index, "the emptied slot must be reusable");
        assert_ne!(reused.generation, a.generation);
        assert!(pool.get(a).is_none());
        assert!(pool.get(reused).is_some());
        assert_eq!(pool.len(), 2);
    }

    struct PanicOnDrop {
        panicked: std::sync::Arc<std::sync::atomic::AtomicBool>,
        panic_here: bool,
    }

    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            if self.panic_here
                && !self.panicked.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                panic!("element drop boom");
            }
        }
    }

    #[test]
    fn a_panicking_middle_drop_keeps_every_cleared_slot_reusable_in_order() {
        let mut pool: Pool<PanicOnDrop> = Pool::new();
        let panicked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handles: Vec<PoolHandle> = (0..5)
            .map(|i| {
                pool.insert(PanicOnDrop {
                    panicked: std::sync::Arc::clone(&panicked),
                    panic_here: i == 2,
                })
            })
            .collect();
        // Slot 4 is already empty before the clear: a panic in the middle must
        // not lose it from the free list until the next clear.
        assert!(pool.remove(handles[4]).is_some());

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool.clear()));
        assert!(result.is_err(), "the drop panic must propagate");

        // Slots 0..=2 were cleared, slot 4 was already free, slot 3 was not
        // reached.
        for i in [0, 1, 2, 4] {
            assert!(pool.get(handles[i]).is_none());
        }
        assert!(pool.get(handles[3]).is_some());
        assert_eq!(pool.len(), 1);

        // Every cleared slot is reusable exactly once, lowest slot first.
        let reused: Vec<u32> = (0..4)
            .map(|_| {
                pool.insert(PanicOnDrop {
                    panicked: std::sync::Arc::clone(&panicked),
                    panic_here: false,
                })
                .index
            })
            .collect();
        assert_eq!(reused, vec![0, 1, 2, 4]);

        // The slot the panic stopped at was never cleared; it is released
        // normally afterwards.
        assert!(pool.remove(handles[3]).is_some());
        let last = pool.insert(PanicOnDrop {
            panicked: std::sync::Arc::clone(&panicked),
            panic_here: false,
        });
        assert_eq!(last.index, 3);
    }

    #[test]
    fn clear_hands_out_slots_lowest_first() {
        let mut pool: Pool<u32> = Pool::new();
        for value in 0..5 {
            pool.insert(value);
        }
        pool.remove(PoolHandle {
            index: 1,
            generation: 0,
        });
        pool.clear();
        let order: Vec<u32> = (0..5).map(|value| pool.insert(value).index).collect();
        assert_eq!(order, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn randomized_operations_match_a_model() {
        let mut pool: Pool<u32> = Pool::new();
        let mut rng = Lcg::new(0x5EED);
        let mut live: Vec<(PoolHandle, u32)> = Vec::new();
        let mut next_value = 0u32;
        // Model of the free slots: insert must always take the lowest one.
        let mut free: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let mut slots = 0u32;

        for _ in 0..4000 {
            match rng.below(100) {
                0..=49 => {
                    let value = next_value;
                    next_value += 1;
                    let handle = pool.insert(value);
                    let expected_index = match free.iter().next() {
                        Some(&index) => {
                            free.remove(&index);
                            index
                        }
                        None => {
                            slots += 1;
                            slots - 1
                        }
                    };
                    assert_eq!(handle.index, expected_index);
                    assert_eq!(pool.get(handle), Some(&value));
                    live.push((handle, value));
                }
                50..=89 if !live.is_empty() => {
                    let index = rng.below(live.len() as u32) as usize;
                    let (handle, value) = live.swap_remove(index);
                    assert_eq!(pool.remove(handle), Some(value));
                    assert!(free.insert(handle.index));
                    assert_eq!(pool.remove(handle), None);
                    assert!(pool.get(handle).is_none());
                }
                90..=94 => {
                    if let Some(&(handle, _)) = live.first() {
                        let forged = PoolHandle {
                            index: handle.index,
                            generation: handle.generation.wrapping_add(1),
                        };
                        assert!(pool.get(forged).is_none());
                    }
                }
                _ => {
                    pool.clear();
                    for (handle, _) in live.drain(..) {
                        assert!(pool.get(handle).is_none());
                    }
                    free = (0..slots).collect();
                }
            }

            assert_eq!(pool.len(), live.len());
            let mut actual: Vec<u32> = pool.iter().copied().collect();
            let mut expected: Vec<u32> = live.iter().map(|&(_, value)| value).collect();
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected);
        }
    }
}
