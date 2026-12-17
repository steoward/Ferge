//! Prologue — Ludendorff 2004.
//!
//! A standalone, clean-room re-creation of a bank-heist mission built on the
//! Ferge engine. The crate is deliberately split into a library (everything that
//! can run without a GL context — level data, mission state machine, collision,
//! weapons, vehicle sim) and a thin binary that owns the window and render loop.
//!
//! Asset policy: the level is procedural by default. Local, user-owned GTA V
//! derived meshes and textures are picked up at runtime when they exist under
//! `assets/local` (gitignored) and are never committed; the mission script never
//! branches on which source produced the geometry.

#![allow(dead_code)]

pub mod activities;
pub mod actors;
pub mod ambient;
pub mod assets;
pub mod audio;
pub mod camera;
pub mod collision;
pub mod free_roam;
pub mod fx;
pub mod geom;
pub mod gta_rig;
pub mod handling;
pub mod hud;
pub mod input;
pub mod interiors;
pub mod level;
pub mod level_data;
pub mod menu;
pub mod mission;
pub mod missions;
pub mod navigator;
pub mod netplay;
pub mod render;
pub mod skinned;
pub mod ui;
pub mod vehicles;
pub mod wanted;
pub mod weapons;
pub mod world_stream;

#[cfg(windows)]
pub mod app;
pub mod smoke;

/// Fixed simulation step. Every system assumes this timestep.
pub const FIXED_DT: f32 = 1.0 / 60.0;

/// Version string shown in the title bar and the startup banner.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_dt_is_the_60hz_step() {
        assert_eq!(FIXED_DT, 1.0 / 60.0);
        assert!(FIXED_DT.is_finite() && FIXED_DT > 0.0);
    }

    #[test]
    fn version_matches_the_package_manifest() {
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert!(!VERSION.is_empty());
    }

    #[test]
    fn the_smoke_stage_contract_is_the_canonical_order() {
        let expected = smoke::SmokeReport::EXPECTED;
        assert_eq!(expected.len(), 11);
        assert_eq!(expected[0], mission::Stage::ColdOpen);
        assert_eq!(expected[expected.len() - 1], mission::Stage::Passed);
        assert!(!expected.contains(&mission::Stage::Failed));
    }
}
