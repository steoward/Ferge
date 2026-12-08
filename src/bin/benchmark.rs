use std::time::Instant;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use ow_math::{Mat4, Quat, Transform, Vec3};
use ow_memory::pool::Pool;
use ow_ecs::world::World;
use ow_ecs::entity::EntityId;
use ow_ecs::component::{Position, Velocity, Health};
use ow_ecs::system::{System, SystemStage};
use ow_physics::gjk::{collide, gjk, BoxSupport, ConvexHull, GjkResult, SphereSupport};
use ow_physics::broadphase::{SpatialHash, Aabb};
use ow_gameplay::handling::{FourWheelVehicle, HandlingConfig};
use ow_gameplay::script::{ScriptManager, ScriptYield};
use ow_world::streaming::{SectorId, StreamingBudget, StreamingConfig, StreamingManager, WorldChunk};
use ow_net::{
    plan_packets, EntityKind, EntityState, InterestConfig, LinkConfig, Loopback, ReliableChannelConfig,
    ReplicationConfig, Snapshot,
};
use ow_world::environment::EnvironmentSystem;
use ow_world::camera::OrbitCameraRig;
use ow_asset::rpf::{RpfArchive, create_synthetic_rpf};
use ow_asset::rsc7::{create_synthetic_rsc7_drawable, Rsc7Drawable};
use ow_render::mesh::Vertex;
use ow_render::rasterizer::{FrameBuffer, Rasterizer, ShadingModel};
use ow_render::texture_streamer::{TextureStreamer, StreamableTexture, TextureId, TextureFormat};
use ow_render::camera::Camera as DeferredCamera;
use ow_render::light::{Light as DeferredLight, LightType as DeferredLightType};
use ow_render::material::Material as DeferredMaterial;
use ow_render::mesh::Mesh as DeferredMesh;
use ow_render::pass::{
    GeometryPass, LightingPass, PostProcessEffect, PostProcessPass, RenderPass, ShadowPass,
};
use ow_render::renderer::{
    RenderConfig as DeferredConfig, RenderObject, Renderer as DeferredRenderer,
};

struct PositionIntegrator;
impl System for PositionIntegrator {
    fn stage(&self) -> SystemStage {
        SystemStage::Update
    }
    fn run(&self, world: &mut World, dt: f32) {
        let count = world.entity_count() as u64;
        for i in 0..count {
            let id = EntityId { id: i, generation: 0 };
            if let Some(entity) = world.get_entity(id) {
                entity.with_component_mut::<Position, _>(|p| {
                    p.0 += Vec3::new(1.0, 0.0, 2.0) * dt;
                });
            }
        }
    }
}

fn bench_section(name: &str) {
    println!("\n============================================================");
    println!("  BENCHMARK: {}", name);
    println!("============================================================");
}

fn print_result(label: &str, ops: usize, elapsed_secs: f64) {
    let ops_per_sec = ops as f64 / elapsed_secs;
    let us_per_op = (elapsed_secs * 1_000_000.0) / ops as f64;
    println!(
        "  {:<35} : {:>8.2} ms | {:>12.0} ops/sec | {:>7.2} ns/op",
        label,
        elapsed_secs * 1000.0,
        ops_per_sec,
        us_per_op * 1000.0
    );
}

fn main() {
    println!("ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬ÃƒÂ¢Ã¢â€šÂ¬Ã‚Â");
    println!("ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¹Ã…â€œ               Ferge Engine BENCHMARK SUITE               ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¹Ã…â€œ");
    println!("ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¹Ã…â€œ          High-Performance Subsystem Auditing             ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¹Ã…â€œ");
    println!("ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚ÂÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â");
    println!("Build Profile: Release (opt-level=3, LTO=true, codegen-units=1)");
    println!("Hardware Target: x86_64 Native");

    // Optional section filter: `benchmark physics` runs only matching suites.
    let only = std::env::args().nth(1).map(|s| s.to_ascii_lowercase());
    let want = |name: &str| match &only {
        None => true,
        Some(filter) => name.contains(filter.as_str()) || filter.contains(name),
    };

    if want("math") { bench_math(); }
    if want("memory") { bench_memory(); }
    if want("ecs") { bench_ecs(); }
    if want("physics") { bench_physics(); }
    if want("vehicles") { bench_vehicles(); }
    if want("streaming") { bench_streaming(); }
    if want("atmosphere") { bench_atmosphere(); }
    if want("scripts") { bench_scripts(); }
    if want("jobs") { bench_jobs(); }
    if want("net") { bench_net(); }
    if want("transport") { bench_transport(); }
    let mut deferred_cpu_ms = 0.0;
    if want("deferred") { deferred_cpu_ms = bench_deferred(); }
    if want("gpu") || want("deferred") { bench_deferred_gpu(deferred_cpu_ms); }
    if want("audio") { bench_audio(); }
    if want("navigation") { bench_navigation(); }
    if want("texture") { bench_texture_streaming(); }
    if want("rsc7") { bench_rsc7(); }
    if want("rasterizer") { bench_rasterizer(); }

    println!("\nAll benchmark suites completed successfully.\n");
}

fn bench_math() {
    bench_section("Linear Algebra & SIMD Math (ow-math)");

    // 1. Vector3 Dot & Cross
    let n = 2_000_000;
    let v1 = Vec3::new(1.5, 2.5, 3.5);
    let v2 = Vec3::new(4.5, 5.5, 6.5);
    let mut sum = 0.0f32;
    let t0 = Instant::now();
    for i in 0..n {
        let factor = i as f32 * 0.0001;
        let v = v1 * factor;
        sum += v.dot(&v2) + v.cross(v2).length();
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Vec3 dot + cross + norm", n, el);
    assert!(sum != 0.0);

    // 2. Quaternion Slerp
    let q1 = Quat::IDENTITY;
    let q2 = Quat::from_axis_angle(Vec3::UP, std::f32::consts::PI * 0.5);
    let t0 = Instant::now();
    let mut q_res = Quat::IDENTITY;
    for i in 0..n {
        let t = (i % 1000) as f32 / 1000.0;
        q_res = q1.slerp(&q2, t);
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Quaternion slerp interpolation", n, el);
    assert!(q_res.w != 0.0);

    // 3. Mat4 Multiplication & Inversion / Composition
    let m_ops = 1_000_000;
    let m1 = Mat4::perspective(1.0, 1.77, 0.1, 1000.0);
    let m2 = Mat4::look_at(Vec3::new(0.0, 5.0, 10.0), Vec3::ZERO, Vec3::UP);
    let t0 = Instant::now();
    let mut m_acc = m1;
    for _ in 0..m_ops {
        m_acc = std::hint::black_box(m_acc * m2);
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Mat4 4x4 matrix multiplication", m_ops, el);
    assert!(m_acc.m[0] != 0.0);

    // 4. Transform Composition (Local -> Model Space)
    let t_ops = 1_000_000;
    let tr1 = Transform::new(Vec3::new(10.0, 2.0, -5.0), q2, Vec3::new(2.0, 2.0, 2.0));
    let tr2 = Transform::new(Vec3::new(0.0, 1.5, 0.0), q1, Vec3::ONE);
    let t0 = Instant::now();
    let mut tr_res = tr1;
    for _ in 0..t_ops {
        tr_res = std::hint::black_box(tr_res * tr2);
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Transform hierarchy composition", t_ops, el);
    assert!(tr_res.position.x != 0.0);
}

fn bench_memory() {
    bench_section("Generational Memory Pool (ow-memory)");

    let n = 1_000_000;
    let mut pool: Pool<[f32; 8]> = Pool::new();

    let t0 = Instant::now();
    let mut handles = Vec::with_capacity(n);
    for i in 0..n {
        let val = [i as f32; 8];
        handles.push(pool.insert(val));
    }
    let el_insert = t0.elapsed().as_secs_f64();
    print_result("Pool::insert (generational handle)", n, el_insert);

    let t0 = Instant::now();
    let mut read_sum = 0.0f32;
    for h in &handles {
        if let Some(item) = pool.get(*h) {
            read_sum += item[0];
        }
    }
    let el_get = t0.elapsed().as_secs_f64();
    print_result("Pool::get (generational lookup)", n, el_get);
    assert!(read_sum != 0.0);

    let t0 = Instant::now();
    for h in handles {
        pool.remove(h);
    }
    let el_remove = t0.elapsed().as_secs_f64();
    print_result("Pool::remove (slot recycling)", n, el_remove);
}

fn bench_ecs() {
    bench_section("Data-Oriented ECS System Scheduling (ow-ecs)");

    let entity_counts = [5_000, 20_000];

    for &count in &entity_counts {
        let mut world = World::new();
        world.add_system(PositionIntegrator);

        for i in 0..count {
            let e = world.create_entity();
            let entity = world.get_entity(e).unwrap();
            entity.add_component(Position(Vec3::new(i as f32, 0.0, 0.0)));
            entity.add_component(Velocity(Vec3::new(1.0, 0.0, 2.0)));
            entity.add_component(Health::new(100.0));
        }

        // Measure system stage execution over 50 simulation frames
        let frames = 50;
        let t0 = Instant::now();
        for _ in 0..frames {
            world.run_systems(SystemStage::Update, 1.0 / 60.0);
        }
        let el = t0.elapsed().as_secs_f64();
        let frame_ms = (el / frames as f64) * 1000.0;
        let fps = frames as f64 / el;
        println!(
            "  ECS {:>6} entities {:>2} frames : {:>6.2} ms/frame | {:>7.0} FPS",
            count, frames, frame_ms, fps
        );
    }
}

fn bench_physics() {
    bench_section("Collision Broadphase & Narrowphase (ow-physics)");

    // 1. GJK / EPA Narrowphase, spheres and boxes measured separately.
    let n = 50_000;
    let s1 = SphereSupport::new(Vec3::ZERO, 1.0);
    let s2 = SphereSupport::new(Vec3::new(1.5, 0.0, 0.0), 1.0);
    let b1 = BoxSupport::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0));
    let b2 = BoxSupport::new(Vec3::new(1.8, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0));

    let mut hits = 0;
    let t0 = Instant::now();
    for _ in 0..n {
        if matches!(gjk(&s1, &s2).0, GjkResult::Intersecting) { hits += 1; }
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("GJK sphere-sphere (no EPA)", n, el);

    let t0 = Instant::now();
    for _ in 0..n {
        if matches!(gjk(&b1, &b2).0, GjkResult::Intersecting) { hits += 1; }
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("GJK box-box (no EPA)", n, el);

    let t0 = Instant::now();
    for _ in 0..n {
        if collide(&s1, &s2).is_some() { hits += 1; }
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Narrowphase sphere-sphere (analytic)", n, el);

    let t0 = Instant::now();
    for _ in 0..n {
        if collide(&b1, &b2).is_some() { hits += 1; }
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Narrowphase box-box (analytic)", n, el);

    // The generic path still matters for hulls and custom shapes.
    let h1 = ConvexHull::unit_cube(Vec3::ZERO, 1.0);
    let h2 = ConvexHull::unit_cube(Vec3::new(1.2, 0.3, 0.1), 1.0);
    let hull_n = 10_000;
    let t0 = Instant::now();
    for _ in 0..hull_n {
        if collide(&h1, &h2).is_some() { hits += 1; }
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("GJK/EPA hull-hull contact", hull_n, el);
    assert!(hits > 0);

    // 2. SpatialHash Broadphase
    let mut grid = SpatialHash::new(20.0);
    let mut aabbs = HashMap::new();
    let bodies = 2_000;
    let t0 = Instant::now();
    for i in 0..bodies {
        let x = (i % 45) as f32 * 12.0;
        let z = (i / 45) as f32 * 12.0;
        let aabb = Aabb::new(Vec3::new(x, 0.0, z), Vec3::new(x + 5.0, 2.0, z + 5.0));
        aabbs.insert(i as u32, aabb);
        grid.insert(i as u32, aabb);
    }
    let el_insert = t0.elapsed().as_secs_f64();
    print_result("SpatialHash insert 2k bodies", bodies, el_insert);

    let t0 = Instant::now();
    let pairs = grid.candidate_pairs(&aabbs);
    let el_pairs = t0.elapsed().as_secs_f64();
    println!(
        "  SpatialHash candidate pairs found ({:>5} pairs): {:>6.2} ms",
        pairs.len(),
        el_pairs * 1000.0
    );
}

fn bench_vehicles() {
    bench_section("4-Wheel Raycast Vehicle Simulation (ow-gameplay)");

    let vehicle_counts = [50, 200, 500];

    for &count in &vehicle_counts {
        let mut vehicles = Vec::with_capacity(count);
        for _ in 0..count {
            let mut v = FourWheelVehicle::new(HandlingConfig::default());
            v.set_inputs(1.0, 0.0, false, 0.2);
            vehicles.push(v);
        }

        let frames = 60;
        let t0 = Instant::now();
        for _ in 0..frames {
            for v in &mut vehicles {
                v.update(1.0 / 60.0, 0.0);
            }
        }
        let el = t0.elapsed().as_secs_f64();
        let total_updates = count * frames;
        let frame_time_us = (el * 1_000_000.0) / frames as f64;
        let us_per_vehicle = (el * 1_000_000.0) / total_updates as f64;
        println!(
            "  {:>4} simultaneous 4-wheel vehicles : {:>6.2} ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Âµs/frame | {:>5.2} ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Âµs/veh/step | {:>6.0} FPS headroom",
            count, frame_time_us, us_per_vehicle, 1_000_000.0 / frame_time_us
        );
    }
}

fn bench_streaming() {
    bench_section("Spatial World Streaming & Predictive Cache (ow-world)");

    let config = StreamingConfig {
        sector_size: 100.0,
        ..Default::default()
    };
    let budget = StreamingBudget {
        max_memory_bytes: 256 * 1024 * 1024,
        current_memory_bytes: 0,
        max_loading_per_frame: 16,
    };

    let mut manager = StreamingManager::new(config, budget);

    // Register a 40x40 world grid (1,600 sectors = 16 kmÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â²)
    for x in -20..20 {
        for z in -20..20 {
            let id = SectorId::new(x, z);
            let chunk = WorldChunk::new(id, 100.0, -50.0, 300.0, 512 * 1024);
            manager.register_chunk(chunk);
        }
    }

    let iterations = 1_000;
    let t0 = Instant::now();
    for frame in 0..iterations {
        let t = frame as f32 * 0.1;
        let player_pos = Vec3::new(t * 10.0, 0.0, (t * 0.5).sin() * 500.0);
        let velocity = Vec3::new(40.0, 0.0, 10.0); // 150 km/h driving
        manager.update(player_pos, velocity, frame as u64);
    }
    let el = t0.elapsed().as_secs_f64();
    let us_per_stream_eval = (el * 1_000_000.0) / iterations as f64;
    println!(
        "  1,600 sector grid streaming updates : {:>6.2} ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Âµs/update | {:>6.0} updates/sec (active: {})",
        us_per_stream_eval,
        iterations as f64 / el,
        manager.active_chunk_count()
    );
}

fn bench_atmosphere() {
    bench_section("Atmosphere, Celestial Orbits & Camera (ow-world)");

    let mut env = EnvironmentSystem::new();
    let n = 200_000;
    let t0 = Instant::now();
    for _ in 0..n {
        env.update(1.0 / 60.0);
        let _atmo = env.evaluate_atmosphere();
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Atmosphere & 24h orbit evaluation", n, el);

    let mut cam = OrbitCameraRig::new();
    let t0 = Instant::now();
    for _ in 0..n {
        cam.update(1.0 / 60.0, Vec3::new(10.0, 0.0, 5.0), Vec3::new(0.0, 0.0, 20.0), &[]);
        let _view = cam.compute_view_matrix();
    }
    let el_cam = t0.elapsed().as_secs_f64();
    print_result("OrbitCameraRig update + view matrix", n, el_cam);
}

fn bench_scripts() {
    bench_section("Cooperative Script Fiber Scheduler (ow-gameplay)");

    let mut script_mgr = ScriptManager::new();
    let fibers_count = 1_000;

    for i in 0..fibers_count {
        let mut count = 0;
        script_mgr.spawn_fiber(format!("Fiber_{}", i), move |_ctx| {
            count += 1;
            if count % 2 == 0 {
                ScriptYield::WaitFrames(1)
            } else {
                ScriptYield::Yield
            }
        });
    }

    let frames = 200;
    let t0 = Instant::now();
    for _ in 0..frames {
        script_mgr.update(1.0 / 60.0);
    }
    let el = t0.elapsed().as_secs_f64();
    let total_ticks = fibers_count * frames;
    let us_per_tick = (el * 1_000_000.0) / total_ticks as f64;
    println!(
        "  {:>4} concurrent script fibers : {:>6.2} ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Âµs/frame | {:>5.2} ns/fiber/tick | {:>6.0} FPS headroom",
        fibers_count,
        (el * 1_000_000.0) / frames as f64,
        us_per_tick * 1000.0,
        frames as f64 / el
    );
}

fn bench_jobs() {
    bench_section("Job System & Parallel For (ow-platform)");

    // Enough mixing rounds that the work is compute-bound, not atomic-bound.
    fn mix(mut x: u64) -> u64 {
        for _ in 0..4 {
            x ^= x >> 33;
            x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
            x ^= x >> 29;
            x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        }
        x
    }

    const WORK: usize = 20_000_000;
    const CHUNKS: usize = 20_000;
    const PER: usize = WORK / CHUNKS;

    let t0 = Instant::now();
    let mut sequential = 0u64;
    for i in 0..WORK {
        sequential = sequential.wrapping_add(mix(i as u64));
    }
    let seq = t0.elapsed().as_secs_f64();
    print_result("Sequential integer mixing", WORK, seq);

    let pool = ow_platform::ThreadPool::with_available_parallelism();
    let total = Arc::new(AtomicU64::new(0));
    let acc = Arc::clone(&total);
    let t0 = Instant::now();
    pool.parallel_for(CHUNKS, move |chunk| {
        let mut local = 0u64;
        for i in chunk * PER..(chunk + 1) * PER {
            local = local.wrapping_add(mix(i as u64));
        }
        acc.fetch_add(local, Ordering::Relaxed);
    });
    let par = t0.elapsed().as_secs_f64();
    print_result("parallel_for integer mixing", WORK, par);
    println!(
        "  {} workers                       : {:>6.2}x speedup",
        pool.worker_count(),
        seq / par.max(1e-9)
    );
    assert_eq!(sequential, total.load(Ordering::Relaxed));
}

fn bench_net() {
    bench_section("Entity Snapshot Replication (ow-net)");

    const ENTITIES: u32 = 2_000;
    let mut known = Snapshot::new(0);
    let mut current = Snapshot::new(1);
    for id in 0..ENTITIES {
        current.insert(
            id,
            EntityState {
                kind: if id % 3 == 0 { EntityKind::Vehicle } else { EntityKind::Ped },
                model: id % 97,
                position: Vec3::new(
                    (id % 50) as f32 * 4.0,
                    0.0,
                    (id / 50) as f32 * 4.0,
                ),
                velocity: Vec3::new(1.0, 0.0, 0.5),
                heading: id as f32 * 0.01,
                health: 100,
                ..EntityState::default()
            },
        );
    }
    let config = ReplicationConfig {
        interest: InterestConfig {
            radius: 1_000.0,
            max_entities: ENTITIES as usize,
        },
        max_entities_per_packet: 64,
    };

    let t0 = Instant::now();
    let initial = plan_packets(&known, &current, Vec3::ZERO, &config);
    let initial_time = t0.elapsed().as_secs_f64();
    for packet in &initial.packets {
        known.apply_delta(packet).unwrap();
    }
    assert_eq!(known.len(), ENTITIES as usize);
    println!(
        "  Initial sync {:>4} entities    : {:>8.3} ms | {:>3} packets | {:>7.1} KB",
        ENTITIES,
        initial_time * 1000.0,
        initial.packets.len(),
        initial.bytes as f64 / 1024.0
    );

    // Steady state: every entity moved and half of them changed health.
    let mut next = known.clone();
    next.tick = 2;
    for id in 0..ENTITIES {
        if let Some(state) = next.entities.get_mut(&id) {
            state.position += Vec3::new(0.1, 0.0, 0.0);
            if id % 2 == 0 {
                state.health = 80;
            }
        }
    }
    let t0 = Instant::now();
    let steady = plan_packets(&known, &next, Vec3::ZERO, &config);
    let steady_time = t0.elapsed().as_secs_f64();
    for packet in &steady.packets {
        known.apply_delta(packet).unwrap();
    }
    println!(
        "  Steady delta {:>4} entities  : {:>8.3} ms | {:>3} packets | {:>7.1} KB",
        ENTITIES,
        steady_time * 1000.0,
        steady.packets.len(),
        steady.bytes as f64 / 1024.0
    );
    assert_eq!(known.len(), ENTITIES as usize);
    assert!(steady.bytes < initial.bytes);
}

fn bench_transport() {
    bench_section("Reliable Datagram Transport (ow-net)");

    let mut loopback = Loopback::new(
        ReliableChannelConfig::default(),
        LinkConfig {
            latency: 0.02,
            jitter: 0.005,
            loss: 0.05,
            duplicate: 0.02,
            reorder: 0.01,
        },
        0x5EED,
    );
    const MESSAGES: usize = 500;
    let payload = vec![0xA5u8; 200];
    for _ in 0..MESSAGES {
        loopback.client.queue(payload.clone()).unwrap();
    }

    let t0 = Instant::now();
    let mut delivered = 0usize;
    for _ in 0..2_000 {
        loopback.step(1.0 / 120.0);
        delivered += loopback.server.take_delivered().len();
        if delivered == MESSAGES {
            break;
        }
    }
    let elapsed = t0.elapsed().as_secs_f64();
    assert_eq!(delivered, MESSAGES);
    let stats = loopback.client.stats();
    println!(
        "  {} messages x 200B, 5% loss  : {:>7.2} ms wall | {:>8.0} msg/s",
        MESSAGES,
        elapsed * 1000.0,
        MESSAGES as f64 / elapsed.max(1e-9)
    );
    println!(
        "  datagrams sent={} retrans={} acked={} dropped={}",
        stats.sent,
        stats.retransmitted,
        stats.acked,
        loopback.link.stats().dropped
    );
}

fn bench_deferred() -> f64 {
    bench_section("Deferred Render Pipeline (ow-render)");

    let width = 640u32;
    let height = 480u32;
    let renderer = DeferredRenderer::new(DeferredConfig {
        width,
        height,
        shadow_map_size: 1024,
        ..DeferredConfig::default()
    });

    let eye = Vec3::new(0.0, 5.0, 12.0);
    let mut camera = DeferredCamera::new_perspective(eye, 60f32.to_radians(), 0.1, 200.0);
    camera.view_matrix = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    camera.projection_matrix =
        Mat4::perspective(60f32.to_radians(), width as f32 / height as f32, 0.1, 200.0);
    renderer.add_camera(camera);

    let mesh_id = renderer.register_mesh(bench_cube_mesh());
    let material_id = renderer.register_material(
        DeferredMaterial::new("bench")
            .with_base_color(ow_math::Vec4::new(0.8, 0.5, 0.2, 1.0))
            .with_roughness(0.4)
            .with_metallic(0.1),
    );
    let mut objects = 0;
    for z in -4..=4 {
        for x in -4..=4 {
            let transform = Mat4::identity()
                .translate(Vec3::new(x as f32 * 1.4, 0.0, z as f32 * 1.4))
                .scale(Vec3::splat(0.5));
            renderer.add_object(RenderObject::new(mesh_id, transform).with_material(material_id));
            objects += 1;
        }
    }
    renderer.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(Vec3::new(-0.4, -1.0, -0.3))
            .with_color(Vec3::ONE)
            .with_intensity(1.2)
            .with_shadows(true),
    );

    let shadow = ShadowPass::new(1024, 1);
    let geometry = GeometryPass::new();
    let lighting = LightingPass::new();
    let post = PostProcessPass::new();

    let frames = 8u32;
    let (mut shadow_s, mut geometry_s, mut lighting_s, mut post_s) = (0.0f64, 0.0, 0.0, 0.0);
    for _ in 0..frames {
        let t = Instant::now();
        shadow.execute(&renderer);
        shadow_s += t.elapsed().as_secs_f64();

        let t = Instant::now();
        geometry.execute(&renderer);
        geometry_s += t.elapsed().as_secs_f64();

        let t = Instant::now();
        lighting.execute(&renderer);
        lighting_s += t.elapsed().as_secs_f64();

        let t = Instant::now();
        post.execute(&renderer);
        post_s += t.elapsed().as_secs_f64();
    }
    let frames = frames as f64;
    let total = shadow_s + geometry_s + lighting_s + post_s;
    println!(
        "  Shadow 1024^2               : {:>7.2} ms/frame",
        shadow_s / frames * 1000.0
    );
    println!(
        "  Geometry {}x{} ({} objects) : {:>7.2} ms/frame",
        width, height, objects, geometry_s / frames * 1000.0
    );
    println!(
        "  Lighting + SSAO             : {:>7.2} ms/frame",
        lighting_s / frames * 1000.0
    );
    println!(
        "  Post (bloom/tonemap/FXAA)    : {:>7.2} ms/frame",
        post_s / frames * 1000.0
    );
    println!(
        "  Total deferred frame        : {:>7.2} ms/frame | {:>6.1} FPS",
        total / frames * 1000.0,
        frames / total.max(1.0e-9)
    );

    for (label, bloom, tonemap, fxaa) in [
        ("bloom", true, false, false),
        ("tonemap", false, true, false),
        ("fxaa", false, false, true),
        ("all", true, true, true),
    ] {
        let mut pass = PostProcessPass::new();
        if !bloom {
            pass.remove_effect(PostProcessEffect::Bloom);
        }
        if !tonemap {
            pass.remove_effect(PostProcessEffect::ToneMapping);
        }
        if !fxaa {
            pass.remove_effect(PostProcessEffect::FXAA);
        }
        let iterations = 4;
        let t = Instant::now();
        for _ in 0..iterations {
            pass.execute(&renderer);
        }
        println!(
            "  Post {:<22}: {:>7.2} ms/frame",
            label,
            t.elapsed().as_secs_f64() / iterations as f64 * 1000.0
        );
    }
    let frame = renderer.deferred_frame();
    assert!(frame.gbuffer.read().occupied() > 0);
    assert!(frame.post.read().final_target.pixels.iter().any(|p| p.x > 0.0));
    total / frames * 1000.0
}

fn bench_deferred_gpu(cpu_total_ms: f64) {
    bench_section("Deferred Render Pipeline - GPU (ow-render / OpenGL)");

    let window = match ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
        title: "Ferge GPU benchmark".to_string(),
        width: 640,
        height: 480,
        visible: false,
        ..ow_platform::WindowConfig::default()
    }) {
        Ok(window) => window,
        Err(e) => {
            println!("  GPU context unavailable: {e}");
            return;
        }
    };
    if let Err(e) = window.init_gl_context() {
        println!("  GPU context unavailable: {e}");
        return;
    }
    let gpu = match ow_render::gpu_deferred::GpuDeferred::new(640, 480) {
        Ok(gpu) => gpu,
        Err(e) => {
            println!("  GPU pipeline unavailable: {e}");
            return;
        }
    };

    let mesh = bench_cube_mesh();
    let vertices = mesh.vertex_buffer.vertices;
    let indices = mesh.index_buffer.indices;
    let mut transforms = Vec::new();
    for z in -4..=4 {
        for x in -4..=4 {
            transforms.push(
                Mat4::identity()
                    .translate(Vec3::new(x as f32 * 1.4, 0.0, z as f32 * 1.4))
                    .scale(Vec3::splat(0.5)),
            );
        }
    }
    let objects: Vec<ow_render::gpu_deferred::GpuObject> = transforms
        .iter()
        .map(|transform| ow_render::gpu_deferred::GpuObject {
            vertices: vertices.as_slice(),
            indices: indices.as_slice(),
            model: *transform,
            material: ow_render::gpu_deferred::GpuMaterial::flat(0.5, 0.0),
        })
        .collect();
    let eye = Vec3::new(0.0, 5.0, 12.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = Mat4::perspective(60f32.to_radians(), 640.0 / 480.0, 0.1, 200.0);
    let light_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();

    let point_lights = [
        ow_render::gpu_deferred::GpuPointLight {
            position: Vec3::new(3.0, 3.0, 3.0),
            color: Vec3::new(1.0, 0.4, 0.2),
            intensity: 2.0,
            radius: 8.0,
        },
        ow_render::gpu_deferred::GpuPointLight {
            position: Vec3::new(-4.0, 2.0, -2.0),
            color: Vec3::new(0.2, 0.4, 1.0),
            intensity: 1.5,
            radius: 7.0,
        },
    ];
    let spot_lights = [ow_render::gpu_deferred::GpuSpotLight {
        position: Vec3::new(0.0, 6.0, 0.0),
        direction: Vec3::new(0.0, -1.0, 0.0),
        color: Vec3::new(0.8, 0.9, 1.0),
        intensity: 2.5,
        radius: 12.0,
        inner_cone_cosine: 20f32.to_radians().cos(),
        outer_cone_cosine: 35f32.to_radians().cos(),
    }];
    let lighting = ow_render::gpu_deferred::GpuLighting {
        point_lights: &point_lights,
        spot_lights: &spot_lights,
        ..ow_render::gpu_deferred::GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO)
    };

    for _ in 0..3 {
        gpu.render(&objects, &view, &projection, &lighting);
    }
    gpu.finish();

    let frames = 16;
    let t0 = Instant::now();
    for _ in 0..frames {
        gpu.render(&objects, &view, &projection, &lighting);
    }
    gpu.finish();
    let gpu_ms = t0.elapsed().as_secs_f64() / frames as f64 * 1000.0;

    println!(
        "  640x480 deferred ({} objects): {:>7.2} ms/frame | {:>8.0} FPS",
        objects.len(),
        gpu_ms,
        1000.0 / gpu_ms.max(1e-6)
    );
    if cpu_total_ms > 0.0 {
        println!(
            "  software reference          : {:>7.2} ms/frame | speedup {:>5.1}x",
            cpu_total_ms,
            cpu_total_ms / gpu_ms.max(1e-6)
        );
    }
    let pixel = gpu.read_pixel(320, 240);
    println!("  centre pixel RGBA           : {pixel:?}");
    assert!(
        pixel.iter().any(|channel| *channel != 0),
        "GPU frame should not be black"
    );

    // -- Tolerance-based lighting parity against the software reference --
    let reference = DeferredRenderer::new(DeferredConfig {
        width: 640,
        height: 480,
        shadow_map_size: 1024,
        ..DeferredConfig::default()
    });
    let mut reference_camera =
        DeferredCamera::new_perspective(eye, 60f32.to_radians(), 0.1, 200.0);
    reference_camera.view_matrix = view;
    reference_camera.projection_matrix = projection;
    reference.add_camera(reference_camera);

    let reference_mesh = DeferredMesh::new("parity")
        .with_vertices(vertices.clone())
        .with_indices(indices.clone());
    let mesh_id = reference.register_mesh(reference_mesh);
    let material_id = reference.register_material(
        DeferredMaterial::new("parity")
            .with_base_color(ow_math::Vec4::ONE)
            .with_roughness(0.5)
            .with_metallic(0.0),
    );
    for transform in &transforms {
        reference.add_object(RenderObject::new(mesh_id, *transform).with_material(material_id));
    }
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(true),
    );
    for light in &point_lights {
        reference.add_light(
            DeferredLight::new("point", DeferredLightType::Point)
                .with_position(light.position)
                .with_color(light.color)
                .with_intensity(light.intensity)
                .with_range(light.radius),
        );
    }
    reference.add_light(
        DeferredLight::new("spot", DeferredLightType::Spot)
            .with_position(Vec3::new(0.0, 6.0, 0.0))
            .with_direction(Vec3::new(0.0, -1.0, 0.0))
            .with_color(Vec3::new(0.8, 0.9, 1.0))
            .with_intensity(2.5)
            .with_range(12.0)
            .with_cone_angles(20.0, 35.0).with_shadows(true),
    );
    ShadowPass::new(1024, 1).execute(&reference);
    GeometryPass::new().execute(&reference);
    LightingPass::new().execute(&reference);

    let software = reference.deferred_frame().lighting.read().pixels.clone();
    let software_depth = reference
        .deferred_frame()
        .gbuffer
        .read()
        .depth
        .depth
        .clone();
    let gpu_lighting = gpu.read_lighting();
    let mut error = 0.0f64;
    let mut compared = 0usize;
    for (index, (software_pixel, gpu_pixel)) in software.iter().zip(gpu_lighting.iter()).enumerate() {
        if software_depth[index] >= 1.0 || gpu_pixel.w < 0.5 {
            continue;
        }
        error += ((software_pixel.x - gpu_pixel.x).abs()
            + (software_pixel.y - gpu_pixel.y).abs()
            + (software_pixel.z - gpu_pixel.z).abs()) as f64
            / 3.0;
        compared += 1;
    }
    let mae = error / compared.max(1) as f64;
    println!(
        "  lighting parity (GPU vs software): MAE {mae:.4} over {compared} covered pixels"
    );
    {
        let mut max_diff = 0.0f32;
        let mut max_at = 0usize;
        for (index, (software_pixel, gpu_pixel)) in
            software.iter().zip(gpu_lighting.iter()).enumerate()
        {
            if software_depth[index] >= 1.0 || gpu_pixel.w < 0.5 {
                continue;
            }
            let diff = (software_pixel.x - gpu_pixel.x)
                .abs()
                .max((software_pixel.y - gpu_pixel.y).abs())
                .max((software_pixel.z - gpu_pixel.z).abs());
            if diff > max_diff {
                max_diff = diff;
                max_at = index;
            }
        }
        let s = software[max_at];
        let g = gpu_lighting[max_at];
        println!(
            "  max diff {max_diff:.4} at ({}, {}): software ({:.4},{:.4},{:.4}) gpu ({:.4},{:.4},{:.4})",
            max_at % 640,
            max_at / 640,
            s.x,
            s.y,
            s.z,
            g.x,
            g.y,
            g.z
        );
        let x = (max_at % 640) as u32;
        let y = (max_at / 640) as u32;
        {
            let frame = reference.deferred_frame();
            let reads = frame.gbuffer.read();
            println!(
                "  gbuffer software albedo={:?} normal={:?} world={:?} depth={:.4}",
                reads.albedo.get(x, y),
                reads.normal.get(x, y),
                reads.position.get(x, y),
                reads.depth.get(x, y)
            );
        }
        let gpu_gbuffer = gpu.read_gbuffer_pixel(x as i32, 479 - y as i32);
        println!(
            "  gbuffer gpu      albedo={:?} normal={:?} world={:?}",
            gpu_gbuffer[0], gpu_gbuffer[1], gpu_gbuffer[2]
        );
    }

    // Difference histogram split by surface interior vs depth edges.
    {
        let (mut interior_error, mut interior_count) = (0.0f64, 0usize);
        let (mut edge_error, mut edge_count) = (0.0f64, 0usize);
        let mut buckets = [0usize; 5];
        for y in 2..478usize {
            for x in 2..638usize {
                let index = y * 640 + x;
                if software_depth[index] >= 1.0 || gpu_lighting[index].w < 0.5 {
                    continue;
                }
                let depth = software_depth[index];
                let flat = [index - 2, index + 2, index - 2 * 640, index + 2 * 640]
                    .iter()
                    .all(|neighbor| (software_depth[*neighbor] - depth).abs() < 1.0e-4);
                let diff = ((software[index].x - gpu_lighting[index].x).abs()
                    + (software[index].y - gpu_lighting[index].y).abs()
                    + (software[index].z - gpu_lighting[index].z).abs())
                    as f64
                    / 3.0;
                if flat {
                    interior_error += diff;
                    interior_count += 1;
                } else {
                    edge_error += diff;
                    edge_count += 1;
                }
                let bucket = if diff < 0.02 {
                    0
                } else if diff < 0.05 {
                    1
                } else if diff < 0.1 {
                    2
                } else if diff < 0.2 {
                    3
                } else {
                    4
                };
                buckets[bucket] += 1;
            }
        }
        println!(
            "  interior MAE {:.4} ({} px) | edge MAE {:.4} ({} px)",
            interior_error / interior_count.max(1) as f64,
            interior_count,
            edge_error / edge_count.max(1) as f64,
            edge_count
        );
        println!(
            "  diff histogram: <0.02 {} | <0.05 {} | <0.1 {} | <0.2 {} | >=0.2 {}",
            buckets[0], buckets[1], buckets[2], buckets[3], buckets[4]
        );
    }
    assert!(
        compared > 10_000,
        "not enough covered pixels to compare: {compared}"
    );
    assert!(
        mae < 0.12,
        "GPU lighting diverges from the software reference: MAE {mae:.4}"
    );
}

fn bench_cube_mesh() -> DeferredMesh {
    let corners = [
        Vec3::new(-1.0, -1.0, -1.0),
        Vec3::new(1.0, -1.0, -1.0),
        Vec3::new(1.0, 1.0, -1.0),
        Vec3::new(-1.0, 1.0, -1.0),
        Vec3::new(-1.0, -1.0, 1.0),
        Vec3::new(1.0, -1.0, 1.0),
        Vec3::new(1.0, 1.0, 1.0),
        Vec3::new(-1.0, 1.0, 1.0),
    ];
    let faces: [([usize; 4], Vec3); 6] = [
        ([0, 1, 2, 3], Vec3::new(0.0, 0.0, -1.0)),
        ([4, 5, 6, 7], Vec3::new(0.0, 0.0, 1.0)),
        ([0, 3, 7, 4], Vec3::new(-1.0, 0.0, 0.0)),
        ([1, 5, 6, 2], Vec3::new(1.0, 0.0, 0.0)),
        ([0, 4, 5, 1], Vec3::new(0.0, -1.0, 0.0)),
        ([3, 2, 6, 7], Vec3::new(0.0, 1.0, 0.0)),
    ];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (quad, normal) in faces {
        let base = vertices.len() as u32;
        for corner in quad {
            vertices.push(Vertex::new(corners[corner]).with_normal(normal));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    DeferredMesh::new("bench_cube")
        .with_vertices(vertices)
        .with_indices(indices)
}

fn bench_audio() {
    bench_section("Software Audio Mixer (ow-audio)");

    // 6. Audio mixer: 32 looping 3D voices into 1024-frame stereo buffers.
    let audio = ow_audio::AudioSystem::new(ow_audio::AudioConfig {
        sample_rate: 48_000,
        channels: 2,
        max_voices: 256,
        ..ow_audio::AudioConfig::default()
    });
    let tone: Vec<f32> = (0..480_000)
        .map(|i| (i as f32 * 0.05).sin() * 0.25)
        .collect();
    let tone_id = audio.register_sound(
        ow_audio::Sound::new("tone", ow_audio::SoundFormat::PCM16, 48_000, 1)
            .with_samples(tone)
            .with_3d(true)
            .with_distance_range(2.0, 120.0),
    );
    for i in 0..32 {
        let angle = i as f32 / 32.0 * std::f32::consts::TAU;
        audio.play_looping_sound(
            tone_id,
            Some(Vec3::new(angle.cos() * 15.0, 0.0, angle.sin() * 15.0)),
        );
    }
    audio.set_listener_position(Vec3::ZERO);
    audio.set_listener_orientation(Vec3::FORWARD, Vec3::UP);
    let mut mix_buf = vec![0.0f32; 1024 * 2];
    let mix_iterations = 4_000;
    let t0 = Instant::now();
    for _ in 0..mix_iterations {
        audio.mix_interleaved(&mut mix_buf);
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("Mix 1024 frames x 32 3D voices", mix_iterations * 1024, el);
    assert_eq!(audio.playing_voice_count(), 32);

}

fn bench_navigation() {
    bench_section("Navigation & A* (ow-world)");

    // 7. Navigation: A* across a 512x512 grid with wall gaps.
    let mut grid = ow_world::navigation::NavGrid::new(512, 512, 1.0, Vec3::ZERO);
    for x in (32..512).step_by(64) {
        for z in 0..512 {
            if z % 64 != 0 {
                grid.set_blocked(x, z, true);
            }
        }
    }
    let nav_iterations = 200;
    let mut scratch = ow_world::navigation::NavScratch::default();
    let t0 = Instant::now();
    for _ in 0..nav_iterations {
        let path = grid
            .find_path_with(
                Vec3::new(0.5, 0.0, 0.5),
                Vec3::new(511.5, 0.0, 511.5),
                &mut scratch,
            )
            .expect("maze must stay connected");
        assert!(path.length > 500.0);
    }
    let el = t0.elapsed().as_secs_f64();
    print_result("A* 512x512 maze path (reused scratch)", nav_iterations, el);
}

fn bench_texture_streaming() {
    bench_section("RPFv7 Archive IO & Progressive Texture Streaming (ow-asset / ow-render)");

    // 1. Local GTA 5 Archive Direct IO Benchmarking
    let gta5_rpf = Path::new(r"D:\Games\Grand Theft Auto V\mods\x64e.rpf");
    if gta5_rpf.exists() {
        println!("  Target GTA 5 Archive: D:\\Games\\Grand Theft Auto V\\mods\\x64e.rpf");
        let t0 = Instant::now();
        let mut archive = RpfArchive::open(gta5_rpf).expect("Failed to open GTA 5 archive");
        let open_time = t0.elapsed().as_secs_f64();
        println!(
            "  RPF Table of Contents parsed : {:>8.2} ms | {} files | {} folders | Encryption: {:?}",
            open_time * 1000.0,
            archive.total_files(),
            archive.total_directories(),
            archive.encryption()
        );

        // Benchmark raw streaming bandwidth reading entries from the local GTA 5 archive
        let mut total_bytes = 0usize;
        let t0 = Instant::now();
        let entries_to_test = ["levels/gta5/icons.rpf", "levels/gta5/ped_props.rpf", "levels/gta5/minimap.rpf", "levels/gta5/paths.rpf"];
        for path in &entries_to_test {
            if let Ok(bytes) = archive.read_raw_by_path(path) {
                total_bytes += bytes.len();
            }
        }
        let el = t0.elapsed().as_secs_f64();
        let mb = total_bytes as f64 / (1024.0 * 1024.0);
        let mb_per_sec = mb / el;
        println!(
            "  GTA 5 Local Archive Stream   : {:>8.2} ms | {:>8.2} MB read | {:>10.1} MB/s throughput",
            el * 1000.0,
            mb,
            mb_per_sec
        );
    } else {
        println!("  GTA 5 not detected at target path; running synthetic RPF7 container benchmark.");
        let raw_chunk = vec![0xABu8; 1024 * 1024]; // 1 MB chunk
        let synth_bytes = create_synthetic_rpf(&[
            ("diffuse_tex_01.dds", &raw_chunk, false),
            ("diffuse_tex_02.dds", &raw_chunk, false),
            ("diffuse_tex_03.dds", &raw_chunk, false),
            ("diffuse_tex_04.dds", &raw_chunk, false),
        ]);
        let mut archive = RpfArchive::from_bytes(synth_bytes).unwrap();
        let t0 = Instant::now();
        let b1 = archive.read_raw_by_path("diffuse_tex_01.dds").unwrap();
        let b2 = archive.read_raw_by_path("diffuse_tex_02.dds").unwrap();
        let el = t0.elapsed().as_secs_f64();
        let mb = (b1.len() + b2.len()) as f64 / (1024.0 * 1024.0);
        println!(
            "  Synthetic RPF Stream         : {:>8.2} ms | {:>8.2} MB read | {:>10.1} MB/s throughput",
            el * 1000.0,
            mb,
            mb / el
        );
    }

    // 2. Open-World Progressive Mipmap Streaming Simulation
    // 1,000 textures in a 2000m x 2000m metropolitan area, sports car moving at 120 km/h (33.3 m/s)
    let texture_count = 1_000;
    let mut streamer = TextureStreamer::new(512 * 1024 * 1024); // 512 MB VRAM budget
    streamer.set_bandwidth_limit(64 * 1024 * 1024); // 64 MB / frame transfer cap

    for i in 0..texture_count {
        let x = ((i % 50) as f32 - 25.0) * 40.0;
        let z = ((i / 50) as f32) * 50.0;
        let format = if i % 2 == 0 { TextureFormat::Bc1Dxt1 } else { TextureFormat::Bc7 };
        let tex = StreamableTexture::new(
            TextureId(i as u64),
            format!("asset_tex_{:04}", i),
            2048,
            2048,
            format,
            Vec3::new(x, 0.0, z),
        );
        streamer.register_texture(tex);
    }

    let frames = 300;
    let speed = 33.3; // 120 km/h in m/s
    let dt = 1.0 / 60.0;
    let mut cam_pos = Vec3::new(0.0, 1.8, 0.0);
    let cam_dir = Vec3::new(0.0, 0.0, 1.0);

    let t0 = Instant::now();
    for _ in 0..frames {
        cam_pos.z += speed * dt;
        streamer.update(cam_pos, cam_dir, dt);
    }
    let el = t0.elapsed().as_secs_f64();
    let stats = streamer.stats();

    println!(
        "  {:>4} Textures (512MB Budget) : {:>6.2} ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Âµs/frame | {:>5.0} FPS headroom | {:>6.1} MB active VRAM",
        texture_count,
        (el * 1_000_000.0) / frames as f64,
        frames as f64 / el,
        stats.current_vram_used_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "  Progressive Mip Streamed     : {:>6.1} MB total | {:>8.1} MB/s effective throughput | {} evictions",
        stats.cumulative_bytes_streamed as f64 / (1024.0 * 1024.0),
        (stats.cumulative_bytes_streamed as f64 / (1024.0 * 1024.0)) / el,
        stats.mips_evicted_this_frame
    );
}

fn bench_rsc7() {
    bench_section("GTA 5 RSC7 Resource Parsing & 3D Mesh Extraction (ow-asset)");

    let car_bytes = create_synthetic_rsc7_drawable("adder_chassis.ydr", "car");
    let n = 20_000;
    let t0 = Instant::now();
    let mut total_verts = 0;
    let mut total_tris = 0;

    for _ in 0..n {
        if let Ok(drawable) = Rsc7Drawable::from_bytes(&car_bytes) {
            if let Some(lod) = &drawable.lod_high {
                for geom in &lod.submeshes {
                    total_verts += geom.vertex_count as usize;
                    total_tris += geom.index_count as usize / 3;
                }
            }
        }
    }
    let el = t0.elapsed().as_secs_f64();
    let total_bytes_mb = (car_bytes.len() * n) as f64 / (1024.0 * 1024.0);
    let throughput = total_bytes_mb / el;

    println!(
        "  {:>4} RSC7 3D Drawables parsed : {:>8.2} ms | {:>10.0} drawables/sec | {:>7.1} MB/s throughput",
        n,
        el * 1000.0,
        n as f64 / el,
        throughput
    );
    println!(
        "  Extracted Geometry Metrics   : {} vertices | {} triangles verified per model",
        total_verts / n,
        total_tris / n
    );
}

fn bench_rasterizer() {
    bench_section("3D Software Rasterization & Framebuffer Pipeline (ow-render)");

    let width = 640;
    let height = 480;
    let mut fb = FrameBuffer::new(width, height);
    let mut rasterizer = Rasterizer::new();
    rasterizer.shading_model = ShadingModel::Phong;

    let car_bytes = create_synthetic_rsc7_drawable("adder.ydr", "car");
    let drawable = Rsc7Drawable::from_bytes(&car_bytes).unwrap();
    let geom = &drawable.lod_high.as_ref().unwrap().submeshes[0];
    let vertices: Vec<Vertex> = geom.to_vertex_buffer().into_iter().map(|v| {
        Vertex::new(v.position).with_normal(v.normal).with_uv(v.uv0).with_color(v.color)
    }).collect();
    let indices = geom.to_indices();

    let proj = Mat4::perspective(60.0f32.to_radians(), width as f32 / height as f32, 0.1, 100.0);
    let view = Mat4::look_at(Vec3::new(0.0, 2.5, 6.0), Vec3::new(0.0, 0.5, 0.0), Vec3::UP);
    let model = Mat4::identity();
    let light_dir = Vec3::new(0.6, -1.0, 0.4).normalize();
    let light_col = Vec3::new(1.0, 0.95, 0.85);

    let frames = 600;
    let t0 = Instant::now();
    for _ in 0..frames {
        fb.clear(0xFF101820, 1.0);
        rasterizer.draw_mesh(&mut fb, &vertices, &indices, &model, &view, &proj, light_dir, light_col);
    }
    let el = t0.elapsed().as_secs_f64();
    let stats = rasterizer.stats();
    let total_tris = (indices.len() / 3) * frames;
    let frame_ms = (el / frames as f64) * 1000.0;
    let fps = frames as f64 / el;
    let mtris_per_sec = (total_tris as f64 / el) / 1_000_000.0;
    let mpx_per_sec = (stats.fragments_processed as f64 / el) / 1_000_000.0;

    println!(
        "  640x480 Phong 3D Render Loop : {:>6.2} ms/frame | {:>7.0} FPS | {:>6.2} Mtris/sec",
        frame_ms,
        fps,
        mtris_per_sec
    );
    println!(
        "  Rasterizer Pixel Fill Rate   : {:>6.1} Mpixels/sec | {} frags processed | {} depth passed",
        mpx_per_sec,
        stats.fragments_processed,
        stats.fragments_passed
    );
}
