//! # Ferge
//!
//! `ferge` is the facade crate of the Ferge engine. Every subsystem lives in
//! its own `ow-*` crate under `crates/`; this crate re-exports them under short
//! module names so a game only has to depend on `ferge`.
//!
//! Doc examples here import through the facade (`ferge::core`, `ferge::math`,
//! ...) rather than the underlying `ow_*` crates. Doctests are compiled as
//! separate crates against the facade, so naming an implementation crate that
//! is not in the doctest's extern set fails with `E0463: can't find crate`.
//!
//! ## Quick start
//!
//! ```
//! use ferge::core::{Engine, EngineConfig};
//!
//! let engine = Engine::new(EngineConfig::default());
//! assert!(engine.initialize());
//!
//! engine.update(1.0 / 60.0);
//! assert_eq!(engine.get_frame_count(), 1);
//! assert_eq!(engine.get_delta_time(), 1.0 / 60.0);
//!
//! engine.shutdown();
//! assert!(!engine.is_running());
//! ```
//!
//! ## Math
//!
//! ```
//! use ferge::math::{Quat, Transform, Vec3};
//!
//! let transform = Transform::new(Vec3::new(1.0, 2.0, 3.0), Quat::IDENTITY, Vec3::ONE);
//! let point = transform.to_mat4().transform_point(Vec3::ZERO);
//!
//! assert_eq!(point, Vec3::new(1.0, 2.0, 3.0));
//! ```

/// Core runtime: engine loop, events, scenes and resources.
pub mod core {
    pub use ow_core::*;
}

/// Linear algebra: vectors, matrices, quaternions and transforms.
pub mod math {
    pub use ow_math::*;
}

/// Allocators and memory utilities.
pub mod memory {
    pub use ow_memory::*;
}

/// Keyboard, mouse and gamepad input.
pub mod input {
    pub use ow_input::*;
}

/// Rendering: meshes, cameras, lights and the software rasterizer.
pub mod render {
    pub use ow_render::*;
}

/// Collision detection and rigid-body simulation.
pub mod physics {
    pub use ow_physics::*;
}

/// Audio playback, mixing and spatialization.
pub mod audio {
    pub use ow_audio::*;
}

/// Entity-component-system world and component storage.
pub mod ecs {
    pub use ow_ecs::*;
}

/// Gameplay systems: characters, vehicles, weapons, AI, quests and scripting.
pub mod gameplay {
    pub use ow_gameplay::*;
}

/// Asset loading and formats (GLB, RSC7, textures, animation clips).
pub mod asset {
    pub use ow_asset::*;
}

/// Animation: skeletons, skinning, blending, IK and retargeting.
pub mod animation {
    pub use ow_animation::*;
}

/// Platform abstraction: windowing, timing and OS services.
pub mod platform {
    pub use ow_platform::*;
}
