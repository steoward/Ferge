pub mod body;
pub mod collider;
pub mod world;
pub mod raycast;
pub mod gjk;
pub mod broadphase;
pub mod cloth;
pub mod heightfield;
pub mod joint;

pub use body::{RigidBody, BodyType, BodyShape};
pub use cloth::{Cloth, ClothConfig, ClothParticle, DistanceConstraint, Rope};
pub use collider::{Collider, ColliderShape, AABB, Sphere, Capsule, Box};
pub use heightfield::{Heightfield, HeightfieldContact};
pub use joint::{
    Joint, JointKind, Ragdoll, RagdollBone, RagdollConfig, NO_PARENT, MAX_JOINT_CORRECTION,
    MAX_JOINT_IMPULSE,
};
pub use world::{PhysicsWorld, PhysicsConfig, Contact, CollisionEvent};
pub use raycast::{Ray, RaycastHit, RaycastResult};
pub use gjk::{
    collide, gjk, gjk_distance, gjk_intersects, epa_penetration, Contact as NarrowphaseContact,
    SphereSupport, BoxSupport, CapsuleSupport, PointSupport, ConvexHull, SupportGeometry,
    SupportPoint, GjkResult,
};
pub use broadphase::{SpatialHash, Aabb, QueryStats, brute_force_pairs};

/// Test-only allocation probe shared by every physics test module.
///
/// Rust allows exactly one `#[global_allocator]` per binary, so it lives here
/// instead of inside one module's tests. Counting is per thread and off until a
/// test enables it, so other tests running in parallel are unaffected.
#[cfg(test)]
pub(crate) mod test_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    struct CountingAllocator;

    thread_local! {
        static ALLOCATION_COUNT: Cell<usize> = const { Cell::new(0) };
        static COUNT_ALLOCATIONS: Cell<bool> = const { Cell::new(false) };
    }

    fn note_allocation() {
        let _ = COUNT_ALLOCATIONS.try_with(|counting| {
            if counting.get() {
                let _ = ALLOCATION_COUNT.try_with(|count| count.set(count.get() + 1));
            }
        });
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc(layout)
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_allocation();
            System.alloc_zeroed(layout)
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_allocation();
            System.realloc(pointer, layout, new_size)
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            System.dealloc(pointer, layout);
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountingAllocator = CountingAllocator;

    /// Runs `work` and returns its value with the number of heap allocations
    /// it made on this thread.
    pub(crate) fn measure_allocations<T>(work: impl FnOnce() -> T) -> (T, usize) {
        ALLOCATION_COUNT.with(|count| count.set(0));
        COUNT_ALLOCATIONS.with(|counting| counting.set(true));
        let value = work();
        COUNT_ALLOCATIONS.with(|counting| counting.set(false));
        let count = ALLOCATION_COUNT.with(Cell::get);
        (value, count)
    }
}
