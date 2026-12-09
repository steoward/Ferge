pub mod pool;
pub mod allocator;
pub mod stack_allocator;

pub use pool::{Pool, PoolHandle};
pub use allocator::{BumpAllocator, FreeListAllocator};
pub use stack_allocator::StackAllocator;

/// Small deterministic pseudo-random generator shared by the unit tests.
/// A plain 64-bit LCG (Knuth's MMIX constants) keeps the tests dependency-free
/// and reproducible across platforms.
#[cfg(test)]
pub(crate) mod test_rng {
    pub struct Lcg(u64);

    impl Lcg {
        pub fn new(seed: u64) -> Self {
            Self(seed)
        }

        pub fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as u32
        }

        pub fn below(&mut self, bound: u32) -> u32 {
            if bound == 0 {
                0
            } else {
                self.next_u32() % bound
            }
        }
    }
}
