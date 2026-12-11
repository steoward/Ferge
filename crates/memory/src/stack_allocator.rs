use std::alloc::{alloc, dealloc, Layout};
use std::ptr::NonNull;

fn backing_layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.max(1), 8).ok()
}

pub struct StackAllocator {
    start: *mut u8,
    end: *mut u8,
    current: *mut u8,
}

impl StackAllocator {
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
            .unwrap_or_else(|| panic!("StackAllocator: failed to allocate {size} bytes"))
    }

    pub fn alloc(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        if layout.size() == 0 {
            // Non-null and aligned is all a zero-sized access requires; do not
            // burn arena space (or padding) for it.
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
        NonNull::new((current + padding) as *mut u8)
    }

    /// Returns an opaque marker for the current stack position. Markers are
    /// single-use tokens: pass the value back to [`Self::free_to_marker`]
    /// unmodified, never an arithmetic derivative of it.
    pub fn get_marker(&self) -> usize {
        self.current as usize
    }

    /// Rewinds to a marker previously returned by [`Self::get_marker`].
    /// Markers outside the arena or ahead of the current position are
    /// ignored; a forged in-range marker can still point into a live
    /// allocation, so treat markers as opaque tokens.
    pub fn free_to_marker(&mut self, marker: usize) {
        if marker >= self.start as usize && marker <= self.current as usize {
            self.current = marker as *mut u8;
        }
    }

    pub fn used(&self) -> usize {
        (self.current as usize) - (self.start as usize)
    }

    pub fn capacity(&self) -> usize {
        (self.end as usize) - (self.start as usize)
    }
}

impl Drop for StackAllocator {
    fn drop(&mut self) {
        let layout = backing_layout(self.capacity()).expect("valid backing layout");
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
    fn try_new_reports_failure_instead_of_panicking() {
        assert!(StackAllocator::try_new(usize::MAX).is_none());
        assert!(StackAllocator::try_new(0).is_some());
    }

    #[test]
    fn marker_roundtrip_restores_allocation() {
        let mut stack = StackAllocator::new(128);
        let m0 = stack.get_marker();
        let a = stack.alloc(Layout::from_size_align(5, 1).unwrap()).unwrap();
        let m1 = stack.get_marker();
        let b = stack.alloc(Layout::from_size_align(8, 16).unwrap()).unwrap();
        assert_eq!(b.as_ptr() as usize % 16, 0);
        let m2 = stack.get_marker();
        let c = stack.alloc(Layout::from_size_align(4, 4).unwrap()).unwrap();

        stack.free_to_marker(m2);
        let c2 = stack.alloc(Layout::from_size_align(4, 4).unwrap()).unwrap();
        assert_eq!(c, c2);
        stack.free_to_marker(m1);
        let b2 = stack.alloc(Layout::from_size_align(8, 16).unwrap()).unwrap();
        assert_eq!(b, b2);
        stack.free_to_marker(m0);
        assert_eq!(stack.used(), 0);
        let _ = a;
    }

    #[test]
    fn invalid_markers_are_ignored() {
        let mut stack = StackAllocator::new(64);
        stack.alloc(Layout::from_size_align(8, 8).unwrap()).unwrap();
        let used = stack.used();

        stack.free_to_marker(usize::MAX);
        assert_eq!(stack.used(), used);
        stack.free_to_marker(0); // below the arena
        assert_eq!(stack.used(), used);
        let current = stack.get_marker();
        stack.free_to_marker(current + 1); // ahead of current position
        assert_eq!(stack.used(), used);
    }

    #[test]
    fn exact_fit_then_exhaustion() {
        let mut stack = StackAllocator::new(64);
        stack.alloc(Layout::from_size_align(64, 8).unwrap()).unwrap();
        assert!(stack
            .alloc(Layout::from_size_align(1, 1).unwrap())
            .is_none());
        stack.free_to_marker(stack.get_marker() - 64);
        assert_eq!(stack.used(), 0);
        stack.alloc(Layout::from_size_align(64, 8).unwrap()).unwrap();
    }

    #[test]
    fn zero_sized_allocation_is_free() {
        let mut stack = StackAllocator::new(8);
        stack.alloc(Layout::from_size_align(8, 1).unwrap()).unwrap();
        let zero = stack.alloc(Layout::from_size_align(0, 16).unwrap()).unwrap();
        assert_eq!(zero.as_ptr() as usize % 16, 0);
        assert_eq!(stack.used(), 8);
    }

    #[test]
    fn zero_capacity_is_safe() {
        let mut stack = StackAllocator::new(0);
        assert_eq!(stack.capacity(), 0);
        assert!(stack.alloc(Layout::from_size_align(1, 1).unwrap()).is_none());
        let zero = stack.alloc(Layout::from_size_align(0, 8).unwrap()).unwrap();
        assert_eq!(zero.as_ptr() as usize % 8, 0);
    }

    #[test]
    fn zero_sized_allocations_do_not_move_the_marker() {
        let mut stack = StackAllocator::new(16);
        let marker = stack.get_marker();
        let zero = stack.alloc(Layout::from_size_align(0, 64).unwrap()).unwrap();
        assert_eq!(zero.as_ptr() as usize % 64, 0);
        assert_eq!(stack.get_marker(), marker);
        assert_eq!(stack.used(), 0);
    }

    #[test]
    fn forged_in_range_markers_cannot_escape_the_arena() {
        let mut stack = StackAllocator::new(64);
        stack
            .alloc(Layout::from_size_align(16, 8).unwrap())
            .unwrap();
        let before = stack.used();
        // Markers are documented as opaque tokens; even an arithmetic
        // derivative may only rewind, never advance.
        stack.free_to_marker(stack.get_marker().wrapping_sub(4));
        assert!(stack.used() <= before);

        // Every later allocation stays inside the arena and aligned.
        for align in [1usize, 2, 4, 8, 16, 32] {
            if let Some(ptr) = stack.alloc(Layout::from_size_align(8, align).unwrap()) {
                let address = ptr.as_ptr() as usize;
                assert!(address >= stack.start as usize);
                assert!(address + 8 <= stack.end as usize);
                assert_eq!(address % align, 0);
            }
        }
        assert!(stack.used() <= stack.capacity());
    }

    #[test]
    fn randomized_matches_model() {
        let capacity = 512;
        let mut stack = StackAllocator::new(capacity);
        let base = stack
            .alloc(Layout::from_size_align(1, 8).unwrap())
            .unwrap()
            .as_ptr() as usize;
        let mut model = base + 1;
        let mut markers = vec![base, model];
        let mut rng = Lcg::new(0x574C);

        for _ in 0..1000 {
            if rng.below(100) < 60 {
                let size = rng.below(65) as usize;
                let align = 1usize << rng.below(7);
                let layout = Layout::from_size_align(size, align).unwrap();
                let got = stack.alloc(layout);
                if size == 0 {
                    let ptr = got.expect("zero-sized allocations always succeed");
                    assert_eq!(ptr.as_ptr() as usize % align, 0);
                } else {
                    let expected = align_up(model, align);
                    if expected + size <= base + capacity {
                        let ptr = got.expect("allocation should fit");
                        assert_eq!(ptr.as_ptr() as usize, expected);
                        model = expected + size;
                        markers.push(model);
                    } else {
                        assert!(got.is_none());
                    }
                }
            } else {
                let index = rng.below(markers.len() as u32) as usize;
                let marker = markers[index];
                stack.free_to_marker(marker);
                markers.truncate(index + 1);
                model = marker;
            }
            assert_eq!(stack.used(), model - base);
            assert_eq!(stack.get_marker(), model);
        }
    }
}
