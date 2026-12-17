use std::alloc::{alloc, dealloc, Layout};
use std::collections::HashMap;
use std::ptr::NonNull;

/// Layout used for the backing allocation. Arenas must be able to allocate
/// zero bytes safely, and `std::alloc::alloc` requires a non-zero size.
fn backing_layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.max(1), 8).ok()
}

pub struct BumpAllocator {
    start: *mut u8,
    end: *mut u8,
    current: *mut u8,
}

impl BumpAllocator {
    /// Fallible constructor: returns `None` for sizes whose backing
    /// allocation cannot be represented or satisfied.
    pub fn try_new(size: usize) -> Option<Self> {
        let layout = backing_layout(size)?;
        // SAFETY: `layout` has a non-zero size and a valid alignment.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            return None;
        }
        // SAFETY: `start` points to at least `size.max(1)` bytes, so advancing
        // by `size` stays within (or exactly one past) the allocation.
        let end = unsafe { start.add(size) };
        Some(Self {
            start,
            end,
            current: start,
        })
    }

    pub fn new(size: usize) -> Self {
        Self::try_new(size)
            .unwrap_or_else(|| panic!("BumpAllocator: failed to allocate {size} bytes"))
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
        let layout = backing_layout(self.capacity()).expect("valid backing layout");
        // SAFETY: `start` was allocated with exactly this layout in `new`.
        unsafe { dealloc(self.start, layout) };
    }
}

pub struct FreeBlock {
    pub start: *mut u8,
    pub size: usize,
    pub next: Option<Box<FreeBlock>>,
}

impl Drop for FreeBlock {
    fn drop(&mut self) {
        // Dismantle the chain iteratively: dropping a long fragmented free
        // list recursively through `Box::drop` overflows small thread stacks.
        let mut next = self.next.take();
        while let Some(mut block) = next {
            next = block.next.take();
        }
    }
}

pub struct FreeListAllocator {
    head: Option<Box<FreeBlock>>,
    start: *mut u8,
    end: *mut u8,
    /// Every live allocation handed out: address -> (size, align). Used to
    /// validate `dealloc` so wrong-layout, middle and double frees are no-ops.
    live: HashMap<usize, (usize, usize)>,
}

impl FreeListAllocator {
    /// Fallible constructor: returns `None` for sizes whose backing
    /// allocation cannot be represented or satisfied.
    pub fn try_new(size: usize) -> Option<Self> {
        let layout = backing_layout(size)?;
        // SAFETY: `layout` has a non-zero size and a valid alignment.
        let start = unsafe { alloc(layout) };
        if start.is_null() {
            return None;
        }
        // SAFETY: `start` points to at least `size.max(1)` bytes, so advancing
        // by `size` stays within (or exactly one past) the allocation.
        let end = unsafe { start.add(size) };
        let head = Box::new(FreeBlock {
            start,
            size,
            next: None,
        });
        Some(Self {
            head: Some(head),
            start,
            end,
            live: HashMap::new(),
        })
    }

    pub fn new(size: usize) -> Self {
        Self::try_new(size)
            .unwrap_or_else(|| panic!("FreeListAllocator: failed to allocate {size} bytes"))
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
            insert_free_region(&mut self.head, block_start as *mut u8, padding);
        }
        if alloc_end < block_end {
            insert_free_region(&mut self.head, alloc_end as *mut u8, block_end - alloc_end);
        }

        self.live.insert(aligned, (size, align));
        NonNull::new(aligned as *mut u8)
    }

    /// Frees `ptr` only if `(ptr, layout)` matches a live allocation returned
    /// by [`Self::alloc`] exactly (address, size and alignment), and it is
    /// freed once. Anything else is ignored.
    ///
    /// Note: a stale pointer whose address was reused by a later allocation is
    /// indistinguishable from that allocation; the caller must not free twice.
    pub fn dealloc(&mut self, ptr: NonNull<u8>, layout: Layout) {
        let size = layout.size();
        if size == 0 {
            return;
        }
        let start = ptr.as_ptr() as usize;
        match self.live.get(&start) {
            Some(&(live_size, live_align))
                if live_size == size && live_align == layout.align() => {}
            _ => return,
        }
        self.live.remove(&start);
        insert_free_region(&mut self.head, ptr.as_ptr(), size);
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
        let mut cursor = &mut self.head;
        loop {
            match cursor.as_ref() {
                None => return None,
                Some(block) if block.start == start => {
                    let mut block = cursor.take().expect("matched above");
                    let size = block.size;
                    *cursor = block.next.take();
                    return Some(size);
                }
                Some(_) => {
                    cursor = &mut cursor.as_mut().unwrap().next;
                }
            }
        }
    }
}

impl Drop for FreeListAllocator {
    fn drop(&mut self) {
        let layout = backing_layout(self.capacity()).expect("valid backing layout");
        // SAFETY: `start` was allocated with exactly this layout in `new`.
        unsafe { dealloc(self.start, layout) };
    }
}

/// Inserts a free region, keeping the list address-ordered and coalescing
/// with adjacent blocks. Overlapping regions are ignored.
///
/// Iterative on purpose: recursion depth would grow with fragmentation and
/// overflow small worker-thread stacks.
fn insert_free_region(head: &mut Option<Box<FreeBlock>>, start: *mut u8, size: usize) {
    if size == 0 {
        return;
    }
    let start_addr = start as usize;
    let mut cursor = head;
    loop {
        // Inspect first, act second: holding a borrow of `cursor` across
        // `take`/reassignment is what the borrow checker rejects.
        let action = match cursor.as_ref() {
            None => Action::Append,
            Some(block) => {
                let block_start = block.start as usize;
                let block_end = block_start + block.size;
                if start_addr + size < block_start {
                    Action::InsertBefore
                } else if start_addr + size == block_start {
                    Action::MergeFront
                } else if start_addr == block_end {
                    Action::MergeBack
                } else if start_addr > block_end {
                    Action::Continue
                } else {
                    Action::Overlap
                }
            }
        };

        match action {
            Action::Append => {
                *cursor = Some(Box::new(FreeBlock {
                    start,
                    size,
                    next: None,
                }));
                return;
            }
            Action::InsertBefore => {
                let next = cursor.take();
                *cursor = Some(Box::new(FreeBlock { start, size, next }));
                return;
            }
            Action::MergeFront => {
                let block = cursor.as_mut().expect("cursor is some");
                block.start = start;
                block.size += size;
                return;
            }
            Action::MergeBack => {
                let block = cursor.as_mut().expect("cursor is some");
                block.size += size;
                let merge_with_next = match block.next.as_ref() {
                    Some(next) => block.start as usize + block.size == next.start as usize,
                    None => false,
                };
                if merge_with_next {
                    let mut next = block.next.take().expect("checked above");
                    block.size += next.size;
                    block.next = next.next.take();
                }
                return;
            }
            Action::Continue => {
                cursor = &mut cursor.as_mut().expect("cursor is some").next;
            }
            Action::Overlap => return,
        }
    }
}

enum Action {
    Append,
    InsertBefore,
    MergeFront,
    MergeBack,
    Continue,
    Overlap,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rng::Lcg;

    fn align_up(value: usize, align: usize) -> usize {
        (value + align - 1) & !(align - 1)
    }

    #[test]
    fn try_new_reports_failure_instead_of_panicking() {
        assert!(BumpAllocator::try_new(usize::MAX).is_none());
        assert!(FreeListAllocator::try_new(usize::MAX).is_none());
        assert!(BumpAllocator::try_new(0).is_some());
        assert!(FreeListAllocator::try_new(0).is_some());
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
    fn free_list_rejects_wrong_layout_and_middle_frees() {
        let mut free_list = FreeListAllocator::new(128);
        let eight = Layout::from_size_align(8, 8).unwrap();
        let a = free_list.alloc(eight).unwrap();
        let b = free_list.alloc(eight).unwrap();
        assert_eq!(free_list.used(), 16);

        // Oversized, undersized, zero-sized, misaligned and middle frees are
        // all ignored.
        free_list.dealloc(a, Layout::from_size_align(16, 8).unwrap());
        free_list.dealloc(b, Layout::from_size_align(4, 8).unwrap());
        free_list.dealloc(a, Layout::from_size_align(0, 8).unwrap());
        free_list.dealloc(a, Layout::from_size_align(8, 16).unwrap());
        free_list.dealloc(
            NonNull::new(a.as_ptr().wrapping_add(4)).unwrap(),
            Layout::from_size_align(4, 4).unwrap(),
        );
        assert_eq!(free_list.used(), 16);

        free_list.dealloc(a, eight); // real free
        free_list.dealloc(a, eight); // double free
        assert_eq!(free_list.used(), 8);

        // Reusing a's block must not alias the still-live b.
        let c = free_list.alloc(eight).unwrap();
        assert_eq!(c.as_ptr(), a.as_ptr());
        let d = free_list.alloc(eight).unwrap();
        assert_ne!(d.as_ptr(), b.as_ptr());
        assert_eq!(free_list.used(), 24);
    }

    #[test]
    fn free_list_ignores_foreign_pointers() {
        let mut free_list = FreeListAllocator::new(64);
        let layout = Layout::from_size_align(8, 8).unwrap();
        let ptr = free_list.alloc(layout).unwrap();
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
    fn free_list_handles_deep_fragmentation_on_a_small_stack() {
        // 256 KiB stack: recursive insert/remove overflowed here.
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut free_list = FreeListAllocator::new(1 << 20);
                let small = Layout::from_size_align(8, 8).unwrap();
                let big = Layout::from_size_align(64, 8).unwrap();

                let mut blocks = Vec::new();
                for _ in 0..12_000 {
                    blocks.push(free_list.alloc(small).unwrap());
                }
                let big_block = free_list.alloc(big).unwrap();

                // Free every other block: the free list grows to ~6000
                // entries, each insert walking it.
                for (index, block) in blocks.iter().enumerate() {
                    if index % 2 == 0 {
                        free_list.dealloc(*block, small);
                    }
                }
                free_list.dealloc(big_block, big);

                // Only the trailing big block fits: first-fit scans the whole
                // fragmented list and remove_block walks to its tail.
                let reused = free_list.alloc(big).unwrap();
                assert_eq!(reused.as_ptr(), big_block.as_ptr());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn free_list_randomized_high_alignment_matches_model() {
        let capacity = 4096;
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
        let mut rng = Lcg::new(0x00A1_1CE5);

        for _ in 0..6000 {
            let do_alloc = live.is_empty() || rng.below(100) < 55;
            if do_alloc {
                let size = 1 + rng.below(96) as usize;
                let align = 1usize << rng.below(13); // up to 4096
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
                if rng.below(3) == 0 {
                    // Wrong-layout free must be a no-op: the block stays live.
                    free_list.dealloc(
                        NonNull::new(address as *mut u8).unwrap(),
                        Layout::from_size_align(size + 1, align).unwrap(),
                    );
                    let still_live: usize = live.iter().map(|&(_, size, _)| size).sum();
                    assert_eq!(free_list.used(), still_live + size);
                }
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
