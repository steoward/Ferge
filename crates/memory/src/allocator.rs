use std::alloc::{alloc, dealloc, Layout};
use std::ptr::NonNull;

/// Layout used for the backing allocation. Arenas must be able to allocate
/// zero bytes safely, and `std::alloc::alloc` requires a non-zero size.
fn backing_layout(size: usize, what: &str) -> Layout {
    Layout::from_size_align(size.max(1), 8)
        .unwrap_or_else(|_| panic!("{what}: invalid backing allocation size {size}"))
}

pub struct BumpAllocator {
    start: *mut u8,
    end: *mut u8,
    current: *mut u8,
}

impl BumpAllocator {
    pub fn new(size: usize) -> Self {
        let layout = backing_layout(size, "BumpAllocator");
        // SAFETY: `layout` has a non-zero size and a valid alignment.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            panic!("BumpAllocator: failed to allocate memory");
        }
        // SAFETY: `start` points to at least `size.max(1)` bytes, so advancing
        // by `size` stays within (or exactly one past) the allocation.
        let end = unsafe { start.add(size) };
        Self {
            start,
            end,
            current: start,
        }
    }

    pub fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        if layout.size() == 0 {
            // Any non-null, aligned pointer is valid for a zero-sized access
            // and must not consume arena space.
            return NonNull::new(layout.align() as *mut u8);
        }

        let align = layout.align();
        let current = self.current as usize;
        let padding = (align - (current % align)) % align;
        let new_current = current.checked_add(padding)?.checked_add(layout.size())?;

        if new_current > self.end as usize {
            return None;
        }

        self.current = new_current as *mut u8;
        NonNull::new((new_current - layout.size()) as *mut u8)
    }

    pub fn reset(&mut self) {
        self.current = self.start;
    }

    pub fn used(&self) -> usize {
        (self.current as usize) - (self.start as usize)
    }

    pub fn capacity(&self) -> usize {
        (self.end as usize) - (self.start as usize)
    }
}

impl Drop for BumpAllocator {
    fn drop(&mut self) {
        let layout = backing_layout(self.capacity(), "BumpAllocator");
        // SAFETY: `start` was allocated with exactly this layout in `new`.
        unsafe { dealloc(self.start, layout) };
    }
}

pub struct FreeBlock {
    pub start: *mut u8,
    pub size: usize,
    pub next: Option<Box<FreeBlock>>,
}

pub struct FreeListAllocator {
    head: Option<Box<FreeBlock>>,
    start: *mut u8,
    end: *mut u8,
}

impl FreeListAllocator {
    pub fn new(size: usize) -> Self {
        let layout = backing_layout(size, "FreeListAllocator");
        // SAFETY: `layout` has a non-zero size and a valid alignment.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            panic!("FreeListAllocator: failed to allocate memory");
        }
        // SAFETY: `start` points to at least `size.max(1)` bytes, so advancing
        // by `size` stays within (or exactly one past) the allocation.
        let end = unsafe { start.add(size) };
        let head = Box::new(FreeBlock {
            start,
            size,
            next: None,
        });
        Self {
            head: Some(head),
            start,
            end,
        }
    }

    pub fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        if layout.size() == 0 {
            // Do not consume a free block (or even alignment padding) for a
            // zero-sized allocation.
            return NonNull::new(layout.align() as *mut u8);
        }

        let align = layout.align();
        let size = layout.size();
        let (block_start, _) = self.first_fit(align, size)?;
        let block_size = self.remove_block(block_start)?;

        let block_start = block_start as usize;
        let block_end = block_start + block_size;
        let padding = (align - (block_start % align)) % align;
        let aligned = block_start + padding;
        let alloc_end = aligned + size;

        // Give the alignment padding and the tail back to the free list so
        // `used()` reflects exactly the bytes handed out.
        if padding > 0 {
            self.insert_free_region(block_start as *mut u8, padding);
        }
        if alloc_end < block_end {
            self.insert_free_region(alloc_end as *mut u8, block_end - alloc_end);
        }

        NonNull::new(aligned as *mut u8)
    }

    pub fn dealloc(&mut self, ptr: NonNull<u8>, layout: Layout) {
        let size = layout.size();
        if size == 0 {
            return;
        }
        let start = ptr.as_ptr() as usize;
        let end = match start.checked_add(size) {
            Some(end) => end,
            None => return,
        };
        if start < self.start as usize || end > self.end as usize {
            return;
        }
        // Ignore double frees (and any region overlapping an existing free
        // block) instead of corrupting the free list.
        let mut cursor = &self.head;
        while let Some(block) = cursor {
            let block_start = block.start as usize;
            let block_end = block_start + block.size;
            if start < block_end && block_start < end {
                return;
            }
            cursor = &block.next;
        }
        self.insert_free_region(ptr.as_ptr(), size);
    }

    pub fn used(&self) -> usize {
        let mut free = 0;
        let mut cursor = &self.head;
        while let Some(block) = cursor {
            free += block.size;
            cursor = &block.next;
        }
        self.capacity() - free
    }

    pub fn capacity(&self) -> usize {
        (self.end as usize) - (self.start as usize)
    }

    fn first_fit(&self, align: usize, size: usize) -> Option<(*mut u8, usize)> {
        let mut cursor = &self.head;
        while let Some(block) = cursor {
            let block_start = block.start as usize;
            let padding = (align - (block_start % align)) % align;
            if block.size >= padding.saturating_add(size) {
                return Some((block.start, block.size));
            }
            cursor = &block.next;
        }
        None
    }

    fn remove_block(&mut self, start: *mut u8) -> Option<usize> {
        fn remove(head: &mut Option<Box<FreeBlock>>, start: *mut u8) -> Option<usize> {
            let block = head.as_mut()?;
            if block.start == start {
                let size = block.size;
                *head = block.next.take();
                Some(size)
            } else {
                remove(&mut block.next, start)
            }
        }
        remove(&mut self.head, start)
    }

    /// Inserts a free region, keeping the list address-ordered and coalescing
    /// with adjacent blocks. Overlapping regions are ignored.
    fn insert_free_region(&mut self, start: *mut u8, size: usize) {
        fn insert(head: &mut Option<Box<FreeBlock>>, start: *mut u8, size: usize) {
            let start_addr = start as usize;
            let Some(block) = head else {
                *head = Some(Box::new(FreeBlock {
                    start,
                    size,
                    next: None,
                }));
                return;
            };
            let block_start = block.start as usize;
            let block_end = block_start + block.size;

            if start_addr + size < block_start {
                let next = head.take();
                *head = Some(Box::new(FreeBlock { start, size, next }));
            } else if start_addr + size == block_start {
                block.start = start;
                block.size += size;
            } else if start_addr == block_end {
                block.size += size;
                if let Some(next) = block.next.take() {
                    if block.start as usize + block.size == next.start as usize {
                        block.size += next.size;
                        block.next = next.next;
                    } else {
                        block.next = Some(next);
                    }
                }
            } else if start_addr > block_end {
                insert(&mut block.next, start, size);
            }
            // else: overlapping region, ignore.
        }
        if size > 0 {
            insert(&mut self.head, start, size);
        }
    }
}

impl Drop for FreeListAllocator {
    fn drop(&mut self) {
        let layout = backing_layout(self.capacity(), "FreeListAllocator");
        // SAFETY: `start` was allocated with exactly this layout in `new`.
        unsafe { dealloc(self.start, layout) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;

    fn align_up(value: usize, align: usize) -> usize {
        (value + align - 1) & !(align - 1)
    }

    #[test]
    fn bump_aligns_allocations() {
        let mut bump = BumpAllocator::new(256);
        for align in [1usize, 2, 4, 8, 16, 32, 64] {
            let layout = Layout::from_size_align(3, align).unwrap();
            let ptr = bump.alloc(layout).unwrap();
            assert_eq!(ptr.as_ptr() as usize % align, 0);
        }
        assert!(bump.used() <= bump.capacity());
    }

    #[test]
    fn bump_exact_fit_then_exhaustion_then_reset() {
        let mut bump = BumpAllocator::new(64);
        let first = bump.alloc(Layout::from_size_align(64, 8).unwrap()).unwrap();
        assert_eq!(bump.used(), 64);
        assert!(bump.alloc(Layout::from_size_align(1, 1).unwrap()).is_none());

        bump.reset();
        assert_eq!(bump.used(), 0);
        let again = bump.alloc(Layout::from_size_align(64, 8).unwrap()).unwrap();
        assert_eq!(first, again);
    }

    #[test]
    fn bump_zero_sized_allocation_is_free() {
        let mut bump = BumpAllocator::new(8);
        let _ = bump.alloc(Layout::from_size_align(8, 1).unwrap()).unwrap();
        let zero = bump.alloc(Layout::from_size_align(0, 16).unwrap()).unwrap();
        assert_eq!(zero.as_ptr() as usize % 16, 0);
        assert_eq!(bump.used(), 8);
    }

    #[test]
    fn bump_zero_capacity_is_safe() {
        let mut bump = BumpAllocator::new(0);
        assert_eq!(bump.capacity(), 0);
        assert!(bump.alloc(Layout::from_size_align(1, 1).unwrap()).is_none());
        let zero = bump.alloc(Layout::from_size_align(0, 8).unwrap()).unwrap();
        assert_eq!(zero.as_ptr() as usize % 8, 0);
    }

    #[test]
    fn bump_randomized_matches_model() {
        let capacity = 512;
        let mut bump = BumpAllocator::new(capacity);
        let base = bump
            .alloc(Layout::from_size_align(1, 8).unwrap())
            .unwrap()
            .as_ptr() as usize;
        let mut model = base + 1;
        let mut rng = Lcg::new(0xB0B);

        for _ in 0..1000 {
            if rng.below(20) == 0 {
                bump.reset();
                model = base;
            }
            let size = rng.below(65) as usize;
            let align = 1usize << rng.below(7);
            let layout = Layout::from_size_align(size, align).unwrap();
            let got = bump.alloc(layout);

            if size == 0 {
                let ptr = got.expect("zero-sized allocations always succeed");
                assert_eq!(ptr.as_ptr() as usize % align, 0);
            } else {
                let expected = align_up(model, align);
                if expected + size <= base + capacity {
                    let ptr = got.expect("allocation should fit");
                    assert_eq!(ptr.as_ptr() as usize, expected);
                    assert_eq!(ptr.as_ptr() as usize % align, 0);
                    model = expected + size;
                } else {
                    assert!(got.is_none());
                }
            }
            assert_eq!(bump.used(), model - base);
        }
    }

    #[test]
    fn free_list_aligns_and_reclaims_padding() {
        let mut free_list = FreeListAllocator::new(256);
        let a = free_list.alloc(Layout::from_size_align(1, 1).unwrap()).unwrap();
        assert_eq!(free_list.used(), 1);
        let b = free_list
            .alloc(Layout::from_size_align(8, 64).unwrap())
            .unwrap();
        assert_eq!(b.as_ptr() as usize % 64, 0);
        assert_eq!(free_list.used(), 9);

        free_list.dealloc(a, Layout::from_size_align(1, 1).unwrap());
        free_list.dealloc(b, Layout::from_size_align(8, 64).unwrap());
        // Alignment padding is returned too: everything is free again.
        assert_eq!(free_list.used(), 0);
    }

    #[test]
    fn free_list_coalesces_adjacent_blocks() {
        let mut free_list = FreeListAllocator::new(192);
        let layout = Layout::from_size_align(64, 8).unwrap();
        let a = free_list.alloc(layout).unwrap();
        let b = free_list.alloc(layout).unwrap();
        let c = free_list.alloc(layout).unwrap();
        assert!(free_list
            .alloc(Layout::from_size_align(1, 8).unwrap())
            .is_none());

        free_list.dealloc(a, layout);
        free_list.dealloc(b, layout);
        assert_eq!(free_list.used(), 64);
        // Only succeeds if the two 64-byte blocks were coalesced.
        let big = free_list
            .alloc(Layout::from_size_align(128, 8).unwrap())
            .unwrap();
        assert_eq!(big.as_ptr(), a.as_ptr());
        assert_eq!(free_list.used(), 192);
        free_list.dealloc(big, Layout::from_size_align(128, 8).unwrap());
        free_list.dealloc(c, layout);
        assert_eq!(free_list.used(), 0);
    }

    #[test]
    fn free_list_zero_sized_allocation_is_free() {
        let mut free_list = FreeListAllocator::new(32);
        let one = free_list.alloc(Layout::from_size_align(1, 1).unwrap()).unwrap();
        let zero = free_list
            .alloc(Layout::from_size_align(0, 16).unwrap())
            .unwrap();
        assert_eq!(zero.as_ptr() as usize % 16, 0);
        assert_eq!(free_list.used(), 1);
        // The remaining capacity is still usable in one piece.
        free_list.dealloc(one, Layout::from_size_align(1, 1).unwrap());
        let all = free_list.alloc(Layout::from_size_align(32, 8).unwrap()).unwrap();
        assert_eq!(free_list.used(), 32);
        free_list.dealloc(all, Layout::from_size_align(32, 8).unwrap());
        assert_eq!(free_list.used(), 0);
    }

    #[test]
    fn free_list_ignores_double_free_and_foreign_pointers() {
        let mut free_list = FreeListAllocator::new(64);
        let layout = Layout::from_size_align(8, 8).unwrap();
        let ptr = free_list.alloc(layout).unwrap();
        free_list.dealloc(ptr, layout);
        free_list.dealloc(ptr, layout);
        assert_eq!(free_list.used(), 0);

        let foreign = NonNull::new(0x1000usize as *mut u8).unwrap();
        free_list.dealloc(foreign, layout);
        assert_eq!(free_list.used(), 0);

        // The arena is still fully usable.
        let all = free_list.alloc(Layout::from_size_align(64, 8).unwrap()).unwrap();
        assert_eq!(free_list.used(), 64);
        let _ = all;
    }

    #[test]
    fn free_list_zero_capacity_is_safe() {
        let mut free_list = FreeListAllocator::new(0);
        assert_eq!(free_list.capacity(), 0);
        assert!(free_list
            .alloc(Layout::from_size_align(1, 1).unwrap())
            .is_none());
        let zero = free_list
            .alloc(Layout::from_size_align(0, 8).unwrap())
            .unwrap();
        assert_eq!(zero.as_ptr() as usize % 8, 0);
        assert_eq!(free_list.used(), 0);
    }

    #[test]
    fn free_list_randomized_alloc_dealloc() {
        let capacity = 1024;
        let mut free_list = FreeListAllocator::new(capacity);
        let base = free_list
            .alloc(Layout::from_size_align(1, 8).unwrap())
            .unwrap()
            .as_ptr() as usize;
        free_list.dealloc(
            NonNull::new(base as *mut u8).unwrap(),
            Layout::from_size_align(1, 8).unwrap(),
        );
        assert_eq!(free_list.used(), 0);

        // (address, size, align) of every live allocation.
        let mut live: Vec<(usize, usize, usize)> = Vec::new();
        let mut rng = Lcg::new(0x1234_5678);

        for _ in 0..3000 {
            let do_alloc = live.is_empty() || rng.below(100) < 60;
            if do_alloc {
                let size = 1 + rng.below(64) as usize;
                let align = 1usize << rng.below(6);
                let layout = Layout::from_size_align(size, align).unwrap();
                if let Some(ptr) = free_list.alloc(layout) {
                    let address = ptr.as_ptr() as usize;
                    assert_eq!(address % align, 0);
                    assert!(address >= base && address + size <= base + capacity);
                    for &(other, other_size, _) in &live {
                        assert!(
                            address + size <= other || other + other_size <= address,
                            "allocations must not overlap"
                        );
                    }
                    live.push((address, size, align));
                }
            } else {
                let index = rng.below(live.len() as u32) as usize;
                let (address, size, align) = live.swap_remove(index);
                free_list.dealloc(
                    NonNull::new(address as *mut u8).unwrap(),
                    Layout::from_size_align(size, align).unwrap(),
                );
            }
            let expected: usize = live.iter().map(|&(_, size, _)| size).sum();
            assert_eq!(free_list.used(), expected);
        }

        for (address, size, align) in live {
            free_list.dealloc(
                NonNull::new(address as *mut u8).unwrap(),
                Layout::from_size_align(size, align).unwrap(),
            );
        }
        assert_eq!(free_list.used(), 0);
    }
}
