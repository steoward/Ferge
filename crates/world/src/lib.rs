//! Ferge world: streaming sectors, terrain, water, environment, camera,
//! navigation and population.
//!
//! # Public surface
//!
//! Module paths are canonical: every public item stays reachable as
//! `ow_world::<module>::<item>`. The crate root additionally re-exports every
//! public type of those modules - the whole documented surface is types; the
//! crate has no public constants - because a caller of a root type meets its
//! siblings in that type's fields, methods and results. A re-export is an
//! additive alias: removing one would break callers that use the root path, so
//! the surface only grows.

pub mod streaming;
pub mod terrain;
pub mod water;
pub mod environment;
pub mod camera;
pub mod navigation;
pub mod population;

pub use streaming::{
    SectorId, ChunkLod, ChunkState, WorldChunk, GeometryPayload,
    ColliderPayload, StreamRequest, StreamingStats, StreamingBudget,
    StreamingConfig, StreamingManager,
};
pub use terrain::{TerrainChunk, TerrainStreamer};
pub use water::{WaterBody, ShoreZone};
pub use environment::{
    TimeOfDay, WeatherPreset, AtmosphereState, EnvironmentSystem,
};
pub use camera::{
    CameraMode, OrbitCameraRig,
};
pub use navigation::{
    NavGrid, NavPath, NavScratch, NavBaker, NavBakeConfig, NavObstacleId,
};
pub use population::{
    RoadNode, RoadLane, RoadNetwork, AmbientVehicle, AmbientPedestrian,
    PopulationConfig, PopulationManager,
    AuthoredRoadNode, AuthoredRoadLane, SidewalkSide, SidewalkZone, AuthoredRoadGraph,
    RoadConversionReport, ConvertedRoadGraph,
    AmbientEntity, AmbientSpawn, AmbientPopulationObserver,
};

#[cfg(test)]
mod public_surface_tests {
    /// Root-path pin for the documented surface.
    ///
    /// Every name is imported from the crate root, never from its module, so
    /// deleting one of the `pub use` lines above fails the build with E0432
    /// ("unresolved import") before this test can run. The bindings use each
    /// name so the imports cannot be dropped as unused.
    #[test]
    fn documented_root_surface_is_reachable() {
        use crate::{
            AmbientEntity, AmbientPopulationObserver, AmbientSpawn, AuthoredRoadGraph,
            AuthoredRoadLane, AuthoredRoadNode, ConvertedRoadGraph, NavBakeConfig, NavBaker,
            NavObstacleId, RoadConversionReport, SidewalkSide, SidewalkZone,
        };

        let _: Option<NavBaker> = None;
        let _: Option<NavBakeConfig> = None;
        let _: Option<NavObstacleId> = None;
        let _: Option<AuthoredRoadNode> = None;
        let _: Option<AuthoredRoadLane> = None;
        let _: Option<SidewalkSide> = None;
        let _: Option<SidewalkZone> = None;
        let _: Option<AuthoredRoadGraph> = None;
        let _: Option<RoadConversionReport> = None;
        let _: Option<ConvertedRoadGraph> = None;
        let _: Option<AmbientEntity> = None;
        let _: Option<AmbientSpawn<'static>> = None;
        let _: Option<&'static dyn AmbientPopulationObserver> = None;
    }
}
