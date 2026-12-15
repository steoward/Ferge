use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};
use ow_core::engine::{Engine, EngineConfig};
use ow_math::{Mat4, Quat, Transform, Vec3, Vec4};
use ow_ecs::component::Position;
use ow_gameplay::character::CharacterController;
use ow_gameplay::handling::{DrivetrainType, FourWheelVehicle, HandlingConfig};
use ow_gameplay::weapon::{Weapon, WeaponType};
use ow_gameplay::ai::{AIController, AIBehavior};
use ow_gameplay::quest::{QuestManager, Quest, Objective, ObjectiveType};
use ow_gameplay::script::{
    Instruction, NativeContext, NativeRegistry, ScriptContext, ScriptManager,
    ScriptProgramBuilder, ScriptValue, ScriptVm, ScriptYield, VmStatus,
};
use ow_animation::{
    AnimState, AnimationClip, BlendMask, Condition, Interpolation, Keyframe, LayeredStateMachine,
    ParameterSet, StateLayer, StateMachine, TransformTrack, Transition,
};
use ow_physics::{AABB, Heightfield, Ray};
use ow_audio::{
    AudioConfig, AudioSystem, CompressorSettings, EqBand, MasterBus, ReverbZone, Sound,
    SoundFormat,
};
use ow_world::camera::OrbitCameraRig;
use ow_world::environment::{EnvironmentSystem, WeatherPreset};
use ow_world::population::{PopulationConfig, PopulationManager, RoadNetwork};
use ow_world::streaming::{
    SectorId, StreamingBudget, StreamingConfig, StreamingManager, WorldChunk,
};
use ow_world::{NavGrid, TerrainChunk, TerrainStreamer, WaterBody};
use ow_asset::rpf::{RpfArchive, RpfEntry};
use ow_asset::rsc7::{create_synthetic_rsc7_drawable, Rsc7Drawable};
use ow_asset::ycd::YcdDictionary;
use ow_render::mesh::{Mesh, Vertex};
use ow_render::renderer::{Renderer, RenderConfig as OwRenderConfig};
use ow_render::camera::Camera;
use ow_render::light::{Light, LightType};
use ow_render::rasterizer::{SoftwareRasterPass, ShadingModel};
use ow_render::pass::RenderPass;

/// Library crates under `crates/` in the workspace members. The prologue is an
/// application, not a library crate. Pinned to `Cargo.toml` by a test.
const WORKSPACE_LIBRARY_CRATES: usize = 15;

/// Frame size of the showcase raster. `docs/render_frame.bmp` is generated at
/// exactly this size, so changing it changes the committed artifact.
const FRAME_WIDTH: u32 = 640;
const FRAME_HEIGHT: u32 = 480;

/// Bytes in a 24-bit BMP file header (14) plus info header (40).
const BMP_HEADER_BYTES: u64 = 54;

fn main() -> std::process::ExitCode {
    println!("============================================================");
    println!("{:^60}", "Ferge");
    println!("============================================================");
    println!("Architecture: Composable {WORKSPACE_LIBRARY_CRATES}-Crate Data-Oriented Engine");
    println!("Features: Streaming, 4-Wheel Raycast Physics, Atmosphere,");
    println!("          Orbit Camera, Ambient Crowd/Traffic, Script Fibers");
    println!();

    let config = EngineConfig {
        window_width: 1920,
        window_height: 1080,
        window_title: "Ferge".to_string(),
        vsync: true,
        target_fps: 60,
        enable_physics: true,
        enable_audio: true,
        enable_networking: false,
        log_level: ow_core::engine::LogLevel::Info,
    };

    let engine = Engine::new(config);
    assert!(engine.initialize(), "the engine should initialize");

    println!("Engine initialized successfully!");
    println!("Window: {}x{}", engine.get_config().window_width, engine.get_config().window_height);
    println!("Target FPS: {}", engine.get_config().target_fps);
    println!();

    let scene = engine.get_scene();
    {
        let scene = scene.write();
        let cam_id = scene.create_node("MainCamera");
        {
            let mut node = scene.get_node_mut(cam_id);
            if let Some(node) = node.as_mut() {
                node.transform = Transform::new(
                    Vec3::new(0.0, 5.0, 10.0),
                    Quat::from_euler(0.0, 0.0, 0.0),
                    Vec3::ONE,
                );
            }
        }
        let player_id = scene.create_node("Player");
        {
            let mut node = scene.get_node_mut(player_id);
            if let Some(node) = node.as_mut() {
                node.transform = Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE);
            }
        }
    }

    // Run deep subsystem verification
    verify_gameplay_systems();
    verify_open_world_systems();
    // The 3D pipeline is the only demo with a fallible artifact export; a
    // missing/invalid frame must fail the process instead of exiting 0.
    if let Err(error) = demonstrate_3d_pipeline() {
        eprintln!("Ferge showcase failed: {error}");
        engine.shutdown();
        return std::process::ExitCode::FAILURE;
    }
    verify_newest_subsystems();
    verify_latest_subsystems();

    println!("Starting engine loop (10 frames full simulation)...");
    for _ in 0..10 {
        engine.update(1.0 / 60.0);
    }
    println!("Frames simulated: {}", engine.get_frame_count());
    println!("FPS: {:.1}", engine.get_fps());
    println!();

    engine.shutdown();
    assert!(!engine.is_running(), "the engine must be torn down after the loop");

    println!("Ferge execution completed successfully.");
    std::process::ExitCode::SUCCESS
}

/// Why the showcase could not complete.
#[derive(Debug)]
enum ShowcaseError {
    /// The requested frame size cannot be written as a 24-bit BMP.
    InvalidFrameSize { width: u32, height: u32 },
    /// The rendered frame could not be written.
    Export {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
}

impl std::fmt::Display for ShowcaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFrameSize { width, height } => write!(
                f,
                "frame size {width}x{height} cannot be exported as a 24-bit BMP"
            ),
            Self::Export { path, source } => {
                write!(f, "failed to export {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ShowcaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Export { source, .. } => Some(source),
            Self::InvalidFrameSize { .. } => None,
        }
    }
}

/// Pixel-payload size of a 24-bit BMP, or `None` when the dimensions cannot be
/// represented by its header: zero, wider/taller than `i32::MAX`, or padded
/// rows plus the 54-byte header that do not fit the `u32` size fields.
fn bmp_pixel_bytes(width: u32, height: u32) -> Option<u32> {
    if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
        return None;
    }
    let row_stride = (u64::from(width) * 3 + 3) & !3;
    let image_size = row_stride.checked_mul(u64::from(height))?;
    let file_size = image_size.checked_add(BMP_HEADER_BYTES)?;
    if file_size > u64::from(u32::MAX) {
        return None;
    }
    Some(image_size as u32)
}

/// Rejects frame sizes the BMP exporter would truncate or overflow.
fn validate_frame_size(width: u32, height: u32) -> Result<(), ShowcaseError> {
    if bmp_pixel_bytes(width, height).is_some() {
        Ok(())
    } else {
        Err(ShowcaseError::InvalidFrameSize { width, height })
    }
}

/// True when every value is finite (not NaN or ±inf).
fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|value| value.is_finite())
}

/// Advances the environment until its pending weather transition completes.
/// Returns `false` if it did not settle within `max_steps`, so a demo never
/// spins forever on a stuck (or non-finite) transition.
fn settle_weather(env: &mut EnvironmentSystem, dt: f32, max_steps: usize) -> bool {
    for _ in 0..max_steps {
        if env.transition_progress >= 1.0 {
            return true;
        }
        env.update(dt);
    }
    env.transition_progress >= 1.0
}

/// Writes the rendered frame, keeping the failing path and cause.
fn export_frame_bmp(pass: &SoftwareRasterPass, path: &Path) -> Result<(), ShowcaseError> {
    pass.export_frame_bmp(path)
        .map_err(|source| ShowcaseError::Export {
            path: path.to_path_buf(),
            source,
        })
}

fn verify_gameplay_systems() {
    println!("--- Core Gameplay Systems ---");

    let mut player = CharacterController::new(1, "Player");
    println!(
        "Character: {} hp={}/{} state={:?}",
        player.name.0, player.health.current, player.health.max, player.state
    );
    player.update(1.0 / 60.0, Vec3::new(0.0, 0.0, 1.0), false);
    player.take_damage(30.0);
    player.heal(10.0);
    println!(
        "  after move+damage: hp={} state={:?} pos={:?}",
        player.health.current, player.state, player.position.0
    );

    let mut rifle = Weapon::new("Carbine Rifle", WeaponType::Rifle);
    for _ in 0..5 {
        rifle.fire();
    }
    rifle.update(1.0 / 60.0);
    println!(
        "Weapon: {} ammo={} reserve={} state={:?}",
        rifle.name, rifle.current_ammo, rifle.reserve_ammo, rifle.state
    );
    rifle.reload();
    for _ in 0..200 {
        rifle.update(1.0 / 60.0);
    }
    println!(
        "  after reload: ammo={} reserve={}",
        rifle.current_ammo, rifle.reserve_ammo
    );

    let mut npc = AIController::new(3);
    npc.behavior = AIBehavior::Aggressive;
    npc.position = Position(Vec3::new(0.0, 0.0, 5.0));
    npc.update(1.0 / 60.0, Vec3::ZERO);
    println!("AI: state={:?} alerted={}", npc.state, npc.is_alerted);

    let mut quests = QuestManager::new();
    let mut quest = Quest::new(1, "Grand Heist", "Secure the convoy");
    quest.objectives.push(Objective::new(1, ObjectiveType::Reach, "Reach safehouse", 1));
    quests.add_quest(quest);
    quests.start_quest(1);
    if let Some(q) = quests.get_quest_mut(1) {
        q.objectives[0].update_progress(1);
    }
    quests.update(1.0 / 60.0);
    println!("Quests: active={} completed={}", quests.active_count(), quests.completed_count());
    println!();
}

fn verify_open_world_systems() {
    println!("--- Open-World RAGE-Equivalent Subsystems ---");

    // 1. World Streaming with Predictive Velocity Loading
    let stream_cfg = StreamingConfig::default();
    let stream_budget = StreamingBudget::default();
    let mut streaming = StreamingManager::new(stream_cfg, stream_budget);

    for x in -5..=5 {
        for z in -5..=5 {
            let id = SectorId::new(x, z);
            let chunk = WorldChunk::new(id, 200.0, -100.0, 400.0, 2 * 1024 * 1024);
            streaming.register_chunk(chunk);
        }
    }
    let player_car_velocity = Vec3::new(0.0, 0.0, 45.0); // ~162 km/h
    streaming.update(Vec3::ZERO, player_car_velocity, 1);
    println!(
        "World Streaming: registered={} active_sectors={} memory_used={:.2} MB",
        streaming.total_chunks(),
        streaming.active_chunk_count(),
        streaming.budget.current_memory_bytes as f32 / (1024.0 * 1024.0)
    );

    // 2. 4-Wheel Raycast Vehicle Physics
    let handling = HandlingConfig {
        mass: 1450.0,
        drivetrain: DrivetrainType::AllWheelDrive,
        drive_force: 5800.0,
        ..Default::default()
    };
    let mut vehicle = FourWheelVehicle::new(handling);
    vehicle.set_inputs(1.0, 0.0, false, 0.1);
    for _ in 0..120 {
        vehicle.update(1.0 / 60.0, 0.0);
    }
    let (speed, rpm, suspension, skid) = (
        vehicle.get_speed_kmh(),
        vehicle.engine_rpm,
        vehicle.wheels[0].current_suspension_length,
        vehicle.wheels[2].skid_intensity,
    );
    assert!(
        all_finite(&[speed, rpm, suspension, skid]),
        "vehicle state is not finite: speed={speed} rpm={rpm} suspension={suspension} skid={skid}"
    );
    println!(
        "4-Wheel Vehicle: speed={:.1} km/h gear={} rpm={:.0} FL_susp={:.2}m skid={:.2}",
        speed, vehicle.current_gear, rpm, suspension, skid
    );

    // 3. Orbit Camera with Obstacle Collision Clamping
    let mut camera_rig = OrbitCameraRig::new();
    let obstacle_wall = AABB::new(Vec3::new(-5.0, 0.0, 2.0), Vec3::new(5.0, 5.0, 3.0));
    camera_rig.update(0.1, Vec3::ZERO, player_car_velocity, &[obstacle_wall]);
    let (camera_x, camera_y, camera_z) = (
        camera_rig.current_position.x,
        camera_rig.current_position.y,
        camera_rig.current_position.z,
    );
    assert!(
        all_finite(&[
            camera_x,
            camera_y,
            camera_z,
            camera_rig.current_distance,
            camera_rig.fov_degrees,
        ]),
        "orbit camera state is not finite: pos=({camera_x}, {camera_y}, {camera_z}) \
         distance={} fov={}",
        camera_rig.current_distance,
        camera_rig.fov_degrees
    );
    println!(
        "Orbit Camera: pos=({:.1}, {:.1}, {:.1}) clamped_dist={:.2}m fov={:.1}°",
        camera_x, camera_y, camera_z, camera_rig.current_distance, camera_rig.fov_degrees
    );

    // 4. Atmosphere & Dynamic Weather System
    let mut env = EnvironmentSystem::new();
    env.time.hours = 18.5; // Sunset
    env.set_weather(WeatherPreset::Rain, 2.0);
    // A fixed 120-frame loop left the transition just short of completion: it
    // printed `weather=Clear` while rain was already at 0.8.
    assert!(
        settle_weather(&mut env, 1.0 / 60.0, 600),
        "the rain transition must settle"
    );
    assert_eq!(
        env.current_weather,
        WeatherPreset::Rain,
        "the demo asked for rain but the weather did not settle"
    );
    let atmo = env.evaluate_atmosphere();
    assert!(
        all_finite(&[atmo.sun_direction.y, atmo.rain_intensity, atmo.surface_wetness]),
        "atmosphere state is not finite"
    );
    println!(
        "Atmosphere: time={:02.0}:{:02.0} weather={:?} sun_elev={:.2} rain={:.1} wetness={:.2}",
        env.time.hours,
        env.time.minutes,
        env.current_weather,
        atmo.sun_direction.y,
        atmo.rain_intensity,
        atmo.surface_wetness
    );

    // 5. Ambient Population & Traffic
    let mut road_net = RoadNetwork::new();
    road_net.add_node(1, Vec3::new(0.0, 0.0, 0.0), false);
    road_net.add_node(2, Vec3::new(0.0, 0.0, 600.0), false);
    road_net.add_lane(10, 1, 2, 70.0);
    let mut pop_mgr = PopulationManager::new(PopulationConfig::default(), road_net);
    for _ in 0..70 {
        pop_mgr.update(1.0 / 60.0, Vec3::new(0.0, 0.0, 100.0), Vec3::FORWARD);
    }
    println!(
        "Population: ambient_vehicles={} ambient_peds={}",
        pop_mgr.vehicle_count(),
        pop_mgr.pedestrian_count()
    );

    // 6. Script Fiber Cooperative Runner
    let mut scripts = ScriptManager::new();
    scripts.spawn_fiber("ConvoyAmbushMission", |ctx: &mut ScriptContext| {
        ctx.set_global("MISSION_STEP", 1);
        ctx.emit_event("SPAWN_GETAWAY_CAR");
        ScriptYield::WaitSeconds(5.0)
    });
    scripts.update(0.1);
    println!(
        "Script VM: active_fibers={} mission_step={} last_event={:?}",
        scripts.active_fiber_count(),
        scripts.context.get_global("MISSION_STEP"),
        scripts.context.triggered_events.last()
    );
    println!();
}

fn demonstrate_3d_pipeline() -> Result<(), ShowcaseError> {
    demonstrate_3d_pipeline_to(Path::new("docs/render_frame.bmp"))
}

/// Renders the showcase frame and exports it to `output_bmp`. Kept separate
/// from [`demonstrate_3d_pipeline`] so tests can export to a scratch path
/// without touching the committed artifact.
fn demonstrate_3d_pipeline_to(output_bmp: &Path) -> Result<(), ShowcaseError> {
    println!("--- 3D RSC7 Model Decoding & Software Rasterizer Pipeline ---");
    validate_frame_size(FRAME_WIDTH, FRAME_HEIGHT)?;

    // 1. Synthesize and decode a GTA 5 3D Drawable (.ydr)
    let car_bytes = create_synthetic_rsc7_drawable("adder_chassis.ydr", "car");
    let drawable = Rsc7Drawable::from_bytes(&car_bytes).expect("Failed to parse RSC7 car drawable");

    println!(
        "RSC7 Drawable Loaded: {} | AABB min=({:.1}, {:.1}, {:.1}) max=({:.1}, {:.1}, {:.1})",
        drawable.name,
        drawable.bounding_box_min.x, drawable.bounding_box_min.y, drawable.bounding_box_min.z,
        drawable.bounding_box_max.x, drawable.bounding_box_max.y, drawable.bounding_box_max.z
    );

    // 2. Convert to Ferge Render Mesh
    let mut all_vertices = Vec::new();
    let mut all_indices = Vec::new();
    if let Some(lod) = &drawable.lod_high {
        for geom in &lod.submeshes {
            let base_vertex = all_vertices.len() as u32;
            for v in geom.to_vertex_buffer() {
                all_vertices.push(
                    Vertex::new(v.position)
                        .with_normal(v.normal)
                        .with_uv(v.uv0)
                        .with_color(v.color)
                );
            }
            for idx in geom.to_indices() {
                all_indices.push(base_vertex + idx);
            }
        }
    }
    let mesh = Mesh::new(&drawable.name)
        .with_vertices(all_vertices)
        .with_indices(all_indices);
    println!(
        "  Mesh Transformed: {} vertices | {} triangles in index buffer",
        mesh.vertex_count(),
        mesh.triangle_count()
    );

    // 3. Setup Renderer and Camera
    let (width, height) = (FRAME_WIDTH, FRAME_HEIGHT);
    let config = OwRenderConfig {
        width,
        height,
        clear_color: Vec4::new(0.08, 0.12, 0.18, 1.0),
        ..Default::default()
    };
    let renderer = Renderer::new(config);

    let mut camera = Camera::new_perspective(
        Vec3::new(0.0, 2.5, 6.0),
        60.0f32.to_radians(),
        0.1,
        100.0,
    );
    camera.view_matrix = Mat4::look_at(Vec3::new(0.0, 2.5, 6.0), Vec3::new(0.0, 0.5, 0.0), Vec3::UP);
    camera.projection_matrix = Mat4::perspective(60.0f32.to_radians(), width as f32 / height as f32, 0.1, 100.0);
    camera.view_projection_matrix = camera.projection_matrix * camera.view_matrix;
    renderer.add_camera(camera);

    let sun_light = Light::new("Sun", LightType::Directional)
        .with_direction(Vec3::new(0.6, -1.0, 0.4))
        .with_color(Vec3::new(1.0, 0.95, 0.85));
    renderer.add_light(sun_light);

    let _mesh_id = renderer.register_mesh(mesh);

    // 4. Execute SoftwareRasterPass and render frame
    let pass = SoftwareRasterPass::new(width, height);
    pass.rasterizer().write().shading_model = ShadingModel::Phong;
    pass.execute(&renderer);

    let stats = pass.rasterizer().read().stats();
    println!(
        "  Software Rasterizer: rendered {} triangles | processed {} fragments | passed Z-test {}",
        stats.triangles_rendered, stats.fragments_processed, stats.fragments_passed
    );

    // 5. Export rendered frame to BMP. `save_bmp` creates the parent directory;
    // a failed write must surface instead of being mistaken for success.
    export_frame_bmp(&pass, output_bmp)?;
    println!(
        "  Rendered Frame Exported: {} ({width}x{height} 24-bit BMP)",
        output_bmp.display()
    );
    println!();
    Ok(())
}

fn verify_newest_subsystems() {
    println!("--- Terrain, Heightfield, Script VM & Audio Integration ---");
    let finite3 = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();

    // 1. Streamed terrain + water surface, shoreline and buoyancy
    let terrain_config = StreamingConfig {
        sector_size: 40.0,
        high_lod_radius: 100.0,
        medium_lod_radius: 200.0,
        low_lod_radius: 400.0,
        max_streaming_radius: 800.0,
        velocity_anticipation_seconds: 0.0,
    };
    let mut terrain = TerrainStreamer::new(terrain_config, StreamingBudget::default());
    // A river valley running along Z: 8 m banks, 1 m bed.
    let row = [8.0f32, 4.0, 1.0, 4.0, 8.0];
    let heights: Vec<f32> = (0..5).flat_map(|_| row).collect();
    terrain.register_chunk(TerrainChunk::new(
        SectorId::new(0, 0),
        Vec3::ZERO,
        5,
        10.0,
        heights,
    ));
    let river_pos = Vec3::new(20.0, 0.0, 20.0);
    terrain.update(Vec3::new(20.0, 3.0, 20.0), Vec3::ZERO, 1);
    assert!(
        terrain.is_resident(SectorId::new(0, 0)),
        "terrain chunk should stream in"
    );
    let terrain_height = terrain.height_at(river_pos).expect("river bed height");
    let terrain_normal = terrain.normal_at(river_pos).expect("river bed normal");
    assert!(terrain_height.is_finite(), "terrain height: {terrain_height}");
    assert!(finite3(terrain_normal), "terrain normal: {terrain_normal:?}");
    assert!(terrain_normal.y > 0.9, "river bed should be nearly flat: {terrain_normal:?}");

    let water = WaterBody::river(2.5, Vec3::FORWARD, 2.0);
    let time = 0.0;
    let surface = water.surface_height(river_pos, time);
    let surface_normal = water.surface_normal(river_pos, time);
    assert!(surface.is_finite(), "water surface: {surface}");
    assert!(finite3(surface_normal) && surface_normal.y > 0.9);
    assert!(
        surface > terrain_height,
        "water surface {surface} must sit above the river bed {terrain_height}"
    );
    assert!(water.is_submerged(river_pos, terrain_height, time));

    let submerged = water.buoyancy_factor(Vec3::new(20.0, 0.0, 20.0), 1.0, time);
    let half = water.buoyancy_factor(Vec3::new(20.0, surface, 20.0), 1.0, time);
    let dry = water.buoyancy_factor(Vec3::new(20.0, 10.0, 20.0), 1.0, time);
    for (label, factor) in [("submerged", submerged), ("half", half), ("dry", dry)] {
        assert!(
            factor.is_finite() && (0.0..=1.0).contains(&factor),
            "buoyancy {label} out of range: {factor}"
        );
    }
    assert!((submerged - 1.0).abs() < 1.0e-5, "fully submerged sphere: {submerged}");
    assert!((half - 0.5).abs() < 0.2, "half-submerged sphere: {half}");
    assert_eq!(dry, 0.0, "sphere clear of the water: {dry}");
    println!(
        "  [PASS] Terrain+Water: bed={:.2}m surface={:.2}m normal_y={:.2} buoyancy(sub/half/dry)={:.2}/{:.2}/{:.2}",
        terrain_height, surface, terrain_normal.y, submerged, half, dry
    );

    // 2. Heightfield raycast + non-penetrating sphere contact on a slope
    let slope_heights: Vec<f32> = (0..5)
        .flat_map(|_z| (0..5).map(|x| x as f32))
        .collect();
    let field = Heightfield::new(Vec3::ZERO, 5, 1.0, slope_heights);
    let hit = field
        .raycast(&Ray::new(Vec3::new(2.5, 10.0, 2.5), Vec3::DOWN))
        .expect("raycast should hit the slope");
    assert!((hit.point.y - 2.5).abs() < 1.0e-3, "hit y: {}", hit.point.y);
    assert!((hit.distance - 7.5).abs() < 1.0e-3, "hit distance: {}", hit.distance);
    assert!(finite3(hit.normal) && hit.normal.y > 0.5, "hit normal: {:?}", hit.normal);

    let center = Vec3::new(2.5, 3.2, 2.5);
    let contact = field
        .sphere_contact(center, 1.0)
        .expect("sphere should contact the slope");
    assert!(finite3(contact.normal) && contact.normal.y > 0.5);
    assert!(contact.penetration > 0.0 && contact.penetration < 1.0);
    let resolved = center + contact.normal * (contact.penetration + 0.01);
    assert!(
        field.sphere_contact(resolved, 1.0).is_none(),
        "resolved sphere must not penetrate"
    );
    println!(
        "  [PASS] Heightfield: ray hit y={:.2} dist={:.2} normal_y={:.2} | sphere penetration={:.3} resolved_non_penetrating",
        hit.point.y, hit.distance, hit.normal.y, contact.penetration
    );

    // 3. Script VM loop that calls a registered native
    let mut builder = ScriptProgramBuilder::new().globals(1).locals(1);
    let bump = builder.native("bump_counter", 0);
    builder.emit(Instruction::PushInt(0));
    builder.emit(Instruction::StoreLocal(0));

    let loop_head = builder.position();
    builder.emit(Instruction::LoadLocal(0));
    builder.emit(Instruction::PushInt(5));
    builder.emit(Instruction::Lt);
    // Jump over the loop body (and its back-jump) once the counter is 5.
    let exit_offset = (Instruction::LoadLocal(0).encoded_len()
        + Instruction::PushInt(1).encoded_len()
        + Instruction::Add.encoded_len()
        + Instruction::StoreLocal(0).encoded_len()
        + Instruction::CallNative { index: bump, argc: 0 }.encoded_len()
        + Instruction::Jump(0).encoded_len()) as i32;
    builder.emit(Instruction::JumpIfFalse(exit_offset));
    builder.emit(Instruction::LoadLocal(0));
    builder.emit(Instruction::PushInt(1));
    builder.emit(Instruction::Add);
    builder.emit(Instruction::StoreLocal(0));
    builder.emit(Instruction::CallNative { index: bump, argc: 0 });
    let back_jump = builder.position();
    let back_offset = loop_head as i64 - (back_jump + Instruction::Jump(0).encoded_len()) as i64;
    builder.emit(Instruction::Jump(back_offset as i32));
    builder.emit(Instruction::Return);

    let counter = Arc::new(Mutex::new(0i64));
    let counter_native = Arc::clone(&counter);
    let mut registry = NativeRegistry::new();
    registry.register("bump_counter", 0, move |ctx: &mut NativeContext<'_>| {
        let mut count = counter_native.lock().expect("script counter lock");
        *count += 1;
        ctx.set_global(0, *count)?;
        Ok(())
    });
    let mut vm = ScriptVm::new(builder.build(), registry);
    let mut script_ctx = ScriptContext::new();
    let status = vm.run(&mut script_ctx).expect("script VM should run");
    assert_eq!(status, VmStatus::Finished);
    assert_eq!(vm.last_error(), None);
    let final_counter = *counter.lock().expect("script counter lock");
    assert_eq!(final_counter, 5, "native call count");
    assert_eq!(vm.globals(), &[ScriptValue::Int(5)], "script global slot");
    println!(
        "  [PASS] Script VM: native_calls={} global[0]={:?} status={:?} executed={}",
        final_counter, vm.globals()[0], status, vm.instructions_executed()
    );

    // 4. Audio reverb zone + occlusion factor (software mixer, no device)
    let audio = AudioSystem::new(AudioConfig::default());
    assert!(audio.initialize(), "software audio should initialize");
    audio.add_reverb_zone(ReverbZone::sphere(Vec3::new(10.0, 0.0, 0.0), 10.0, 1.0).with_fade(1.0));
    assert_eq!(audio.reverb_zone_count(), 1);
    let inside = audio.reverb_send_at(Vec3::new(10.0, 0.0, 0.0));
    let far = audio.reverb_send_at(Vec3::new(100.0, 0.0, 0.0));
    assert!((inside - 1.0).abs() < 1.0e-5, "inside zone send: {inside}");
    assert_eq!(far, 0.0, "outside zone send: {far}");

    let rms = |buffer: &[f32]| {
        (buffer.iter().map(|s| s * s).sum::<f32>() / buffer.len() as f32).sqrt()
    };
    let render_occlusion = |occlusion: f32| -> Vec<f32> {
        let probe = AudioSystem::new(AudioConfig::default());
        let tone: Vec<f32> = (0..4800)
            .map(|i| (i as f32 / 48000.0 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let sound_id = probe.register_sound(
            Sound::new("occlusion_probe", SoundFormat::PCM16, 48000, 1).with_samples(tone),
        );
        assert!(probe.play_sound(sound_id, None));
        probe.set_sound_occlusion(sound_id, occlusion);
        let mut buffer = vec![0.0f32; 1024 * 2];
        probe.mix_interleaved(&mut buffer);
        probe.shutdown();
        buffer
    };
    let clear = render_occlusion(0.0);
    let blocked = render_occlusion(1.0);
    assert!(blocked.iter().all(|s| s.is_finite()), "occluded mix must stay finite");
    let (clear_rms, blocked_rms) = (rms(&clear), rms(&blocked));
    assert!(
        blocked_rms < clear_rms * 0.5,
        "occlusion must attenuate: clear {clear_rms}, blocked {blocked_rms}"
    );
    println!(
        "  [PASS] Audio: reverb_send inside={:.2} far={:.2} | occlusion rms clear={:.3} blocked={:.3}",
        inside, far, clear_rms, blocked_rms
    );
    audio.shutdown();
    assert!(!audio.is_initialized(), "the audio system must be torn down");
    assert_eq!(audio.voice_count(), 0, "shutdown must stop every voice");
    println!();
}

fn verify_latest_subsystems() {
    println!("--- Animation Layers, Master Bus, Navigation, Population & YCD Integration ---");
    verify_animation_layers();
    verify_master_bus();
    verify_navigation();
    verify_population_traffic();
    verify_ycd_metadata();
    println!();
}

/// Two-layer animation state machine: locomotion on bone 0, a masked upper
/// body on bone 1, driven through a cross-fading transition with an event.
fn verify_animation_layers() {
    // Two synthetic body clips plus an upper-body clip. Bone 0 is the root,
    // bone 1 the chest.
    let mut idle_clip = AnimationClip::new("idle");
    idle_clip.add_channel(
        0,
        TransformTrack::new(Interpolation::Step)
            .with_translation_keys(vec![Keyframe::new(0.0, Vec3::new(1.0, 0.0, 0.0))]),
    );
    let mut run_clip = AnimationClip::new("run");
    run_clip.add_channel(
        0,
        TransformTrack::new(Interpolation::Linear).with_translation_keys(vec![
            Keyframe::new(0.0, Vec3::new(5.0, 0.0, 0.0)),
            Keyframe::new(2.0, Vec3::new(5.0, 0.0, 0.0)),
        ]),
    );
    let mut upper_clip = AnimationClip::new("upper");
    for (bone, position) in [(0usize, Vec3::new(9.0, 0.0, 0.0)), (1, Vec3::new(7.0, 0.0, 0.0))] {
        upper_clip.add_channel(
            bone,
            TransformTrack::new(Interpolation::Step)
                .with_translation_keys(vec![Keyframe::new(0.0, position)]),
        );
    }
    let clips = vec![idle_clip, run_clip, upper_clip];

    let mut locomotion = StateMachine::new(&clips, 2);
    let idle = locomotion.add_state(AnimState::new("idle", 0));
    let run = locomotion.add_state(AnimState::new("run", 1).with_event("footstep", 0.5));
    locomotion.add_transition(
        Transition::new(idle, run)
            .with_duration(1.0)
            .with_condition(Condition::flag("sprint")),
    );

    let mut upper = StateMachine::new(&clips, 2);
    upper.add_state(AnimState::new("upper", 2));

    // The upper layer may only write the chest bone.
    let mut mask = BlendMask::filled(2, 0.0);
    mask.set_weight(1, 1.0);

    let mut layered = LayeredStateMachine::new(vec![
        StateLayer::new("locomotion", locomotion),
        StateLayer::new("upper", upper).with_mask(mask),
    ]);
    assert_eq!(layered.layer_count(), 2, "two-layer machine");

    let mut params = ParameterSet::new();
    let mut events = Vec::new();

    let rest = layered.update(0.0, &params);
    assert!((rest.pose.locals[0].position.x - 1.0).abs() < 1.0e-6);
    events.extend(rest.events);

    params.set_flag("sprint", true);
    let start = layered.update(0.0, &params);
    assert!(
        (start.pose.locals[0].position.x - 1.0).abs() < 1.0e-6,
        "a cross-fade starts on the source pose"
    );

    let mid = layered.update(0.5, &params);
    assert!(
        (mid.pose.locals[0].position.x - 3.0).abs() < 1.0e-5,
        "smoothstep midpoint should blend 1 and 5 to 3, got {}",
        mid.pose.locals[0].position.x
    );
    events.extend(mid.events);

    let settled = layered.update(0.5, &params);
    events.extend(settled.events);
    assert!(
        (settled.pose.locals[0].position.x - 5.0).abs() < 1.0e-5,
        "the fade must land on the run pose"
    );

    let footstep = events
        .iter()
        .find(|event| event.event.event == "footstep")
        .expect("the run state's footstep event must fire");
    assert_eq!(footstep.layer, 0, "the event belongs to the locomotion layer");
    assert_eq!(footstep.event.state, "run");

    // Mask isolation: the upper clip authors both bones, but the mask only
    // lets bone 1 through, so bone 0 keeps the locomotion value.
    assert!(
        (settled.pose.locals[0].position.x - 5.0).abs() < 1.0e-5,
        "mask must isolate bone 0, got {}",
        settled.pose.locals[0].position.x
    );
    assert!(
        (settled.pose.locals[1].position.x - 7.0).abs() < 1.0e-5,
        "the upper layer owns bone 1, got {}",
        settled.pose.locals[1].position.x
    );

    println!(
        "  [PASS] Animation state machine: layers=2 blended_bone0={:.2} final_bone0={:.2} event={:?} mask_bone1={:.1}",
        mid.pose.locals[0].position.x,
        settled.pose.locals[0].position.x,
        footstep.event.event,
        settled.pose.locals[1].position.x
    );
}

/// Master bus: a loud sine through the EQ, compressor and limiter must stay
/// bounded, finite and quieter than the input, while a bypassed bus is
/// bit-identical.
fn verify_master_bus() {
    const RATE: f32 = 48_000.0;
    let mut bus = MasterBus::new(RATE);
    assert!(!bus.is_active(), "the master bus starts fully bypassed");

    let corpus = [
        0.0f32, -0.0, 0.5, -0.5, 1.0e-30, 3.0e38, -3.0e38, 0.123_456_79,
    ];
    for &left in &corpus {
        for &right in &corpus {
            let (out_left, out_right) = bus.process_frame(left, right);
            assert_eq!(out_left.to_bits(), left.to_bits(), "bypass changed {left}");
            assert_eq!(out_right.to_bits(), right.to_bits(), "bypass changed {right}");
        }
    }

    bus.eq_mut(EqBand::Peak).configure(440.0, 12.0, 1.0);
    bus.eq_mut(EqBand::Peak).set_enabled(true);
    bus.compressor_mut().set_settings(CompressorSettings {
        enabled: true,
        threshold_db: -18.0,
        ratio: 8.0,
        attack_seconds: 0.002,
        release_seconds: 0.05,
        knee_db: 3.0,
        makeup_db: 0.0,
    });
    bus.limiter_mut().set_enabled(true);
    bus.limiter_mut().set_threshold(0.8);
    assert!(bus.is_active());

    let amplitude = 0.9f32;
    let settle = RATE as usize / 2;
    let (mut input_peak, mut output_peak) = (0.0f32, 0.0f32);
    let (mut settled_output_peak, mut input_energy, mut output_energy) = (0.0f32, 0.0f64, 0.0f64);
    for index in 0..RATE as usize {
        let sample =
            (index as f32 / RATE * 440.0 * std::f32::consts::TAU).sin() * amplitude;
        input_peak = input_peak.max(sample.abs());
        let (left, right) = bus.process_frame(sample, sample);
        assert!(left.is_finite() && right.is_finite(), "frame {index} is not finite");
        assert!(
            left.abs() <= 1.0 && right.abs() <= 1.0,
            "frame {index} escaped the limiter: {left}/{right}"
        );
        output_peak = output_peak.max(left.abs()).max(right.abs());
        if index >= settle {
            settled_output_peak = settled_output_peak.max(left.abs()).max(right.abs());
        }
        input_energy += f64::from(sample) * f64::from(sample);
        output_energy += f64::from(left) * f64::from(left);
    }
    assert!(output_peak <= 1.0, "the chain must stay bounded: {output_peak}");
    assert!(
        settled_output_peak < input_peak,
        "the settled chain must be quieter than the input peak: {settled_output_peak} vs {input_peak}"
    );
    assert!(
        output_energy < input_energy,
        "the chain must remove energy: {output_energy} vs {input_energy}"
    );
    assert!(
        bus.compressor().gain_reduction_db() > 0.0,
        "the compressor meter must show gain reduction"
    );

    println!(
        "  [PASS] Master bus: in_peak={:.3} peak={:.3} settled={:.3} gr={:.1}dB bounded+finite (bypass bit-identical)",
        input_peak,
        output_peak,
        settled_output_peak,
        bus.compressor().gain_reduction_db()
    );
}

/// Navigation: a walled grid bridged by a portal, then hierarchical A* against
/// an independent plain A* on a larger grid.
fn verify_navigation() {
    let mut grid = NavGrid::new(10, 10, 1.0, Vec3::ZERO);
    for z in 0..10 {
        grid.set_blocked(5, z, true);
    }
    assert!(
        grid.find_path_cells((2, 5), (8, 5)).is_none(),
        "the wall must sever the grid"
    );

    grid.add_portal((4, 5), (6, 5), 1.0);
    assert_eq!(grid.portal_count(), 2, "a portal is bidirectional");

    let path = grid
        .find_path_cells((2, 5), (8, 5))
        .expect("the portal must reconnect the grid");
    assert!(
        path.cells.iter().all(|&(x, z)| grid.is_walkable(x, z)),
        "the path crosses a wall"
    );
    for pair in path.cells.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let adjacent = a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1;
        let portal_step = (a == (4, 5) && b == (6, 5)) || (a == (6, 5) && b == (4, 5));
        assert!(
            adjacent || portal_step,
            "invalid step {a:?} -> {b:?}"
        );
    }
    assert!(
        path.cells.contains(&(4, 5)) && path.cells.contains(&(6, 5)),
        "the path must use the portal"
    );
    assert!(!grid.line_walkable((4, 5), (6, 5)), "the portal spans a wall");
    assert!(
        (path.cost - 6.0).abs() < 1.0e-3,
        "2 cells + portal(2) + 2 cells should cost 6, got {}",
        path.cost
    );
    assert!(path.points.len() >= 2 && path.length > 0.0 && path.length.is_finite());

    // Large grid: NavGrid switches to its cluster heuristic here. The optimum
    // must still equal an independent plain A*.
    let mut large = NavGrid::new(120, 120, 1.0, Vec3::ZERO);
    for z in 0..100 {
        if z != 40 {
            large.set_blocked(60, z, true);
        }
    }
    for x in 20..90 {
        if x != 55 {
            large.set_blocked(x, 80, true);
        }
    }
    let hierarchical = large
        .find_path_cells((1, 1), (118, 118))
        .expect("hierarchical path");
    let plain = plain_astar_cost(&large, (1, 1), (118, 118)).expect("plain A* path");
    assert!(
        (hierarchical.cost - plain).abs() < 1.0e-3,
        "hierarchical cost {} differs from plain A* {}",
        hierarchical.cost,
        plain
    );
    assert!(
        hierarchical.cells.iter().all(|&(x, z)| large.is_walkable(x, z)),
        "the hierarchical path crosses a wall"
    );

    println!(
        "  [PASS] Navigation: portal path cells={} cost={:.2} | 120x120 hierarchical={:.2} == plain A*={:.2}",
        path.cells.len(),
        path.cost,
        hierarchical.cost,
        plain
    );
}

/// An independent plain A* over the public NavGrid API, mirroring the module's
/// octile heuristic and step costs. Used as the reference for the hierarchical
/// search.
fn plain_astar_cost(grid: &NavGrid, start: (usize, usize), goal: (usize, usize)) -> Option<f32> {
    let width = grid.width();
    let index = |(x, z): (usize, usize)| z * width + x;
    let heuristic = |(x, z): (usize, usize)| {
        let dx = x.abs_diff(goal.0) as f32;
        let dz = z.abs_diff(goal.1) as f32;
        let (max, min) = (dx.max(dz), dx.min(dz));
        (max + (std::f32::consts::SQRT_2 - 1.0) * min) * grid.cell_size()
    };

    let mut distance = vec![f32::INFINITY; grid.cell_count()];
    let mut heap = BinaryHeap::new();
    if !grid.is_walkable(start.0, start.1) || !grid.is_walkable(goal.0, goal.1) {
        return None;
    }
    distance[index(start)] = 0.0;
    heap.push(Open {
        f: heuristic(start),
        index: index(start),
    });

    while let Some(Open { f, index: current }) = heap.pop() {
        let cost_so_far = distance[current];
        if f > cost_so_far + heuristic((current % width, current / width)) + 1.0e-4 {
            continue;
        }
        if current == index(goal) {
            return Some(cost_so_far);
        }
        let (x, z) = (current % width, current / width);
        for dz in -1isize..=1 {
            for dx in -1isize..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let (nx, nz) = (x as isize + dx, z as isize + dz);
                if nx < 0 || nz < 0 {
                    continue;
                }
                let (nx, nz) = (nx as usize, nz as usize);
                if !grid.is_walkable(nx, nz) {
                    continue;
                }
                let diagonal = dx != 0 && dz != 0;
                if diagonal && (!grid.is_walkable(nx, z) || !grid.is_walkable(x, nz)) {
                    continue;
                }
                let step = if diagonal {
                    std::f32::consts::SQRT_2
                } else {
                    1.0
                } * grid.cost(nx, nz)
                    * grid.cell_size();
                let next = cost_so_far + step;
                let neighbour = index((nx, nz));
                if next + 1.0e-5 < distance[neighbour] {
                    distance[neighbour] = next;
                    heap.push(Open {
                        f: next + heuristic((nx, nz)),
                        index: neighbour,
                    });
                }
            }
        }
    }
    None
}

/// Min-heap entry for plain A*.
struct Open {
    f: f32,
    index: usize,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        // `total_cmp` keeps Eq consistent with Ord when a cost is NaN.
        self.f.total_cmp(&other.f) == Ordering::Equal && self.index == other.index
    }
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        // `partial_cmp().unwrap_or(Equal)` equated NaN with every cost, which
        // breaks the total order a `BinaryHeap` relies on.
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Ambient population: a closed traffic loop stepped for a few hundred frames.
/// Counts must stay within capacity and same-lane vehicles must keep their
/// bumper gap.
fn verify_population_traffic() {
    let mut roads = RoadNetwork::new();
    roads.add_node(1, Vec3::new(0.0, 0.0, 0.0), false);
    roads.add_node(2, Vec3::new(0.0, 0.0, 200.0), false);
    roads.add_node(3, Vec3::new(200.0, 0.0, 200.0), false);
    roads.add_node(4, Vec3::new(200.0, 0.0, 0.0), false);
    roads.add_lane(10, 1, 2, 70.0);
    roads.add_lane(11, 2, 3, 70.0);
    roads.add_lane(12, 3, 4, 70.0);
    roads.add_lane(13, 4, 1, 70.0);

    let config = PopulationConfig {
        max_vehicles: 12,
        max_pedestrians: 8,
        despawn_radius: 400.0,
        ..PopulationConfig::default()
    };
    let (max_vehicles, max_pedestrians) = (config.max_vehicles, config.max_pedestrians);
    let mut population = PopulationManager::new(config, roads);
    let player = Vec3::new(100.0, 0.0, 100.0);
    let forward = Vec3::new(0.0, 0.0, 1.0);

    let mut peak_vehicles = 0usize;
    let mut peak_pedestrians = 0usize;
    for frame in 0..400 {
        population.update(1.0 / 60.0, player, forward);

        assert!(
            population.vehicle_count() <= max_vehicles,
            "frame {frame}: {} vehicles over capacity {max_vehicles}",
            population.vehicle_count()
        );
        assert!(
            population.pedestrian_count() <= max_pedestrians,
            "frame {frame}: {} pedestrians over capacity {max_pedestrians}",
            population.pedestrian_count()
        );
        peak_vehicles = peak_vehicles.max(population.vehicle_count());
        peak_pedestrians = peak_pedestrians.max(population.pedestrian_count());

        for vehicle in &population.vehicles {
            assert!(
                vehicle.position.x.is_finite()
                    && vehicle.position.y.is_finite()
                    && vehicle.position.z.is_finite(),
                "frame {frame}: non-finite vehicle position {:?}",
                vehicle.position
            );
            assert!(
                vehicle.speed.is_finite() && vehicle.speed >= 0.0,
                "frame {frame}: bad vehicle speed {}",
                vehicle.speed
            );
        }

        // Bumper gap between vehicles sharing a lane: 4.4 m vehicle length plus
        // the 2 m minimum following gap.
        let network = &population.road_network;
        for lane in network.lanes.values() {
            let (Some(start_node), Some(end_node)) =
                (network.nodes.get(&lane.start_node_id), network.nodes.get(&lane.end_node_id))
            else {
                continue;
            };
            let delta = end_node.position - start_node.position;
            let length = delta.length();
            if length <= 1.0e-3 {
                continue;
            }
            let direction = delta / length;
            let mut progress: Vec<f32> = population
                .vehicles
                .iter()
                .filter(|vehicle| vehicle.current_lane_id == lane.id)
                .map(|vehicle| (vehicle.position - start_node.position).dot(&direction))
                .collect();
            progress.sort_by(f32::total_cmp);
            for pair in progress.windows(2) {
                let bumper_gap = pair[1] - pair[0] - 4.4;
                assert!(
                    bumper_gap >= 2.0 - 1.0e-2,
                    "frame {frame}: lane {} bumper gap {bumper_gap} below the 2 m minimum",
                    lane.id
                );
            }
        }
    }
    assert!(peak_vehicles > 0, "traffic never spawned");
    assert!(peak_pedestrians > 0, "pedestrians never spawned");

    println!(
        "  [PASS] Population: 400 frames peak_vehicles={peak_vehicles}/{max_vehicles} peak_peds={peak_pedestrians}/{max_pedestrians} min-gap>={:.1}m",
        2.0
    );
}

/// YCD metadata: parse one local vehicle clip dictionary and check the
/// frame-count identity. Skips explicitly when no local archive is readable.
fn verify_ycd_metadata() {
    const FRAMES_PER_SECOND: f64 = 30.0;
    let in_repo = Path::new("game/assets/extracted/levels/gta5/vehicles.rpf");
    let install = Path::new(r"D:\Games\Grand Theft Auto V\mods\x64e.rpf");
    let mut found: Option<(String, String, u16, f32)> = None;

    if in_repo.exists() {
        if let Ok(mut archive) = RpfArchive::open(in_repo) {
            found = first_vehicle_clip(&mut archive);
        }
    }
    if found.is_none() && install.exists() {
        if let Ok(outer) = RpfArchive::open(install) {
            if let Some(RpfEntry::BinaryFile(file)) =
                outer.get_entry("levels/gta5/vehicles.rpf").cloned()
            {
                if !file.is_compressed() {
                    if let Ok(reader) =
                        BoundedFile::open(install, file.file_offset, file.on_disk_size())
                    {
                        if let Ok(mut inner) = RpfArchive::from_reader(reader) {
                            found = first_vehicle_clip(&mut inner);
                        }
                    }
                }
            }
        }
    }

    match found {
        Some((path, name, frame_count, duration)) => {
            let expected = (f64::from(duration) * FRAMES_PER_SECOND + 1.0).round() as u32;
            assert_eq!(
                u32::from(frame_count),
                expected,
                "{path}: frameCount {frame_count} != round({duration} * 30 + 1) = {expected}"
            );
            println!(
                "  [PASS] YCD metadata: {path} clip={name} frameCount={frame_count} duration={duration:.4}s == round(duration*30+1)"
            );
        }
        None => {
            println!(
                "  [SKIP] YCD metadata: no readable local vehicle clip dictionary (vehicles.rpf absent, encrypted or unreadable)"
            );
        }
    }
}

/// Parses the first readable `va_*.ycd` of a vehicles archive, returning
/// `(path, clip name, frame count, duration)`.
fn first_vehicle_clip<R: Read + Seek>(archive: &mut RpfArchive<R>) -> Option<(String, String, u16, f32)> {
    if !archive.encryption().is_unencrypted() {
        return None;
    }
    let mut paths: Vec<String> = archive
        .entries()
        .iter()
        .filter(|entry| matches!(entry, RpfEntry::ResourceFile(_)))
        .filter(|entry| {
            let name = entry.name().to_ascii_lowercase();
            name.starts_with("va_") && name.ends_with(".ycd")
        })
        .map(|entry| entry.virtual_path().to_string())
        .collect();
    paths.sort();

    for path in paths {
        let Ok(dictionary) = YcdDictionary::from_rpf_path(archive, &path) else {
            continue;
        };
        if let Some(clip) = dictionary.clips.first() {
            return Some((
                path,
                clip.basename().to_string(),
                clip.frame_count,
                clip.duration,
            ));
        }
    }
    None
}

/// Bounded read-only view over a region of a file, so the inner
/// `vehicles.rpf` can be parsed without materialising the whole archive.
struct BoundedFile {
    file: std::fs::File,
    start: u64,
    len: u64,
    position: u64,
}

impl BoundedFile {
    fn open(path: &Path, start: u64, len: u64) -> std::io::Result<Self> {
        let mut file = std::fs::File::open(path)?;
        file.seek(SeekFrom::Start(start))?;
        Ok(Self {
            file,
            start,
            len,
            position: 0,
        })
    }
}

impl Read for BoundedFile {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self.len.saturating_sub(self.position);
        if remaining == 0 || buffer.is_empty() {
            return Ok(0);
        }
        let wanted = buffer.len().min(remaining as usize);
        let read = self.file.read(&mut buffer[..wanted])?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for BoundedFile {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let target: i128 = match from {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(delta) => i128::from(self.position) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.len) + i128::from(delta),
        };
        if target < 0 || target > i128::from(self.len) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek outside the bounded RPF region",
            ));
        }
        self.position = target as u64;
        self.file.seek(SeekFrom::Start(self.start + self.position))?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A per-process scratch path; tests never touch `docs/render_frame.bmp`.
    fn temp_bmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ferge-showcase-{}-{name}.bmp", std::process::id()))
    }

    #[test]
    fn banner_crate_count_matches_the_workspace() {
        let manifest =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
                .expect("read the workspace manifest");
        let members = manifest
            .lines()
            .skip_while(|line| !line.trim_start().starts_with("members = ["))
            .skip(1)
            .take_while(|line| !line.trim_start().starts_with(']'))
            .filter(|line| line.trim_start().starts_with("\"crates/"))
            .count();
        assert_eq!(
            members, WORKSPACE_LIBRARY_CRATES,
            "the showcase banner's crate count is stale"
        );
    }

    #[test]
    fn frame_size_validation_rejects_unrepresentable_bmp_dimensions() {
        assert!(validate_frame_size(FRAME_WIDTH, FRAME_HEIGHT).is_ok());
        assert!(validate_frame_size(0, 480).is_err());
        assert!(validate_frame_size(640, 0).is_err());
        assert!(validate_frame_size(i32::MAX as u32 + 1, 1).is_err());
        assert!(validate_frame_size(1, i32::MAX as u32 + 1).is_err());
        // 3 bytes per pixel padded to 4: 65536 x 65536 rows overflow the u32 size field.
        assert!(bmp_pixel_bytes(1 << 16, 1 << 16).is_none());
        assert!(bmp_pixel_bytes(1, u32::MAX).is_none());
        // The largest 4-byte-aligned payload that still fits with the 54-byte header.
        let max_rows = ((u64::from(u32::MAX) - BMP_HEADER_BYTES) / 4) as u32;
        assert!(bmp_pixel_bytes(1, max_rows).is_some());
        assert!(bmp_pixel_bytes(1, max_rows + 1).is_none());
    }

    #[test]
    fn finite_guard_rejects_nan_and_infinity() {
        assert!(all_finite(&[0.0, -1.5, f32::MAX, f32::MIN_POSITIVE]));
        assert!(all_finite(&[]));
        assert!(!all_finite(&[1.0, f32::NAN]));
        assert!(!all_finite(&[f32::INFINITY]));
        assert!(!all_finite(&[f32::NEG_INFINITY]));
    }

    #[test]
    fn weather_transition_settles_and_reports_rain() {
        let mut env = EnvironmentSystem::new();
        env.set_weather(WeatherPreset::Rain, 2.0);
        assert!(
            settle_weather(&mut env, 1.0 / 60.0, 600),
            "the rain transition must settle"
        );
        assert_eq!(env.current_weather, WeatherPreset::Rain);
        assert_eq!(env.transition_progress, 1.0);

        // A non-finite step can never advance the transition; the helper stays bounded.
        let mut stuck = EnvironmentSystem::new();
        stuck.set_weather(WeatherPreset::Rain, 2.0);
        assert!(!settle_weather(&mut stuck, f32::NAN, 10));
        assert!(stuck.transition_progress.is_finite());
    }

    #[test]
    fn export_failure_is_reported_not_swallowed() {
        let pass = SoftwareRasterPass::new(4, 4);
        // A NUL byte is invalid in a Windows path, so the write fails.
        let outcome = export_frame_bmp(&pass, Path::new("render\0frame.bmp"));
        match outcome {
            Err(ShowcaseError::Export { .. }) => {}
            other => panic!("expected an export error, got {other:?}"),
        }
    }

    #[test]
    fn showcase_frame_export_is_deterministic_and_well_formed() {
        let first_path = temp_bmp("determinism-a");
        let second_path = temp_bmp("determinism-b");
        demonstrate_3d_pipeline_to(&first_path).expect("first showcase export");
        demonstrate_3d_pipeline_to(&second_path).expect("second showcase export");

        let first = std::fs::read(&first_path).expect("read the first frame");
        let second = std::fs::read(&second_path).expect("read the second frame");
        assert_eq!(first, second, "the showcase frame must be deterministic");

        let payload =
            bmp_pixel_bytes(FRAME_WIDTH, FRAME_HEIGHT).expect("valid frame size") as usize;
        assert_eq!(first.len(), BMP_HEADER_BYTES as usize + payload);
        assert_eq!(&first[0..2], b"BM");
        let file_size = u32::from_le_bytes(first[2..6].try_into().unwrap());
        assert_eq!(
            file_size as usize,
            first.len(),
            "the header size must match the file"
        );
        assert_eq!(
            u32::from_le_bytes(first[18..22].try_into().unwrap()),
            FRAME_WIDTH
        );
        assert_eq!(
            u32::from_le_bytes(first[22..26].try_into().unwrap()),
            FRAME_HEIGHT
        );
        assert_eq!(u16::from_le_bytes(first[28..30].try_into().unwrap()), 24);
        assert_eq!(
            u32::from_le_bytes(first[34..38].try_into().unwrap()) as usize,
            payload
        );
        assert!(
            first[BMP_HEADER_BYTES as usize..]
                .as_chunks::<3>()
                .0
                .iter()
                .any(|pixel| pixel != &[0, 0, 0]),
            "the exported frame must not be blank"
        );
    }

    #[test]
    fn open_heap_orders_non_finite_costs_totally() {
        let nan = Open { f: f32::NAN, index: 0 };
        let finite = Open { f: 1.0, index: 1 };
        // `partial_cmp().unwrap_or(Equal)` used to equate NaN with every cost.
        assert_ne!(nan.cmp(&finite), Ordering::Equal);
        assert_ne!(finite.cmp(&nan), Ordering::Equal);
        // Eq must agree with Ord for the same values.
        assert!(nan == Open { f: f32::NAN, index: 0 });
        assert!(nan != finite);
        // Finite costs keep the min-heap order.
        assert_eq!(finite.cmp(&Open { f: 2.0, index: 2 }), Ordering::Greater);
    }

    #[test]
    fn audio_shutdown_stops_voices() {
        let audio = AudioSystem::new(AudioConfig::default());
        assert!(audio.initialize());
        let sound = audio.register_sound(
            Sound::new("cleanup_probe", SoundFormat::PCM16, 48_000, 1)
                .with_samples(vec![0.25; 480]),
        );
        assert!(audio.play_sound(sound, None));
        assert!(audio.voice_count() > 0, "the probe must own a voice");
        audio.shutdown();
        assert_eq!(audio.voice_count(), 0, "shutdown must stop every voice");
        assert!(!audio.is_initialized());
    }
}
