use std::time::Instant;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use ow_math::{Mat4, Quat, Transform, Vec2, Vec3, Vec4};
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
use ow_render::material::MaterialProperty;
use ow_render::gpu_deferred::{
    clamp_history, clip_in_view, cycle_accumulate, jittered_projection, motion_history_accepts,
    motion_vector_between, orthographic_projection, resolve_cycle, sanitize_color,
    taa_history_weight, taa_jitter, GpuCascade, GpuDeferred, GpuInstancedObject,
    GpuInstancedObjectHistory, GpuLighting, GpuMaterial, GpuObject, GpuObjectHistory,
    GpuPointLight, GpuSpotLight,
};
use ow_render::gpu_mesh::InstancedMeshBatch;
use ow_platform::gl;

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
    println!("╔══════════════════════════════════════════════════════════╗");
    println!("║               Ferge Engine BENCHMARK SUITE               ║");
    println!("║          High-Performance Subsystem Auditing             ║");
    println!("╚══════════════════════════════════════════════════════════╝");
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
    if want("gpu") || want("deferred") {
        // An explicit `gpu`/`deferred` filter makes a missing GL context a hard
        // error; the unfiltered full run only warns so the non-GPU suites
        // still complete on headless machines.
        let require_gpu = only
            .as_deref()
            .is_some_and(|filter| filter.contains("gpu") || filter.contains("deferred"));
        bench_deferred_gpu(deferred_cpu_ms, require_gpu);
    }
    if want("audio") { bench_audio(); }
    if want("navigation") { bench_navigation(); }
    if want("texture") { bench_texture_streaming(); }
    if want("rsc7") { bench_rsc7(); }
    if want("rasterizer") { bench_rasterizer(); }
    #[cfg(not(test))]
    {
        if want("district") { district_bench::run(); }
    }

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
            "  {:>4} simultaneous 4-wheel vehicles : {:>6.2} µs/frame | {:>5.2} µs/veh/step | {:>6.0} FPS headroom",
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

    // Register a 40x40 world grid (1,600 sectors = 16 km²)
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
        "  1,600 sector grid streaming updates : {:>6.2} µs/update | {:>6.0} updates/sec (active: {})",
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
        "  {:>4} concurrent script fibers : {:>6.2} µs/frame | {:>5.2} ns/fiber/tick | {:>6.0} FPS headroom",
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

    // By design, not an unvisited default (CSM-4): this is the per-pass timing
    // sweep, so it measures one shadow map on purpose. The number here is the
    // timing baseline the shadow/geometry/lighting/post split has always
    // reported; the multi-cascade scheme is measured by the GPU suite and
    // compared for parity by `parity_scene_cascaded_shadows`.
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
    // Separate metric, never mixed into the numbers above: the shipped scheme
    // is 4 cascades at 1024 (`prologue/src/render.rs`), so measuring only the
    // single-map baseline hid the cost of the path the game actually runs
    // (CSM-4/CSM-16: "nothing measures it"). Same scene, same pass type, own
    // line, and the frame really fits 4 cascades before the number is printed.
    let cascaded = parity_shadow_pass(PARITY_CASCADE_COUNT);
    let cascade_frames = 4u32;
    let cascade_t = Instant::now();
    for _ in 0..cascade_frames {
        cascaded.execute(&renderer);
    }
    let cascade_ms = cascade_t.elapsed().as_secs_f64() / cascade_frames as f64 * 1000.0;
    assert_eq!(
        renderer.deferred_frame().cascade_count(),
        PARITY_CASCADE_COUNT,
        "the cascade timing line must measure the shipped cascade count, not the single map"
    );
    println!(
        "  Shadow 1024^2 x{} cascades : {:>7.2} ms/frame (separate metric, not part of the total above)",
        PARITY_CASCADE_COUNT, cascade_ms
    );
    // Restore the single-map configuration the rest of this section asserts on.
    shadow.execute(&renderer);
    assert_eq!(renderer.deferred_frame().cascade_count(), 1);

    let frame = renderer.deferred_frame();
    assert!(frame.gbuffer.read().occupied() > 0);
    assert!(frame.post.read().final_target.pixels.iter().any(|p| p.x > 0.0));
    total / frames * 1000.0
}

fn bench_deferred_gpu(cpu_total_ms: f64, require_gpu: bool) {
    bench_section("Deferred Render Pipeline - GPU (ow-render / OpenGL)");

    let unavailable = |what: &str, error: &str| {
        if require_gpu {
            panic!("GPU benchmark was requested but {what} is unavailable: {error}");
        }
        println!(
            "  {what} unavailable: {error} (skipping GPU suite; run `benchmark gpu` to make this an error)"
        );
    };

    let window = match ow_platform::NativeWindow::from_config(&ow_platform::WindowConfig {
        title: "Ferge GPU benchmark".to_string(),
        width: 640,
        height: 480,
        visible: false,
        ..ow_platform::WindowConfig::default()
    }) {
        Ok(window) => window,
        Err(e) => {
            unavailable("GPU context", &e.to_string());
            return;
        }
    };
    if let Err(e) = window.init_gl_context() {
        unavailable("GPU context", &e.to_string());
        return;
    }
    let gpu = match ow_render::gpu_deferred::GpuDeferred::new(640, 480) {
        Ok(gpu) => gpu,
        Err(e) => {
            unavailable("GPU pipeline", &e);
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
            bones: None,
            bone_count: 0,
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
            cast_shadows: false,
        },
        ow_render::gpu_deferred::GpuPointLight {
            position: Vec3::new(-4.0, 2.0, -2.0),
            color: Vec3::new(0.2, 0.4, 1.0),
            intensity: 1.5,
            radius: 7.0,
            cast_shadows: false,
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
    // Separate metric, never mixed into the number above: the game ships four
    // 1024^2 directional cascades (`SHADOW_MAP_SIZE`/`SHADOW_CASCADE_COUNT` in
    // `prologue/src/render.rs`), so the single-map frame time hides the cost of
    // the shadow scheme actually rendered. Same scene, lights and camera; only
    // the shadow scheme differs, and the cascade array is 1024^2 on the GPU.
    let mut cascade_pass = ShadowPass::new(PARITY_SHADOW_MAP_SIZE, PARITY_CASCADE_COUNT);
    cascade_pass.update_cascades(&view, 60f32.to_radians(), 640.0 / 480.0, 0.1, 200.0, light_dir);
    let gpu_cascades = GpuCascade::from_shadow_pass(&cascade_pass);
    assert_eq!(
        gpu_cascades.len(),
        PARITY_CASCADE_COUNT as usize,
        "the cascade timing must measure the shipped cascade count"
    );
    let cascade_lighting = GpuLighting {
        point_lights: &point_lights,
        spot_lights: &spot_lights,
        ..GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO).with_cascades(&gpu_cascades)
    };
    for _ in 0..3 {
        gpu.render(&objects, &view, &projection, &cascade_lighting);
    }
    gpu.finish();
    let t0 = Instant::now();
    for _ in 0..frames {
        gpu.render(&objects, &view, &projection, &cascade_lighting);
    }
    gpu.finish();
    let cascade_gpu_ms = t0.elapsed().as_secs_f64() / frames as f64 * 1000.0;
    println!(
        "  640x480 x{} cascades       : {:>7.2} ms/frame | {:>+6.2} ms vs single map (separate metric)",
        PARITY_CASCADE_COUNT,
        cascade_gpu_ms,
        cascade_gpu_ms - gpu_ms
    );
    // The readbacks below expect the single-map frame that was timed above,
    // so put it back before reading the pixel and the lighting buffer.
    gpu.render(&objects, &view, &projection, &lighting);
    gpu.finish();

    let pixel = gpu.read_pixel(320, 240);
    println!("  centre pixel RGBA           : {pixel:?}");
    assert!(
        pixel.iter().any(|channel| *channel != 0),
        "GPU frame should not be black"
    );

    // -- Tolerance-based lighting parity against the software reference --
    let reference = parity_reference(eye, view, projection);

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
                .with_range(light.radius)
                .with_shadows(false),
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
    // Load-bearing single map (CSM-4): the `GpuLighting` this scene submits sets
    // no `cascades`, so the GPU renders exactly one directional map. Fitting one
    // cascade here is what makes the comparison a comparison; the multi-cascade
    // scheme is compared by `parity_scene_cascaded_shadows`.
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
    let mut software_occupied = 0usize;
    let mut gpu_occupied = 0usize;
    let mut missing_on_gpu = 0usize;
    let mut extra_on_gpu = 0usize;
    let mut software_alpha_mismatch = 0usize;
    let mut diffs: Vec<f32> = Vec::with_capacity(gpu_lighting.len());
    let mut max_diff = 0.0f32;
    let mut max_at = 0usize;
    for (index, (software_pixel, gpu_pixel)) in software.iter().zip(gpu_lighting.iter()).enumerate() {
        let software_covered = software_depth[index] < 1.0;
        let gpu_covered = gpu_pixel.w >= 0.5;
        if software_covered {
            software_occupied += 1;
        }
        if (software_pixel.w >= 0.5) != software_covered {
            software_alpha_mismatch += 1;
        }
        if gpu_covered {
            gpu_occupied += 1;
        }
        match (software_covered, gpu_covered) {
            (true, true) => {
                let diff = (software_pixel.x - gpu_pixel.x)
                    .abs()
                    .max((software_pixel.y - gpu_pixel.y).abs())
                    .max((software_pixel.z - gpu_pixel.z).abs());
                error += ((software_pixel.x - gpu_pixel.x).abs()
                    + (software_pixel.y - gpu_pixel.y).abs()
                    + (software_pixel.z - gpu_pixel.z).abs()) as f64
                    / 3.0;
                compared += 1;
                if diff > max_diff {
                    max_diff = diff;
                    max_at = index;
                }
                diffs.push(diff);
            }
            (true, false) => missing_on_gpu += 1,
            (false, true) => extra_on_gpu += 1,
            (false, false) => {}
        }
    }
    diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let percentile = |p: f64| -> f32 {
        if diffs.is_empty() {
            0.0
        } else {
            diffs[(((diffs.len() - 1) as f64 * p).round() as usize).min(diffs.len() - 1)]
        }
    };
    let p95 = percentile(0.95);
    let p99 = percentile(0.99);
    let mae = error / compared.max(1) as f64;
    println!(
        "  lighting parity (GPU vs software): MAE {mae:.4} over {compared} covered pixels | p95 {p95:.4} p99 {p99:.4}"
    );
    println!(
        "  coverage: software {software_occupied} px | gpu {gpu_occupied} px | missing on gpu {missing_on_gpu} | extra on gpu {extra_on_gpu} | alpha mismatches {software_alpha_mismatch}"
    );
    {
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
    let mut probed: HashMap<usize, [Vec4; 3]> = HashMap::new();
    {
        let frame = reference.deferred_frame();
        let gbuffer = frame.gbuffer.read();
        let classification = classify_parity(
            640,
            480,
            &software,
            &gpu_lighting,
            &software_depth,
            &gbuffer.normal.pixels,
            &[],
            |index| {
                let x = index % 640;
                let y = index / 640;
                let gpu_pixel = *probed
                    .entry(index)
                    .or_insert_with(|| gpu.read_gbuffer_pixel(x as i32, 479 - y as i32));
                SurfaceSample {
                    software_normal: gbuffer.normal.pixels[index],
                    gpu_normal: gpu_pixel[1],
                    software_position: gbuffer.position.pixels[index],
                    gpu_position: gpu_pixel[2],
                }
            },
        );
        let interior_mae = classification.interior_error / classification.interior_count.max(1) as f64;
        let edge_mae = classification.edge_error / classification.edge_count.max(1) as f64;
        println!(
            "  interior MAE {interior_mae:.4} ({} px) | edge MAE {edge_mae:.4} ({} px) | interior max diff {:.4} at ({}, {})",
            classification.interior_count,
            classification.edge_count,
            classification.max_interior_diff,
            classification.max_interior_at % 640,
            classification.max_interior_at / 640
        );
        println!(
            "  diff histogram: <0.02 {} | <0.05 {} | <0.1 {} | <0.2 {} | >=0.2 {}",
            classification.buckets[0],
            classification.buckets[1],
            classification.buckets[2],
            classification.buckets[3],
            classification.buckets[4]
        );
        println!(
            "  surface-identity excluded: {} px (corner: G-buffer normal dot < 0.9, positions agree)",
            classification.surface_excluded
        );
        if classification.max_interior_diff >= 0.1 {
            // Never relax the bound: report the offending pixel with both
            // surfaces so a real divergence stays diagnosable.
            let max_interior_at = classification.max_interior_at;
            let x = max_interior_at % 640;
            let y = max_interior_at / 640;
            let software_normal = gbuffer.normal.get(x as u32, y as u32);
            let software_depth = gbuffer.depth.get(x as u32, y as u32);
            let gpu_pixel = gpu.read_gbuffer_pixel(x as i32, 479 - y as i32);
            let gpu_normal = gpu_pixel[1];
            let gpu_world = gpu_pixel[2];
            let clip =
                projection * (view * Vec4::new(gpu_world.x, gpu_world.y, gpu_world.z, 1.0));
            let gpu_depth = if clip.w.abs() > f32::EPSILON {
                clip.z / clip.w * 0.5 + 0.5
            } else {
                f32::NAN
            };
            println!(
                "  interior max pixel ({x}, {y}): software normal={software_normal:?} depth={software_depth:.6} | gpu normal={gpu_normal:?} depth={gpu_depth:.6} (from world {gpu_world:?})"
            );
        }
        assert!(
            edge_mae < 0.01,
            "edge-region lighting diverges: edge MAE {edge_mae:.4} over {} px",
            classification.edge_count
        );
        assert!(
            interior_mae < 0.005,
            "interior lighting diverges: interior MAE {interior_mae:.4} over {} px",
            classification.interior_count
        );
        assert!(
            classification.max_interior_diff < 0.1,
            "interior max diff {:.4} at ({}, {}) exceeds 0.1",
            classification.max_interior_diff,
            classification.max_interior_at % 640,
            classification.max_interior_at / 640
        );
        let guard = surface_exclusion_failures(
            "base",
            classification.covered,
            classification.surface_excluded,
            classification.interior_count,
            classification.excluded_interior,
            classification.edge_count,
        );
        assert!(guard.is_empty(), "{}", guard.join("\n"));
    }

    // Does the two paths' geometry even agree? Sample a grid and compare world positions.
    {
        let frame = reference.deferred_frame();
        let gbuffer = frame.gbuffer.read();
        let (mut mismatched, mut sampled) = (0usize, 0usize);
        for y in (8..472).step_by(16) {
            for x in (8..632).step_by(16) {
                let index = y * 640 + x;
                if gbuffer.depth.depth[index] >= 1.0 {
                    continue;
                }
                let gpu_pixel = match probed.get(&index) {
                    Some(pixel) => *pixel,
                    None => gpu.read_gbuffer_pixel(x as i32, 479 - y as i32),
                };
                if gpu_pixel[2].w < 0.5 {
                    continue;
                }
                sampled += 1;
                let software_position = gbuffer.position.pixels[index];
                let delta = Vec3::new(
                    software_position.x - gpu_pixel[2].x,
                    software_position.y - gpu_pixel[2].y,
                    software_position.z - gpu_pixel[2].z,
                )
                .length();
                if delta > 0.1 {
                    mismatched += 1;
                }
            }
        }
        println!(
            "  geometry mismatch (sampled grid): {mismatched}/{sampled} pixels differ by >0.1 m"
        );
    }
    let coverage_slack = (software_occupied / 100).max(64);
    assert_eq!(
        software_alpha_mismatch, 0,
        "software lighting alpha disagrees with its depth coverage"
    );
    assert!(
        software_occupied > 10_000,
        "not enough software-covered pixels to compare: {software_occupied}"
    );
    assert!(
        compared + coverage_slack >= software_occupied,
        "compared-pixel count {compared} is not close to software-occupied {software_occupied} (missing {missing_on_gpu} px on the GPU)"
    );
    assert!(
        missing_on_gpu <= coverage_slack,
        "GPU left {missing_on_gpu} software-occupied pixels empty (tolerance {coverage_slack})"
    );
    assert!(
        extra_on_gpu <= (gpu_occupied / 100).max(coverage_slack),
        "GPU covered {extra_on_gpu} pixels the software reference left empty (tolerance {})",
        (gpu_occupied / 100).max(coverage_slack)
    );
    assert!(
        p95 < 0.02,
        "95th percentile per-pixel diff {p95:.4} exceeds 0.02"
    );
    assert!(
        mae < 0.02,
        "GPU lighting diverges from the software reference: MAE {mae:.4}"
    );

    // -- TAA-enabled parity variant (jitter + history accumulation) ---------
    // Runs on the same scene and software reference before any later probe
    // mutates them, and leaves TAA disabled again.
    check_taa_parity(
        &gpu,
        &objects,
        &view,
        &projection,
        &lighting,
        &reference,
        &software,
    );
    // Object-motion vectors and the TAA history they unlock, on their own
    // scene; leaves TAA disabled again.
    check_object_motion_vectors(&gpu);
    // The same for bone motion: a static model with a moving skinned palette.
    check_bone_motion_vectors(&gpu);
    // And for instanced batches: per-instance previous transforms.
    check_instanced_motion_vectors(&gpu);

    // -- Cube face depth cross-check (point shadows enabled just for this probe) --
    {
        let mut shadowed_lights = point_lights;
        shadowed_lights[0].cast_shadows = true;
        let shadowed = ow_render::gpu_deferred::GpuLighting {
            point_lights: &shadowed_lights,
            ..ow_render::gpu_deferred::GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO)
        };
        gpu.render(&objects, &view, &projection, &shadowed);
        gpu.finish();

        // A point on the top face of the cube at the world origin.
        let world = Vec3::new(2.8, 0.5, 0.0);
        let light_position = shadowed_lights[0].position;
        let faces = ow_render::gpu_deferred::cube_face_view_projections(
            light_position,
            0.1,
            shadowed_lights[0].radius,
        );
        let face = ow_render::gpu_deferred::cube_face_for_direction(world - light_position);
        let clip = faces[face] * ow_math::Vec4::new(world.x, world.y, world.z, 1.0);
        let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
        let size = 256.0f32;
        let px = (((ndc.x + 1.0) * 0.5) * size) as i32;
        let py = (((1.0 - ndc.y) * 0.5) * size) as i32;
        let gpu_depth = gpu.read_point_shadow_face(face as u32, px, size as i32 - 1 - py);

        reference.remove_light(1);
        reference.add_light(
            DeferredLight::new("point", DeferredLightType::Point)
                .with_position(shadowed_lights[0].position)
                .with_color(shadowed_lights[0].color)
                .with_intensity(shadowed_lights[0].intensity)
                .with_range(shadowed_lights[0].radius)
                .with_shadows(true),
        );
        // By design (CSM-4): this probe reads the point-light cube map, so the
        // directional cascade count cannot affect what it measures. One map
        // keeps the probe's software re-render cheap.
        ShadowPass::new(1024, 1).execute(&reference);
        let software_depth = reference
            .deferred_frame()
            .point_shadow
            .read()
            .project(world)
            .map(|(_, _, _, depth)| depth);
        println!(
            "  cube depth at {world:?}: gpu {gpu_depth:.4} software {software_depth:?} (face {face}, px {px}, py {py})"
        );
        let software_depth =
            software_depth.expect("software point-shadow projection should cover the probe point");
        assert!(
            (gpu_depth - software_depth).abs() < 0.01,
            "point-shadow cube depth diverges at {world:?}: gpu {gpu_depth:.4} software {software_depth:.4}"
        );
    }

    // -- Point cube render-vs-sample orientation probe ----------------------
    point_cube_orientation_probe(&gpu);

    // -- Focused parity scenes (render-parity finding 1.4) ------------------
    // Each scene isolates one feature the base cube grid never exercises and
    // asserts the same coverage/p95/edge/MAE checks independently.
    check_focused_scenes(&gpu);
}

/// Largest per-component absolute difference between two readbacks.
fn max_abs_difference(a: &[Vec4], b: &[Vec4]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(p, q)| {
            (p.x - q.x)
                .abs()
                .max((p.y - q.y).abs())
                .max((p.z - q.z).abs())
                .max((p.w - q.w).abs())
        })
        .fold(0.0f32, f32::max)
}

/// Mean absolute RGB difference between two readbacks.
fn mean_abs_difference(a: &[Vec4], b: &[Vec4]) -> f64 {
    let total: f64 = a
        .iter()
        .zip(b)
        .map(|(p, q)| {
            ((p.x - q.x).abs() + (p.y - q.y).abs() + (p.z - q.z).abs()) as f64 / 3.0
        })
        .sum();
    total / a.len().max(1) as f64
}

/// Mean absolute RGB difference over the pixels `mask` selects, and how many
/// pixels that was: the covered-pixel MAE the parity metrics report, not the
/// background-diluted whole-buffer mean.
fn mean_abs_difference_masked(
    a: &[Vec4],
    b: &[Vec4],
    mask: impl Fn(usize) -> bool,
) -> (f64, usize) {
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (index, (p, q)) in a.iter().zip(b).enumerate() {
        if !mask(index) {
            continue;
        }
        total += ((p.x - q.x).abs() + (p.y - q.y).abs() + (p.z - q.z).abs()) as f64 / 3.0;
        count += 1;
    }
    (total / count.max(1) as f64, count)
}

/// Pixels with any non-finite component (NaN or Inf), including alpha.
fn non_finite_pixels(buffer: &[Vec4]) -> usize {
    buffer
        .iter()
        .filter(|p| {
            !(p.x.is_finite() && p.y.is_finite() && p.z.is_finite() && p.w.is_finite())
        })
        .count()
}

/// Frames rendered at the static camera after the camera cut before the TAA
/// parity readback. The cut frame itself restarts the frame counter, so the
/// last rendered frame has index `TAA_CONVERGENCE_FRAMES - 1`.
const TAA_CONVERGENCE_FRAMES: u32 = 32;

/// World-position jump between jitter phases above which a pixel's visible
/// surface identity is considered unstable. 0.1 m is the same tolerance the
/// geometry cross-check uses and twice the resolve's minimum rejection
/// tolerance (0.05 m), so a pixel below it can keep its history.
const TAA_TEMPORAL_IDENTITY_TOLERANCE: f32 = 0.1;

/// Length of the TAA jitter pattern, discovered from the public
/// [`ow_render::gpu_deferred::taa_jitter`] instead of duplicating the private
/// constant: the smallest period after which every phase repeats.
fn taa_jitter_cycle() -> u32 {
    (1..=64u32)
        .find(|period| (0..*period).all(|frame| taa_jitter(frame) == taa_jitter(frame + period)))
        .expect("the Halton jitter pattern must repeat")
}

/// Uniform average of the software reference over one TAA jitter cycle.
struct SupersampledReference {
    /// Mean of the per-phase lighting buffers (RGB averaged; alpha is the
    /// last phase's, so it keeps agreeing with the depth coverage).
    lighting: Vec<Vec4>,
    /// Lighting buffer of the last rendered phase, matching the GPU's last
    /// frame (same jitter phase) for a like-for-like single-frame check.
    last_lighting: Vec<Vec4>,
    /// Depth buffer of the last rendered phase, matching the GPU G-buffer of
    /// its last frame so the surface probes compare like with like.
    depth: Vec<f32>,
    /// Fraction of the cycle's phases that covered each pixel.
    coverage: Vec<f32>,
    /// Largest world-position change between consecutive phases: the
    /// temporal surface-identity instability the resolve's rejection test
    /// reacts to.
    position_instability: Vec<f32>,
}

/// Raises `instability` to the world-position distance between two phase
/// samples of the same pixel, ignoring non-finite positions.
fn note_position_jumps(previous: &[Vec4], current: &[Vec4], instability: &mut [f32]) {
    for (index, (a, b)) in previous.iter().zip(current.iter()).enumerate() {
        let delta = Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z).length();
        if delta.is_finite() {
            instability[index] = instability[index].max(delta);
        }
    }
}

/// Renders the software reference once per TAA jitter phase with the same
/// jittered projection the GPU applies, and averages the lighting buffers.
///
/// A TAA-resolved image is a temporal average of jittered frames, so a single
/// point-sampled reference is not the image it converges to: across the Halton
/// cycle an edge moves by up to half its contrast, which is exactly the
/// residual qa-taa TAA-04(d) asks to remove by supersampling the reference.
/// The phases are visited so the last software frame uses `last_phase` (the
/// phase of the GPU's last rendered frame); the returned depth buffer is that
/// frame's.
fn software_lighting_supersampled(
    reference: &DeferredRenderer,
    shadow: &ShadowPass,
    projection: &Mat4,
    use_ssao: bool,
    last_phase: u32,
) -> SupersampledReference {
    let cycle = taa_jitter_cycle();
    let camera = reference
        .get_camera(0)
        .expect("the parity reference always registers one camera");
    // The shadow fit reads the camera's fov/aspect/near/far, never its
    // projection matrix, so every jitter phase shares one shadow map.
    shadow.execute(reference);
    let count = PARITY_WIDTH as usize * PARITY_HEIGHT as usize;
    let mut lighting = vec![Vec4::ZERO; count];
    let mut last_lighting = vec![Vec4::ZERO; count];
    let mut coverage = vec![0.0f32; count];
    let mut depth = Vec::new();
    let mut previous_positions: Option<Vec<Vec4>> = None;
    let mut first_positions: Option<Vec<Vec4>> = None;
    let mut position_instability = vec![0.0f32; count];
    for step in 0..cycle {
        let phase = (last_phase + 1 + step) % cycle;
        let jittered = jittered_projection(
            projection,
            taa_jitter(phase),
            PARITY_WIDTH as i32,
            PARITY_HEIGHT as i32,
        );
        reference.remove_camera(0);
        reference.add_camera(DeferredCamera {
            projection_matrix: jittered,
            ..camera.clone()
        });
        GeometryPass::new().execute(reference);
        let mut lighting_pass = LightingPass::new();
        lighting_pass.set_ssao(use_ssao);
        lighting_pass.execute(reference);
        let frame = reference.deferred_frame();
        {
            let pixels = frame.lighting.read();
            if step + 1 == cycle {
                last_lighting.copy_from_slice(&pixels.pixels);
            }
            for (index, pixel) in pixels.pixels.iter().enumerate() {
                let sum = &mut lighting[index];
                sum.x += pixel.x;
                sum.y += pixel.y;
                sum.z += pixel.z;
                if pixel.w >= 0.5 {
                    coverage[index] += 1.0;
                }
                // Alpha is not averaged: a fractional alpha would no longer
                // agree with the binary depth coverage.
                sum.w = pixel.w;
            }
        }
        depth = frame.gbuffer.read().depth.depth.clone();
        let positions = frame.gbuffer.read().position.pixels.clone();
        if let Some(previous) = &previous_positions {
            note_position_jumps(previous, &positions, &mut position_instability);
        } else {
            first_positions = Some(positions.clone());
        }
        previous_positions = Some(positions);
    }
    // Close the cycle: the wrap from the last phase back to the first.
    if let (Some(first), Some(last)) = (&first_positions, &previous_positions) {
        note_position_jumps(first, last, &mut position_instability);
    }
    reference.remove_camera(0);
    reference.add_camera(camera);
    let inverse = 1.0 / cycle as f32;
    for index in 0..count {
        let sum = &mut lighting[index];
        *sum = Vec4::new(sum.x * inverse, sum.y * inverse, sum.z * inverse, sum.w);
        coverage[index] *= inverse;
    }
    SupersampledReference {
        lighting,
        last_lighting,
        depth,
        coverage,
        position_instability,
    }
}

/// TAA-enabled parity variant for the base scene.
///
/// Enables TAA, drives a moving camera through several frames so the Halton
/// jitter and history reprojection are exercised, then asserts that the first
/// enabled frame equals the lighting buffer, that a static camera converges to
/// a stable image, that no non-finite pixel survives any resolve, and that an
/// explicit [`GpuDeferred::reset_taa_history`] and an automatic camera cut both
/// drop the history. Finally it compares the converged image against a
/// supersampled software reference (the uniform average over one jitter
/// cycle), asserts the full [`ParityMetrics::failures`] set, and disables TAA
/// again so later scenes stay unjittered.
#[allow(clippy::too_many_arguments)]
fn check_taa_parity(
    gpu: &GpuDeferred,
    objects: &[GpuObject<'_>],
    view: &Mat4,
    projection: &Mat4,
    lighting: &GpuLighting<'_>,
    reference: &DeferredRenderer,
    software: &[Vec4],
) {
    println!("\n  -- TAA-enabled parity variant --");
    assert!(
        !gpu.taa_enabled(),
        "TAA must be off when the parity variant starts"
    );
    gpu.set_taa_enabled(true);
    assert!(
        gpu.taa_enabled(),
        "TAA history targets could not be allocated"
    );

    let base_eye = lighting.eye;
    let render_at = |eye: Vec3| {
        let frame_view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        let frame_lighting = GpuLighting { eye, ..*lighting };
        gpu.render(objects, &frame_view, projection, &frame_lighting);
        gpu.finish();
    };
    let resolved = || {
        gpu.read_taa_resolved()
            .expect("TAA targets are allocated after the first enable")
    };
    let mut non_finite = 0usize;

    // (b) The first enabled frame resolves at weight zero: it must equal the
    // lighting buffer up to half-float quantization.
    render_at(base_eye);
    let first = resolved();
    non_finite += non_finite_pixels(&first);
    let first_lighting = gpu.read_lighting();
    let first_max = max_abs_difference(&first, &first_lighting);
    println!("  [TAA] first enabled frame vs lighting: max diff {first_max:.6}");
    assert!(
        first_max < 1.0e-3,
        "first TAA frame must equal the lighting buffer: max diff {first_max:.6}"
    );

    // Moving camera: small steps stay below the cut threshold, so each frame
    // reprojects history instead of dropping it while the jitter changes phase.
    let mut previous_view = Mat4::look_at(base_eye, Vec3::ZERO, Vec3::UP);
    let mut motion_history_max = 0.0f32;
    for frame in 0..8u32 {
        let angle = (frame as f32 - 3.5) * 0.02;
        let eye = Vec3::new(
            base_eye.x + angle * base_eye.z,
            base_eye.y + (frame as f32 * 0.7).sin() * 0.15,
            base_eye.z,
        );
        let moved_view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
        assert!(
            !ow_render::gpu_deferred::camera_cut(
                &previous_view,
                projection,
                &moved_view,
                projection
            ),
            "moving-camera step {frame} must not count as a camera cut"
        );
        previous_view = moved_view;
        render_at(eye);
        let frame_resolved = resolved();
        non_finite += non_finite_pixels(&frame_resolved);
        let frame_lighting = gpu.read_lighting();
        motion_history_max =
            motion_history_max.max(max_abs_difference(&frame_resolved, &frame_lighting));
    }
    println!(
        "  [TAA] moving-camera history blend vs single frame: max diff {motion_history_max:.6}"
    );
    assert!(
        motion_history_max > 1.0e-3,
        "moving camera never blended history into the resolved frame: max diff {motion_history_max:.6}"
    );

    // (a) Static camera: the accumulation must settle.
    for _ in 0..24 {
        render_at(base_eye);
    }
    let settled = resolved();
    render_at(base_eye);
    let converged = resolved();
    non_finite += non_finite_pixels(&converged);
    let convergence_mean = mean_abs_difference(&settled, &converged);
    let convergence_max = max_abs_difference(&settled, &converged);
    println!(
        "  [TAA] static-camera convergence: mean diff {convergence_mean:.6} | max diff {convergence_max:.6}"
    );
    assert!(
        convergence_mean < 0.01,
        "static TAA never converged: mean diff {convergence_mean:.6}"
    );

    // The settled image must differ from any single jittered frame, i.e. the
    // result really is an accumulation and not the last frame passed through.
    let single = gpu.read_lighting();
    let accumulation = max_abs_difference(&converged, &single);
    println!("  [TAA] settled vs single jittered frame: max diff {accumulation:.6}");
    assert!(
        accumulation > 1.0e-3,
        "TAA output equals a single frame, so nothing accumulated: max diff {accumulation:.6}"
    );

    // (d) Explicit history reset: the next frame resolves at weight zero.
    gpu.reset_taa_history();
    render_at(base_eye);
    let reset_frame = resolved();
    non_finite += non_finite_pixels(&reset_frame);
    let reset_lighting = gpu.read_lighting();
    let reset_max = max_abs_difference(&reset_frame, &reset_lighting);
    println!("  [TAA] reset_taa_history frame vs lighting: max diff {reset_max:.6}");
    assert!(
        reset_max < 1.0e-3,
        "reset_taa_history must drop all history: max diff {reset_max:.6}"
    );

    // (d) Camera cut: a teleport is detected inside render() and drops history.
    render_at(base_eye);
    let cut_eye = Vec3::new(30.0, 8.0, 12.0);
    let cut_view = Mat4::look_at(cut_eye, Vec3::ZERO, Vec3::UP);
    assert!(
        ow_render::gpu_deferred::camera_cut(view, projection, &cut_view, projection),
        "the camera-cut variant must actually be a cut"
    );
    render_at(cut_eye);
    let cut_frame = resolved();
    non_finite += non_finite_pixels(&cut_frame);
    let cut_lighting = gpu.read_lighting();
    let cut_max = max_abs_difference(&cut_frame, &cut_lighting);
    println!("  [TAA] camera-cut frame vs lighting: max diff {cut_max:.6}");
    assert!(
        cut_max < 1.0e-3,
        "a camera cut must not blend stale history: max diff {cut_max:.6}"
    );

    // (c) No non-finite pixel may survive the resolve.
    println!("  [TAA] non-finite pixels in every resolved readback: {non_finite}");
    assert_eq!(
        non_finite, 0,
        "resolved TAA output contains non-finite pixels"
    );

    // Parity against a supersampled software reference once the static camera
    // has converged again (the cut above restarted the accumulation).
    //
    // The reference is the uniform average over one jitter cycle, not a single
    // point sample: TAA converges to a temporal average, so against a point
    // sample the metric measured the supersampling itself rather than the
    // resolve (qa-taa TAA-04(d)).
    for _ in 0..TAA_CONVERGENCE_FRAMES {
        render_at(base_eye);
    }
    let resolved_final = resolved();
    let last_lighting = gpu.read_lighting();
    let cycle = taa_jitter_cycle();
    // The first of the frames above cuts back to base_eye and restarts the
    // counter, so the last rendered frame has index
    // `TAA_CONVERGENCE_FRAMES - 1` and its jitter phase is that modulo cycle.
    let last_phase = (TAA_CONVERGENCE_FRAMES - 1) % cycle;
    let supersampled = software_lighting_supersampled(
        reference,
        &parity_shadow_pass(1),
        projection,
        true,
        last_phase,
    );
    println!(
        "  [TAA] supersampled reference: uniform mean of {cycle} jitter phases | last phase {last_phase} matches the GPU's last frame"
    );
    let covered = |index: usize| resolved_final[index].w >= 0.5;
    let point_mae = mean_abs_difference_masked(&resolved_final, software, covered).0;
    println!(
        "  [TAA] against the old point-sampled reference: MAE {point_mae:.4}"
    );
    // Exclusion mask, computed from the reference's phase samples only (never
    // from the TAA output): a pixel is excluded when its coverage changes
    // across the cycle (a temporal average has no stable ground truth there)
    // or when its world position jumps between phases (the visible surface
    // identity is not stable, so history rejection is expected). The count is
    // capped inside `failures()`, so the exclusion can never vacate the gates.
    let excluded: Vec<bool> = (0..supersampled.lighting.len())
        .map(|index| {
            supersampled.coverage[index] < 1.0
                || supersampled.position_instability[index] > TAA_TEMPORAL_IDENTITY_TOLERANCE
        })
        .collect();
    let mut metrics = parity_metrics_excluding(
        "TAA resolved (supersampled reference)",
        gpu,
        reference,
        view,
        projection,
        &resolved_final,
        &supersampled.lighting,
        &supersampled.depth,
        &excluded,
    );
    println!(
        "  [TAA] temporal exclusion: {} of {} covered px ({:.1}%) excluded (coverage < 1 across the cycle or position jump > {} m)",
        metrics.temporally_excluded,
        metrics.covered + metrics.temporally_excluded,
        100.0 * metrics.temporally_excluded as f64
            / (metrics.covered + metrics.temporally_excluded).max(1) as f64,
        TAA_TEMPORAL_IDENTITY_TOLERANCE
    );
    // TAA-specific gates. The global single-frame gates cannot describe a
    // temporal average against a supersampled reference. The resolve now
    // averages a full jitter cycle, so its phase weights are uniform by
    // construction (`taa_cycle_converges_to_the_uniform_phase_mean` in
    // ow-render pins that analytically) and what remains is the rejection
    // reset at disocclusions and the half-float history:
    //   p95 0.08          = kept from the EMA measurement; the cycle resolve
    //                       measures 0.0059, so it is a pure regression bound.
    //   edge MAE 0.03     = regression bound: measured 0.0028 on the RX 580.
    //   interior max 0.15 = regression bound: measured 0.0202 at one pixel
    //                       (half-float/corner outlier).
    // These are regression bounds for this scene, not hardware-independent
    // limits. MAE and interior MAE keep the global 0.02 / 0.005 gates
    // unchanged.
    metrics.bounds = ParityBounds {
        p95: 0.08,
        edge_mae: 0.03,
        interior_max: 0.15,
        ..ParityBounds::default()
    };
    // Every number the variant asserts, printed next to its bound before the
    // bounds are checked, so a failure shows the measured value.
    println!(
        "  [TAA] asserted bounds: MAE {:.4} < {} | p95 {:.4} < {} | edge MAE {:.4} < {} | interior MAE {:.4} < {} | interior max {:.4} < {}",
        metrics.mae,
        metrics.bounds.mae,
        metrics.p95,
        metrics.bounds.p95,
        metrics.edge_mae,
        metrics.bounds.edge_mae,
        metrics.interior_mae,
        metrics.bounds.interior_mae,
        metrics.interior_max_diff,
        metrics.bounds.interior_max
    );
    let failures = metrics.failures();
    println!(
        "  [TAA] failures() checks: {}",
        if failures.is_empty() {
            "none".to_string()
        } else {
            failures.join(" | ")
        }
    );
    assert!(
        failures.is_empty(),
        "TAA parity failed {} check(s):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );

    // The supersampled reference is what makes a temporal image assertable:
    // report how the resolved image and one jittered frame each compare over
    // the same covered pixels.
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&resolved_final, &supersampled.lighting, covered);
    let (single_error, _) =
        mean_abs_difference_masked(&last_lighting, &supersampled.lighting, covered);
    println!(
        "  [TAA] vs supersampled over {covered_count} covered px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4} | ratio {:.2}x",
        single_error / taa_error.max(1.0e-9)
    );
    // The supersampled reference must explain the resolved image better than
    // the point sample did; otherwise supersampling did not remove reference
    // error and the whole exercise is pointless.
    assert!(
        taa_error < point_mae,
        "the supersampled reference ({taa_error:.4}) is not closer to the resolved image than the point sample ({point_mae:.4})"
    );
    // Bounded regression pin: the resolve averages a full jitter cycle now
    // (exact-cycle mean on a static camera), so it must beat one jittered
    // frame on this scene. Measured 0.0050 vs 0.0087 (ratio 0.57), pinned at
    // 0.7 with margin; the replay attribution is in the TAA_FRAGMENT docs.
    assert!(
        taa_error < single_error * 0.7,
        "TAA-resolved MAE {taa_error:.4} no longer beats 0.7x one jittered frame ({single_error:.4})"
    );
    // Absolute regression bound from the EMA era, kept unchanged: a resolve
    // that lost the cycle accumulation but kept some blending would sit
    // between the two pins.
    assert!(
        taa_error < 0.014,
        "TAA-resolved MAE {taa_error:.4} regressed past the measured 0.0124 residual (bound 0.014)"
    );
    // The motion-vector resolve must also stay within 1.5x of the best single
    // jittered frame; this predates the cycle resolve and is kept as the
    // weaker of the two ratio gates.
    assert!(
        taa_error < single_error * 1.5,
        "TAA-resolved MAE {taa_error:.4} fell behind 1.5x one jittered frame ({single_error:.4})"
    );

    // Regression guard for the signed history position (dd03b5f). The old HDR
    // clamp folded every negative world coordinate to zero, so the history
    // was rejected there and the resolve degenerated to the last jittered
    // sample. A pixel whose resolve moved away from that sample blended
    // history, so the blend rate must not depend on the sign of the
    // coordinates: with the clamp it collapses on the negative half.
    let positions = reference.deferred_frame().gbuffer.read().position.pixels.clone();
    let negative = |index: usize| {
        let position = positions[index];
        position.x < 0.0 || position.y < 0.0 || position.z < 0.0
    };
    let blended = |index: usize| {
        let a = resolved_final[index];
        let c = last_lighting[index];
        resolved_final[index].w >= 0.5
            && (a.x - c.x).abs().max((a.y - c.y).abs()).max((a.z - c.z).abs()) > 1.0e-3
    };
    let mut negative_blended = 0usize;
    let mut negative_count = 0usize;
    let mut positive_blended = 0usize;
    let mut positive_count = 0usize;
    for (index, resolved) in resolved_final.iter().enumerate() {
        if resolved.w < 0.5 {
            continue;
        }
        if negative(index) {
            negative_count += 1;
            negative_blended += blended(index) as usize;
        } else {
            positive_count += 1;
            positive_blended += blended(index) as usize;
        }
    }
    let negative_rate = negative_blended as f64 / negative_count.max(1) as f64;
    let positive_rate = positive_blended as f64 / positive_count.max(1) as f64;
    println!(
        "  [TAA] history blend rate: negative coords {negative_blended}/{negative_count} = {negative_rate:.3} | positive {positive_blended}/{positive_count} = {positive_rate:.3}"
    );
    assert!(
        negative_count > 1_000 && positive_count > 1_000,
        "not enough pixels to guard the signed position attachment: {negative_count} negative, {positive_count} positive"
    );
    assert!(
        negative_rate * 2.0 > positive_rate,
        "history blend rate at negative world coordinates ({negative_rate:.3}) collapsed against \
         the positive rate ({positive_rate:.3}): the history position attachment is not keeping \
         its sign"
    );

    // Attribute the TAA-vs-single-frame gap to one mechanism at a time with a
    // CPU replay of the resolve fed by the real GPU buffers. Diagnostics only:
    // it prints the decomposition and changes no gate.
    let covered_mask: Vec<bool> = (0..supersampled.lighting.len()).map(covered).collect();
    taa_resolve_diagnostic(
        gpu,
        objects,
        base_eye,
        projection,
        lighting,
        &supersampled.lighting,
        &covered_mask,
        &excluded,
    );

    gpu.set_taa_enabled(false);
    assert!(
        !gpu.taa_enabled(),
        "TAA must be off again for the remaining scenes"
    );
}

/// GPU pin for object motion vectors and the TAA history they unlock.
///
/// A checkerboard quad moves one step per frame:
/// - with a previous model supplied, every covered pixel's stored vector must
///   reproject the object's *actual* previous position (compared against the
///   CPU mirror [`motion_vector_between`]), and the depth it carries must be
///   that previous position's clip `w`;
/// - without one, the vector is the camera-only reprojection, which is exactly
///   zero for a static camera and equal object transform;
/// - the TAA resolve keeps the moving object's history when the vector is
///   correct (resolved differs from the current lighting and stays inside the
///   current neighbourhood) and rejects it when the previous transform is
///   missing (resolved equals the current lighting);
/// - after the object leaves, its old pixels resolve back to the background,
///   so a kept history cannot turn into a ghost;
/// - the resolved image is measured against the supersampled software
///   reference of the final pose.
fn check_object_motion_vectors(gpu: &GpuDeferred) {
    println!("\n  -- object motion vectors --");
    // Checkerboard quad: high-frequency colour so a shifted history texel is
    // visible instead of averaging into a uniform surface.
    let cells = 4u32;
    let extent = 2.0f32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let x0 = -extent + 2.0 * extent * column as f32 / cells as f32;
            let x1 = -extent + 2.0 * extent * (column + 1) as f32 / cells as f32;
            let y0 = -extent + 2.0 * extent * row as f32 / cells as f32;
            let y1 = -extent + 2.0 * extent * (row + 1) as f32 / cells as f32;
            let shade = if (row + column) % 2 == 0 { 0.85 } else { 0.12 };
            let color = Vec4::new(shade, shade * 0.4, 1.0 - shade, 1.0);
            let base = vertices.len() as u32;
            for (x, y) in [(x0, y0), (x0, y1), (x1, y1), (x1, y0)] {
                vertices.push(
                    Vertex::new(Vec3::new(x, y, 0.0))
                        .with_normal(Vec3::new(0.0, 0.0, 1.0))
                        .with_color(color),
                );
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    let eye = Vec3::new(0.0, 0.0, 8.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let view_projection = projection * view;
    let light_direction = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let lighting = GpuLighting::new(light_direction, Vec3::ONE, eye, Vec3::ZERO);
    // Depth motion: the surface point under a pixel really moves, so the
    // world-position rejection sees object motion (a purely lateral move of a
    // quad inside its own plane leaves every world position identical).
    let step = Vec3::new(0.0, 0.0, 0.2);
    let model = |frame: i32| Mat4::translation(step * frame as f32);
    let resolution = Vec2::new(PARITY_WIDTH as f32, PARITY_HEIGHT as f32);
    let object = |frame: i32| GpuObject {
        vertices: &vertices,
        indices: &indices,
        model: model(frame),
        material: GpuMaterial::flat(0.9, 0.0),
        bones: None,
        bone_count: 0,
    };
    let submit = |frame: i32, track: bool| {
        if track {
            let history = [object(frame).with_previous_model(model(frame - 1))];
            gpu.render_with_history(&history, &view, &projection, &lighting);
        } else {
            let objects = [object(frame)];
            gpu.render(&objects, &view, &projection, &lighting);
        }
        gpu.finish();
    };

    assert!(
        !gpu.taa_enabled(),
        "the object-motion pin drives TAA itself and starts with it off"
    );

    // (1) Previous transform: the vector is the object's own reprojection.
    submit(3, true);
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let inverse_current = model(3).inverse().expect("a translation is invertible");
    let mut checked = 0usize;
    let mut largest_error = 0.0f32;
    for (index, (world, motion)) in position.iter().zip(velocity.iter()).enumerate() {
        if world.w < 0.5 {
            assert_eq!(
                (motion.x, motion.y, motion.z, motion.w),
                (0.0, 0.0, 0.0, 0.0),
                "background pixel {index} carries a motion vector"
            );
            continue;
        }
        assert!(
            motion.w >= 0.5,
            "covered pixel {index} has no valid motion vector: {motion:?}"
        );
        let current_world = Vec3::new(world.x, world.y, world.z);
        let previous_world =
            model(2).transform_point(inverse_current.transform_point(current_world));
        let (expected, expected_w) = motion_vector_between(
            &view_projection,
            &view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("the moving object is in front of the camera in both frames");
        assert!(
            (motion.z - expected_w).abs() <= 1.0e-2 * expected_w.max(1.0),
            "pixel {index} stores previous depth {} instead of {expected_w}",
            motion.z
        );
        let error = Vec2::new(motion.x - expected.x, motion.y - expected.y).length();
        assert!(
            error <= 0.2,
            "pixel {index} motion ({}, {}) disagrees with the object reprojection ({}, {}) by {error} px",
            motion.x,
            motion.y,
            expected.x,
            expected.y
        );
        largest_error = largest_error.max(error);
        checked += 1;
    }
    assert!(checked > 10_000, "only {checked} covered pixels were checked");
    println!(
        "  [object motion] previous transform: {checked} covered px agree with the CPU reprojection (largest {largest_error:.3} px)"
    );

    // (2) No previous transform: the old camera-only form (zero up to the
    // sub-pixel rasterisation offset for a static camera and unchanged model).
    submit(3, false);
    let velocity = gpu.read_velocity();
    let position = gpu.read_position();
    let mut largest_untracked = 0.0f32;
    for (index, (world, motion)) in position.iter().zip(velocity.iter()).enumerate() {
        if world.w < 0.5 {
            continue;
        }
        largest_untracked = largest_untracked.max(Vec2::new(motion.x, motion.y).length());
        assert!(
            motion.w >= 0.5,
            "covered pixel {index} lost its camera-only vector: {motion:?}"
        );
    }
    println!(
        "  [object motion] no previous transform: largest camera-only vector {largest_untracked:.4} px (static camera)"
    );
    // Not bit-exact zero: the vector compares the interpolated previous clip
    // position with the rasterised fragment centre, so a static surface keeps
    // only the sub-pixel rasterisation offset (well under a tenth of a pixel),
    // while real object motion is several pixels.
    assert!(
        largest_untracked <= 0.05,
        "a static camera with an unchanged object must emit a near-zero vector, got {largest_untracked} px"
    );

    // (3) TAA keeps the moving object's history when the vector is correct.
    gpu.set_taa_enabled(true);
    assert!(
        gpu.taa_enabled(),
        "TAA history targets could not be allocated"
    );
    gpu.reset_taa_history();
    let frames = 16i32;
    for frame in 0..frames {
        submit(frame, true);
    }
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let tracked_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let tracked_current = gpu.read_lighting();
    let width = PARITY_WIDTH as usize;
    let height = PARITY_HEIGHT as usize;
    let mask: Vec<usize> = (0..position.len())
        .filter(|index| {
            position[*index].w >= 0.5
                && velocity[*index].w >= 0.5
                && Vec2::new(velocity[*index].x, velocity[*index].y).length() > 0.5
        })
        .collect();
    assert!(mask.len() > 10_000, "only {} moving-object pixels", mask.len());
    let mut blended = 0usize;
    let mut worst_escape = 0.0f32;
    for &index in &mask {
        let pixel = tracked_resolved[index];
        let now = tracked_current[index];
        let diff = (pixel.x - now.x)
            .abs()
            .max((pixel.y - now.y).abs())
            .max((pixel.z - now.z).abs());
        if diff > 1.0e-3 {
            blended += 1;
        }
        let x = index % width;
        let y = index / width;
        let mut lo = now;
        let mut hi = now;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let nx = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                let ny = (y as i32 + dy).clamp(0, height as i32 - 1) as usize;
                let neighbour = tracked_current[ny * width + nx];
                lo = Vec4::new(
                    lo.x.min(neighbour.x),
                    lo.y.min(neighbour.y),
                    lo.z.min(neighbour.z),
                    lo.w,
                );
                hi = Vec4::new(
                    hi.x.max(neighbour.x),
                    hi.y.max(neighbour.y),
                    hi.z.max(neighbour.z),
                    hi.w,
                );
            }
        }
        worst_escape = worst_escape.max(
            (lo.x - pixel.x)
                .max(pixel.x - hi.x)
                .max((lo.y - pixel.y).max(pixel.y - hi.y))
                .max((lo.z - pixel.z).max(pixel.z - hi.z))
                .max(0.0),
        );
    }
    println!(
        "  [object motion] TAA kept history on {blended}/{} moving-object px (worst clamp escape {worst_escape:.5})",
        mask.len()
    );
    // Most interior pixels have history equal to the current shading (the
    // reprojection is exact), so only the jitter-sensitive edges move: a
    // resolve that rejected the object would blend exactly zero.
    assert!(
        blended * 50 > mask.len(),
        "TAA did not keep the moving object's history: only {blended}/{} px blended",
        mask.len()
    );
    assert!(
        worst_escape <= 1.0e-4,
        "resolved object pixels left the current neighbourhood by {worst_escape}"
    );

    // The same motion without a previous transform is rejected: the strict
    // world-position test drops the stale history and the pixel resolves to the
    // current image.
    gpu.reset_taa_history();
    for frame in 0..frames {
        submit(frame, false);
    }
    let position = gpu.read_position();
    let resolved = gpu.read_taa_resolved().expect("TAA history target");
    let accumulation = gpu.read_taa_accumulation().expect("cycle state");
    let current = gpu.read_lighting();
    let mut untracked_blended = 0usize;
    let mut untracked_accumulated = 0usize;
    for &index in &mask {
        if position[index].w < 0.5 {
            continue;
        }
        if accumulation[index].w > 0.0 {
            untracked_accumulated += 1;
        }
        let pixel = resolved[index];
        let now = current[index];
        let diff = (pixel.x - now.x)
            .abs()
            .max((pixel.y - now.y).abs())
            .max((pixel.z - now.z).abs());
        if diff > 1.0e-3 {
            untracked_blended += 1;
        }
    }
    println!(
        "  [object motion] without the previous transform TAA blended {untracked_blended} of the same px ({untracked_accumulated} px hold a running mean)"
    );
    assert_eq!(
        untracked_blended, 0,
        "camera-only vectors must drop the moving object's history, {untracked_blended} px kept it"
    );

    // The object leaves: its old pixels must resolve to the background, i.e.
    // the kept history never becomes a ghost.
    let empty: [GpuObject; 0] = [];
    gpu.render(&empty, &view, &projection, &lighting);
    gpu.finish();
    let resolved = gpu.read_taa_resolved().expect("TAA history target");
    let current = gpu.read_lighting();
    let mut ghosted = 0usize;
    let mut worst_ghost = 0.0f32;
    for &index in &mask {
        let pixel = resolved[index];
        let now = current[index];
        let diff = (pixel.x - now.x)
            .abs()
            .max((pixel.y - now.y).abs())
            .max((pixel.z - now.z).abs());
        if diff > 1.0e-3 {
            ghosted += 1;
            worst_ghost = worst_ghost.max(diff);
        }
    }
    println!(
        "  [object motion] after the object leaves: {ghosted}/{} ghosted px (worst {worst_ghost:.5})",
        mask.len()
    );
    assert_eq!(ghosted, 0, "the moving object left a ghost in {ghosted} px");

    // (4) Against the supersampled reference of the final pose: the resolved
    // image must not be worse than one jittered frame by more than the history
    // lag of a moving object can explain.
    let reference = parity_reference(eye, view, projection);
    let mesh = DeferredMesh::new("object motion")
        .with_vertices(vertices.clone())
        .with_indices(indices.clone());
    let mesh_id = reference.register_mesh(mesh);
    let material_id = reference.register_material(
        DeferredMaterial::new("object motion")
            .with_base_color(ow_math::Vec4::ONE)
            .with_roughness(0.9)
            .with_metallic(0.0),
    );
    reference.add_object(RenderObject::new(mesh_id, model(frames - 1)).with_material(material_id));
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_direction)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let cycle = taa_jitter_cycle();
    let last_phase = (frames as u32 - 1) % cycle;
    let supersampled = software_lighting_supersampled(
        &reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        last_phase,
    );
    let covered = |index: usize| supersampled.coverage[index] >= 1.0;
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&tracked_resolved, &supersampled.lighting, covered);
    let (single_error, _) = mean_abs_difference_masked(&tracked_current, &supersampled.lighting, covered);
    let (phase_error, _) =
        mean_abs_difference_masked(&tracked_current, &supersampled.last_lighting, covered);
    println!(
        "  [object motion] vs supersampled over {covered_count} px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4} | same-phase single MAE {phase_error:.4}"
    );
    // A moving object's history is one pose behind the reference, so TAA can
    // trail a single frame slightly; it must stay close in absolute terms and
    // never blow up into a ghost.
    assert!(
        taa_error < 0.005,
        "moving-object TAA MAE {taa_error:.4} is far from the supersampled reference"
    );
    assert!(
        taa_error < single_error * 4.0,
        "moving-object TAA MAE {taa_error:.4} is over 4x one jittered frame ({single_error:.4})"
    );

    gpu.set_taa_enabled(false);
    assert!(!gpu.taa_enabled(), "TAA must be off again after the pin");
}

/// Blended skin matrix exactly as `GEOMETRY_VERTEX` builds it for a vertex:
/// the weighted sum of the referenced palette entries with non-negative
/// weights and no renormalisation.
fn blended_skin_matrix(palette: &[Mat4], indices: [usize; 4], weights: [f32; 4]) -> Mat4 {
    let mut m = [0.0f32; 16];
    for (bone, weight) in indices.iter().zip(weights) {
        let weight = weight.max(0.0);
        for (slot, value) in palette[*bone].m.iter().enumerate() {
            m[slot] += weight * value;
        }
    }
    Mat4 { m }
}

/// GPU pin for bone motion vectors and the TAA history they unlock.
///
/// A checkerboard quad is skinned to two bones with one weight set shared by
/// every vertex, so the blended skin matrix is uniform and the CPU mirror is
/// exact; the model matrix stays the identity and only the palette moves:
/// - with a previous palette supplied, every covered pixel's stored vector
///   must reproject the previous-palette skinning of its current world point
///   (compared against [`motion_vector_between`]) and carry that point's
///   previous clip `w` as its depth;
/// - the TAA resolve keeps/blends the animated pixels' history, and the same
///   animation without a previous palette is rejected (the proof that the
///   previous palette is what unlocks it);
/// - a pose snap-back leaves no ghost on the pixels the old pose vacates;
/// - the resolved image is measured against the supersampled software
///   reference of the final pose.
fn check_bone_motion_vectors(gpu: &GpuDeferred) {
    println!("\n  -- bone motion vectors --");
    // High-frequency checkerboard so a shifted history texel is visible
    // instead of averaging into a uniform surface.
    let cells = 4u32;
    let extent = 2.0f32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let x0 = -extent + 2.0 * extent * column as f32 / cells as f32;
            let x1 = -extent + 2.0 * extent * (column + 1) as f32 / cells as f32;
            let y0 = -extent + 2.0 * extent * row as f32 / cells as f32;
            let y1 = -extent + 2.0 * extent * (row + 1) as f32 / cells as f32;
            let shade = if (row + column) % 2 == 0 { 0.85 } else { 0.12 };
            let color = Vec4::new(shade, shade * 0.4, 1.0 - shade, 1.0);
            let base = vertices.len() as u32;
            for (x, y) in [(x0, y0), (x0, y1), (x1, y1), (x1, y0)] {
                vertices.push(
                    Vertex::new(Vec3::new(x, y, 0.0))
                        .with_normal(Vec3::new(0.0, 0.0, 1.0))
                        .with_color(color),
                );
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    // One weight set for every vertex: the blended skin matrix is then the
    // same affine map for the whole mesh, so a pixel's previous world point is
    // exactly `skin(previous) * skin(current)^-1 * current world point`.
    const BONE_INDICES: [usize; 4] = [0, 1, 0, 0];
    const BONE_WEIGHTS: [f32; 4] = [0.5, 0.5, 0.0, 0.0];
    for vertex in &mut vertices {
        vertex.bone_indices = [0, 1, 0, 0];
        vertex.bone_weights = Vec4::new(BONE_WEIGHTS[0], BONE_WEIGHTS[1], 0.0, 0.0);
    }
    let eye = Vec3::new(0.0, 0.0, 8.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let view_projection = projection * view;
    let light_direction = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let lighting = GpuLighting::new(light_direction, Vec3::ONE, eye, Vec3::ZERO);
    let resolution = Vec2::new(PARITY_WIDTH as f32, PARITY_HEIGHT as f32);
    let bounds = (Vec3::splat(-10.0), Vec3::splat(10.0));
    // Bone 1 swings the quad while bone 0 stays at rest; the blended map moves
    // it by half of that. The z component makes the surface depth really
    // change, so a camera-only vector cannot pass the object-motion depth
    // validation by coincidence.
    let palette = |frame: i32| -> [Mat4; 2] {
        let f = frame.max(0) as f32;
        [
            Mat4::IDENTITY,
            Mat4::translation(Vec3::new(0.8 * f, 0.2 * f, 0.5 * f)) * Mat4::rotation_z(0.08 * f),
        ]
    };
    let skin = |frame: i32| blended_skin_matrix(&palette(frame), BONE_INDICES, BONE_WEIGHTS);
    let render_pose = |current: &[Mat4], previous: Option<&[Mat4]>| {
        let object = GpuObject {
            vertices: &vertices,
            indices: &indices,
            model: Mat4::IDENTITY,
            material: GpuMaterial::flat(0.9, 0.0),
            bones: Some(current),
            bone_count: current.len() as u32,
        };
        match previous {
            Some(previous) => {
                let history = [GpuObjectHistory::new(object).with_previous_bones(previous)];
                gpu.render_for_overlays_with_history(
                    &history,
                    &view,
                    &projection,
                    &lighting,
                    bounds,
                );
            }
            None => {
                let objects = [object];
                gpu.render_for_overlays(&objects, &view, &projection, &lighting, bounds);
            }
        }
        gpu.finish();
    };

    assert!(
        !gpu.taa_enabled(),
        "the bone-motion pin drives TAA itself and starts with it off"
    );

    // (1) Previous palette: the stored vector is the previous-pose skinning.
    let frame = 3i32;
    let current = palette(frame);
    let previous = palette(frame - 1);
    render_pose(&current, Some(&previous));
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let relative = skin(frame - 1)
        * skin(frame)
            .inverse()
            .expect("the blended skin matrix is invertible");
    let mut checked = 0usize;
    let mut largest_error = 0.0f32;
    for (index, (world, motion)) in position.iter().zip(velocity.iter()).enumerate() {
        if world.w < 0.5 {
            assert_eq!(
                (motion.x, motion.y, motion.z, motion.w),
                (0.0, 0.0, 0.0, 0.0),
                "background pixel {index} carries a motion vector"
            );
            continue;
        }
        assert!(
            motion.w >= 0.5,
            "covered pixel {index} has no valid motion vector: {motion:?}"
        );
        let current_world = Vec3::new(world.x, world.y, world.z);
        let previous_world = relative.transform_point(current_world);
        let (expected, expected_w) = motion_vector_between(
            &view_projection,
            &view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("the skinned object is in front of the camera in both poses");
        assert!(
            (motion.z - expected_w).abs() <= 1.0e-2 * expected_w.max(1.0),
            "pixel {index} stores previous depth {} instead of {expected_w}",
            motion.z
        );
        let error = Vec2::new(motion.x - expected.x, motion.y - expected.y).length();
        assert!(
            error <= 0.25,
            "pixel {index} motion ({}, {}) disagrees with the previous-palette skinning ({}, {}) by {error} px",
            motion.x,
            motion.y,
            expected.x,
            expected.y
        );
        largest_error = largest_error.max(error);
        checked += 1;
    }
    assert!(checked > 10_000, "only {checked} covered pixels were checked");
    println!(
        "  [bone motion] previous palette: {checked} covered px agree with the CPU skinning (largest {largest_error:.3} px)"
    );

    // (2) TAA keeps the animated pixels' history with the previous palette.
    gpu.set_taa_enabled(true);
    assert!(
        gpu.taa_enabled(),
        "TAA history targets could not be allocated"
    );
    gpu.reset_taa_history();
    let frames = 8i32;
    for frame in 0..frames {
        let current = palette(frame);
        let previous = palette(frame - 1);
        render_pose(&current, Some(&previous));
    }
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let tracked_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let tracked_current = gpu.read_lighting();
    let mask: Vec<usize> = (0..position.len())
        .filter(|index| {
            position[*index].w >= 0.5
                && velocity[*index].w >= 0.5
                && Vec2::new(velocity[*index].x, velocity[*index].y).length() > 0.5
        })
        .collect();
    assert!(mask.len() > 10_000, "only {} animated pixels", mask.len());
    let worst_channel = |a: Vec4, b: Vec4| {
        (a.x - b.x)
            .abs()
            .max((a.y - b.y).abs())
            .max((a.z - b.z).abs())
    };
    let blended = |resolved: &[Vec4], current: &[Vec4]| {
        mask.iter()
            .filter(|index| worst_channel(resolved[**index], current[**index]) > 1.0e-3)
            .count()
    };
    let tracked_blended = blended(&tracked_resolved, &tracked_current);
    let tracked_state = gpu.read_taa_accumulation().expect("cycle state");
    let tracked_accumulated = mask
        .iter()
        .filter(|index| tracked_state[**index].w > 0.0)
        .count();
    println!(
        "  [bone motion] TAA kept history on {tracked_blended}/{} animated px ({tracked_accumulated} px hold a running mean)",
        mask.len()
    );
    // A real pose change is motion: it must take the EMA path, never the
    // exact-cycle mean.
    assert_eq!(
        tracked_accumulated, 0,
        "a changed pose must not accumulate a cycle mean, {tracked_accumulated} px did"
    );
    // Most interior pixels clamp back to the current shading (the history is a
    // deformed copy of the same surface), so only jitter-sensitive pixels move;
    // a resolve that rejected the animated object would blend exactly zero.
    // The same 2% floor the object-motion pin uses; measured 9.3%.
    assert!(
        tracked_blended * 50 > mask.len(),
        "TAA did not keep the skinned object's history: only {tracked_blended}/{} px blended",
        mask.len()
    );

    // The same animation without a previous palette: the camera-only vector
    // makes the strict position test drop the history, so nothing blends and
    // no cycle mean accumulates - the proof that the previous palette is what
    // unlocks (2).
    gpu.reset_taa_history();
    for frame in 0..frames {
        let current = palette(frame);
        render_pose(&current, None);
    }
    let untracked_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let untracked_current = gpu.read_lighting();
    let accumulation = gpu.read_taa_accumulation().expect("cycle state");
    let untracked_blended = blended(&untracked_resolved, &untracked_current);
    let untracked_accumulated = mask
        .iter()
        .filter(|index| accumulation[**index].w > 0.0)
        .count();
    println!(
        "  [bone motion] without the previous palette TAA blended {untracked_blended} of the same px ({untracked_accumulated} px hold a running mean)"
    );
    assert_eq!(
        untracked_blended, 0,
        "camera-only vectors must drop the animated object's history, {untracked_blended} px kept it"
    );
    assert_eq!(
        untracked_accumulated, 0,
        "camera-only vectors must not accumulate a cycle mean on animated pixels, {untracked_accumulated} px did"
    );

    // (3) Snap back: the pose returns to rest in one frame while still
    // tracking the animated pose. Pixels the old pose covered and the rest
    // pose does not must resolve to the background, never to a ghost.
    let animated_positions = position;
    let rest = palette(0);
    let animated = palette(frames - 1);
    render_pose(&rest, Some(&animated));
    let rest_position = gpu.read_position();
    let snapped_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let snapped_current = gpu.read_lighting();
    let mut vacated = 0usize;
    let mut ghosted = 0usize;
    for (index, animated) in animated_positions.iter().enumerate() {
        if animated.w < 0.5 || rest_position[index].w >= 0.5 {
            continue;
        }
        vacated += 1;
        if worst_channel(snapped_resolved[index], snapped_current[index]) > 1.0e-3 {
            ghosted += 1;
        }
    }
    assert!(vacated > 0, "the animated pose vacated no pixels");
    println!("  [bone motion] pose snapped back: {vacated} vacated px, {ghosted} ghosted");
    assert_eq!(ghosted, 0, "the animated pose left a ghost in {ghosted} px");

    // (4) Against the supersampled reference of the tracked final pose: the
    // resolved image must not regress past one jittered frame. The reference
    // renders the same skinned mesh through the software skinning path.
    let final_palette = palette(frames - 1);
    let reference = parity_reference(eye, view, projection);
    let mesh = DeferredMesh::new("bone motion")
        .with_vertices(vertices.clone())
        .with_indices(indices.clone());
    let material = DeferredMaterial::new("bone motion")
        .with_base_color(ow_math::Vec4::ONE)
        .with_roughness(0.9)
        .with_metallic(0.0);
    reference
        .deferred_frame()
        .submit_skinned(
            ow_render::deferred::SkinnedObject::new(mesh, Mat4::IDENTITY)
                .with_material(material.clone())
                .with_bone_palette(final_palette.to_vec()),
        );
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_direction)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let cycle = taa_jitter_cycle();
    let last_phase = (frames as u32 - 1) % cycle;
    let supersampled = software_lighting_supersampled(
        &reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        last_phase,
    );
    let covered = |index: usize| supersampled.coverage[index] >= 1.0;
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&tracked_resolved, &supersampled.lighting, covered);
    let (single_error, _) =
        mean_abs_difference_masked(&tracked_current, &supersampled.lighting, covered);
    let (untracked_error, _) =
        mean_abs_difference_masked(&untracked_resolved, &supersampled.lighting, covered);
    println!(
        "  [bone motion] vs supersampled over {covered_count} px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4} | untracked TAA MAE {untracked_error:.4}"
    );
    // The animated object's history is one pose behind the reference, so the
    // tracked resolve can trail a single frame slightly; it must stay close in
    // absolute terms and never blow up into a ghost.
    assert!(
        taa_error < 0.01,
        "bone-motion TAA MAE {taa_error:.4} is far from the supersampled reference"
    );
    assert!(
        taa_error < single_error * 4.0,
        "bone-motion TAA MAE {taa_error:.4} is over 4x one jittered frame ({single_error:.4})"
    );

    // (5) After the snap-back the history settles back onto the rest pose:
    // a full settling window later the resolved image still matches the rest
    // reference, so the animated history cannot persist as a ghost.
    for _ in 0..32 {
        render_pose(&rest, Some(&rest));
    }
    let settled = gpu.read_taa_resolved().expect("TAA history target");
    let settled_current = gpu.read_lighting();
    let rest_reference = parity_reference(eye, view, projection);
    let rest_mesh = DeferredMesh::new("bone rest")
        .with_vertices(vertices.clone())
        .with_indices(indices.clone());
    rest_reference
        .deferred_frame()
        .submit_skinned(
            ow_render::deferred::SkinnedObject::new(rest_mesh, Mat4::IDENTITY)
                .with_material(material)
                .with_bone_palette(rest.to_vec()),
        );
    rest_reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_direction)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let rest_supersampled = software_lighting_supersampled(
        &rest_reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        // Only the uniform cycle mean is read below, and it is independent of
        // the phase order.
        0,
    );
    let rest_covered = |index: usize| rest_supersampled.coverage[index] >= 1.0;
    let (settled_error, settled_count) =
        mean_abs_difference_masked(&settled, &rest_supersampled.lighting, rest_covered);
    let (settled_single, _) =
        mean_abs_difference_masked(&settled_current, &rest_supersampled.lighting, rest_covered);
    println!(
        "  [bone motion] after the snap-back and 32 rest frames over {settled_count} px: TAA MAE {settled_error:.4} | single jittered frame MAE {settled_single:.4}"
    );
    assert!(
        settled_error < 0.01,
        "the animated history never settled back: rest MAE {settled_error:.4}"
    );

    // (6) A claimed previous pose that disagrees with the previous-position
    // buffer is rejected: the object is at rest now, so claiming the animated
    // pose as its previous one reprojects to pixels holding a different
    // surface (or the background). The resolve must drop that history - the
    // same validation split the object-motion path uses.
    render_pose(&rest, Some(&animated));
    let lied_position = gpu.read_position();
    let lied_velocity = gpu.read_velocity();
    let lied_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let lied_current = gpu.read_lighting();
    let lied_mask = (0..lied_position.len())
        .filter(|index| {
            lied_position[*index].w >= 0.5
                && lied_velocity[*index].w >= 0.5
                && Vec2::new(lied_velocity[*index].x, lied_velocity[*index].y).length() > 0.5
        })
        .count();
    let lied_blended = (0..lied_position.len())
        .filter(|index| {
            lied_position[*index].w >= 0.5
                && lied_velocity[*index].w >= 0.5
                && Vec2::new(lied_velocity[*index].x, lied_velocity[*index].y).length() > 0.5
                && worst_channel(lied_resolved[*index], lied_current[*index]) > 1.0e-3
        })
        .count();
    println!(
        "  [bone motion] claimed previous pose that never happened: {lied_blended} of {lied_mask} px blended"
    );
    assert!(lied_mask > 1_000, "only {lied_mask} pixels carry the lying vector");
    assert_eq!(
        lied_blended, 0,
        "the resolve accepted a bone vector whose previous position disagrees, {lied_blended} px blended"
    );

    // (7) An unchanged pose is not motion: supplying the same palette as
    // last frame must keep the exact-cycle accumulation a static object gets.
    // The identity rest pose makes the skinned draw identical to the plain
    // object, so both runs are measured against the same supersampled
    // reference.
    let cycle = taa_jitter_cycle();
    gpu.reset_taa_history();
    for _ in 0..=cycle {
        render_pose(&rest, Some(&rest));
    }
    let still_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let still_current = gpu.read_lighting();
    let still_state = gpu.read_taa_accumulation().expect("cycle state");
    let still_position = gpu.read_position();
    // The same frames as a plain static object (no bones at all).
    gpu.reset_taa_history();
    let plain = [GpuObject {
        vertices: &vertices,
        indices: &indices,
        model: Mat4::IDENTITY,
        material: GpuMaterial::flat(0.9, 0.0),
        bones: None,
        bone_count: 0,
    }];
    for _ in 0..=cycle {
        gpu.render_for_overlays(&plain, &view, &projection, &lighting, bounds);
        gpu.finish();
    }
    let plain_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let plain_state = gpu.read_taa_accumulation().expect("cycle state");
    let still_reference = parity_reference(eye, view, projection);
    let still_mesh = DeferredMesh::new("bone still")
        .with_vertices(vertices.clone())
        .with_indices(indices.clone());
    let still_material = DeferredMaterial::new("bone still")
        .with_base_color(ow_math::Vec4::ONE)
        .with_roughness(0.9)
        .with_metallic(0.0);
    still_reference
        .deferred_frame()
        .submit_skinned(
            ow_render::deferred::SkinnedObject::new(still_mesh, Mat4::IDENTITY)
                .with_material(still_material)
                .with_bone_palette(rest.to_vec()),
        );
    still_reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_direction)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    // `0..=cycle` renders phases 0..cycle-1 and then 0 again, so the last GPU
    // frame is phase 0.
    let still_supersampled = software_lighting_supersampled(
        &still_reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        0,
    );
    let still_covered = |index: usize| still_supersampled.coverage[index] >= 1.0;
    let (still_taa, still_count) =
        mean_abs_difference_masked(&still_resolved, &still_supersampled.lighting, still_covered);
    let (still_single, _) =
        mean_abs_difference_masked(&still_current, &still_supersampled.lighting, still_covered);
    let (plain_taa, _) =
        mean_abs_difference_masked(&plain_resolved, &still_supersampled.lighting, still_covered);
    let covered: Vec<usize> = (0..still_position.len())
        .filter(|index| still_position[*index].w >= 0.5)
        .collect();
    let accumulated =
        |state: &[Vec4]| covered.iter().filter(|index| state[**index].w > 0.0).count();
    let full = |state: &[Vec4]| {
        covered
            .iter()
            .filter(|index| state[**index].w >= cycle as f32 - 0.5)
            .count()
    };
    let still_accumulated = accumulated(&still_state);
    let plain_accumulated = accumulated(&plain_state);
    println!(
        "  [bone motion] unchanged pose: {still_accumulated}/{} covered px hold a cycle mean ({} at full count) | plain static object {plain_accumulated} | MAE over {still_count} px: TAA {still_taa:.4} vs plain {plain_taa:.4} vs one jittered frame {still_single:.4}",
        covered.len(),
        full(&still_state),
    );
    assert!(covered.len() > 10_000, "only {} covered pixels", covered.len());
    assert!(
        still_accumulated * 100 >= covered.len() * 90,
        "an unchanged pose lost the cycle accumulation: only {still_accumulated}/{} px hold a mean",
        covered.len()
    );
    assert!(
        still_taa <= plain_taa + 0.001,
        "the unchanged skinned pose ({still_taa:.4}) does not converge like a static object ({plain_taa:.4})"
    );
    assert!(
        still_taa <= still_single,
        "the cycle resolve ({still_taa:.4}) is worse than one jittered frame ({still_single:.4})"
    );

    gpu.set_taa_enabled(false);
    assert!(!gpu.taa_enabled(), "TAA must be off again after the pin");
}

/// GPU pin for instanced motion vectors and the TAA history they unlock.
///
/// Four instances of one checkerboard quad share a single instanced batch;
/// instance 0 stays put while the others move by distinct amounts on every
/// frame, so a per-instance mix-up is visible:
/// - with a previous-instance slice covering the batch, every covered pixel's
///   stored vector must reproject its own instance's previous transform of
///   its current world point (compared against [`motion_vector_between`]) and
///   carry that point's previous clip `w` as its depth;
/// - the plain batch (no previous slice) keeps the camera-only vector, which
///   is near zero for a static camera;
/// - the TAA resolve keeps/blends the moving instances' history, while a
///   previous slice that does not cover the batch (the documented length
///   rule) and one that lies about the previous pose are both rejected: no
///   blend and no cycle mean;
/// - the resolved image is measured against the supersampled software
///   reference of the final pose.
fn check_instanced_motion_vectors(gpu: &GpuDeferred) {
    println!("\n  -- instanced motion vectors --");
    assert!(
        gpu.supports_instancing(),
        "the instanced motion pin needs the instanced G-buffer variants"
    );
    // High-frequency checkerboard prototype, shared by every instance.
    let cells = 4u32;
    let extent = 2.0f32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let x0 = -extent + 2.0 * extent * column as f32 / cells as f32;
            let x1 = -extent + 2.0 * extent * (column + 1) as f32 / cells as f32;
            let y0 = -extent + 2.0 * extent * row as f32 / cells as f32;
            let y1 = -extent + 2.0 * extent * (row + 1) as f32 / cells as f32;
            let shade = if (row + column) % 2 == 0 { 0.85 } else { 0.12 };
            let color = Vec4::new(shade, shade * 0.4, 1.0 - shade, 1.0);
            let base = vertices.len() as u32;
            for (x, y) in [(x0, y0), (x0, y1), (x1, y1), (x1, y0)] {
                vertices.push(
                    Vertex::new(Vec3::new(x, y, 0.0))
                        .with_normal(Vec3::new(0.0, 0.0, 1.0))
                        .with_color(color),
                );
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    let eye = Vec3::new(0.0, 0.0, 14.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let view_projection = projection * view;
    let light_direction = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let lighting = GpuLighting::new(light_direction, Vec3::ONE, eye, Vec3::ZERO);
    let resolution = Vec2::new(PARITY_WIDTH as f32, PARITY_HEIGHT as f32);
    let bounds = (Vec3::splat(-10.0), Vec3::splat(10.0));
    let material = GpuMaterial::flat(0.9, 0.0);
    // Per-instance motion (world units per frame): instance 0 is static, the
    // rest move by distinct amounts so a swapped instance is visible.
    let steps = [
        Vec3::ZERO,
        Vec3::new(0.15, 0.1, 0.5),
        Vec3::new(-0.2, 0.12, 0.35),
        Vec3::new(0.1, -0.18, 0.6),
    ];
    let instances = |frame: i32| -> Vec<Mat4> {
        steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let x = if index % 2 == 0 { -3.5 } else { 3.5 };
                let y = if index / 2 == 0 { 2.0 } else { -2.0 };
                Mat4::translation(Vec3::new(x, y, 0.0) + *step * frame.max(0) as f32)
                    * Mat4::rotation_z(0.1 * index as f32)
            })
            .collect()
    };
    let mut batch = InstancedMeshBatch::new();
    let render = |batch: &mut InstancedMeshBatch, frame: i32, previous: Option<&[Mat4]>| {
        let current = instances(frame);
        assert!(batch.submit(&vertices, &indices, &current));
        let plain = GpuInstancedObject {
            batch: &*batch,
            material,
        };
        match previous {
            Some(previous) => {
                let history =
                    [GpuInstancedObjectHistory::new(plain).with_previous_instances(previous)];
                gpu.render_instanced_with_instance_history(
                    &[],
                    &history,
                    &view,
                    &projection,
                    &lighting,
                    bounds,
                );
            }
            None => {
                let batches = [plain];
                gpu.render_instanced_for_overlays(
                    &[],
                    &batches,
                    &view,
                    &projection,
                    &lighting,
                    bounds,
                );
            }
        }
        gpu.finish();
    };

    assert!(
        !gpu.taa_enabled(),
        "the instanced motion pin drives TAA itself and starts with it off"
    );

    // (1) Previous instance transforms: every covered pixel's vector is the
    // CPU mirror of its own instance's reprojection.
    let frame = 3i32;
    render(&mut batch, frame, Some(&instances(frame - 1)));
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let current = instances(frame);
    let previous = instances(frame - 1);
    let inverses: Vec<Mat4> = current
        .iter()
        .map(|model| model.inverse().expect("the instance transforms are rigid"))
        .collect();
    let (mut checked, mut unidentified) = (0usize, 0usize);
    let mut largest_error = 0.0f32;
    for (index, (world, motion)) in position.iter().zip(velocity.iter()).enumerate() {
        if world.w < 0.5 {
            assert_eq!(
                (motion.x, motion.y, motion.z, motion.w),
                (0.0, 0.0, 0.0, 0.0),
                "background pixel {index} carries a motion vector"
            );
            continue;
        }
        assert!(
            motion.w >= 0.5,
            "covered pixel {index} has no valid motion vector: {motion:?}"
        );
        let current_world = Vec3::new(world.x, world.y, world.z);
        let mut owner = None;
        for (instance, inverse) in inverses.iter().enumerate() {
            let local = inverse.transform_point(current_world);
            if local.x.abs() <= extent + 0.01
                && local.y.abs() <= extent + 0.01
                && local.z.abs() <= 0.05
            {
                owner = Some((instance, local));
                break;
            }
        }
        let Some((instance, local)) = owner else {
            unidentified += 1;
            continue;
        };
        let previous_world = previous[instance].transform_point(local);
        let (expected, expected_w) = motion_vector_between(
            &view_projection,
            &view_projection,
            previous_world,
            current_world,
            resolution,
        )
        .expect("the instance is in front of the camera in both frames");
        assert!(
            (motion.z - expected_w).abs() <= 1.0e-2 * expected_w.max(1.0),
            "pixel {index} (instance {instance}) stores previous depth {} instead of {expected_w}",
            motion.z
        );
        let error = Vec2::new(motion.x - expected.x, motion.y - expected.y).length();
        assert!(
            error <= 0.25,
            "pixel {index} (instance {instance}) motion ({}, {}) disagrees with the previous instance transform ({}, {}) by {error} px",
            motion.x,
            motion.y,
            expected.x,
            expected.y
        );
        largest_error = largest_error.max(error);
        checked += 1;
    }
    assert!(checked > 10_000, "only {checked} covered pixels were checked");
    assert!(
        unidentified * 100 <= checked + unidentified,
        "{unidentified} of {} covered pixels could not be attributed to an instance",
        checked + unidentified
    );
    println!(
        "  [instanced motion] previous transforms: {checked} covered px agree with the CPU reprojection (largest {largest_error:.3} px, {unidentified} unattributed)"
    );

    // (2) No previous slice: the camera-only vector, near zero for a static
    // camera, exactly like a plain instance draw before this feature.
    render(&mut batch, frame, None);
    let velocity = gpu.read_velocity();
    let position = gpu.read_position();
    let mut largest_untracked = 0.0f32;
    for (index, (world, motion)) in position.iter().zip(velocity.iter()).enumerate() {
        if world.w < 0.5 {
            continue;
        }
        largest_untracked = largest_untracked.max(Vec2::new(motion.x, motion.y).length());
        assert!(
            motion.w >= 0.5,
            "covered pixel {index} lost its camera-only vector: {motion:?}"
        );
    }
    println!(
        "  [instanced motion] no previous slice: largest camera-only vector {largest_untracked:.4} px (static camera)"
    );
    assert!(
        largest_untracked <= 0.05,
        "a static camera with unchanged instances must emit a near-zero vector, got {largest_untracked} px"
    );

    // (3) TAA keeps the moving instances' history with the correct previous
    // transforms...
    gpu.set_taa_enabled(true);
    assert!(
        gpu.taa_enabled(),
        "TAA history targets could not be allocated"
    );
    gpu.reset_taa_history();
    let frames = 8i32;
    for frame in 0..frames {
        let previous = instances(frame - 1);
        render(&mut batch, frame, Some(&previous));
    }
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let tracked_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let tracked_current = gpu.read_lighting();
    // Two pixels: a moving instance is at least ten pixels away per frame,
    // while the static one keeps only the sub-pixel jitter difference (well
    // under one pixel). The mask must name moving instances only, or the
    // rejections below would be checked against correctly-kept history.
    const MOVING_PX: f32 = 2.0;
    let mask: Vec<usize> = (0..position.len())
        .filter(|index| {
            position[*index].w >= 0.5
                && velocity[*index].w >= 0.5
                && Vec2::new(velocity[*index].x, velocity[*index].y).length() > MOVING_PX
        })
        .collect();
    assert!(mask.len() > 10_000, "only {} moving-instance pixels", mask.len());
    let worst_channel = |a: Vec4, b: Vec4| {
        (a.x - b.x)
            .abs()
            .max((a.y - b.y).abs())
            .max((a.z - b.z).abs())
    };
    let blended = |resolved: &[Vec4], current: &[Vec4]| {
        mask.iter()
            .filter(|index| worst_channel(resolved[**index], current[**index]) > 1.0e-3)
            .count()
    };
    let tracked_blended = blended(&tracked_resolved, &tracked_current);
    println!(
        "  [instanced motion] TAA kept history on {tracked_blended}/{} moving-instance px",
        mask.len()
    );
    assert!(
        tracked_blended * 50 > mask.len(),
        "TAA did not keep the moving instances' history: only {tracked_blended}/{} px blended",
        mask.len()
    );

    // ...while a slice that does not cover the batch is ignored as a whole
    // (the documented length rule), so the camera-only vector drops it.
    gpu.reset_taa_history();
    for frame in 0..frames {
        let short = instances(frame - 1);
        render(&mut batch, frame, Some(&short[..3]));
    }
    let mismatched_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let mismatched_current = gpu.read_lighting();
    let accumulation = gpu.read_taa_accumulation().expect("cycle state");
    let mismatched_blended = blended(&mismatched_resolved, &mismatched_current);
    let mismatched_accumulated = mask
        .iter()
        .filter(|index| accumulation[**index].w > 0.0)
        .count();
    println!(
        "  [instanced motion] mismatched previous slice: TAA blended {mismatched_blended} of the same px ({mismatched_accumulated} px hold a running mean)"
    );
    assert_eq!(
        mismatched_blended, 0,
        "camera-only vectors must drop the moving instances' history, {mismatched_blended} px kept it"
    );
    assert_eq!(
        mismatched_accumulated, 0,
        "camera-only vectors must not accumulate a cycle mean on moving instances, {mismatched_accumulated} px did"
    );

    // A slice of the right length that lies about the previous pose is
    // validated against the previous position buffer and rejected too.
    gpu.reset_taa_history();
    for frame in 0..frames {
        let mut lying = instances(frame - 1);
        for matrix in &mut lying {
            *matrix = Mat4::translation(Vec3::new(0.0, 0.0, 3.0)) * *matrix;
        }
        render(&mut batch, frame, Some(&lying));
    }
    let lied_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let lied_current = gpu.read_lighting();
    let lied_blended = blended(&lied_resolved, &lied_current);
    println!(
        "  [instanced motion] claimed previous pose that never happened: {lied_blended} of {} px blended",
        mask.len()
    );
    assert_eq!(
        lied_blended, 0,
        "the resolve accepted an instance vector whose previous position disagrees, {lied_blended} px blended"
    );

    // (4) Against the supersampled reference of the final pose: the resolved
    // image must not regress past one jittered frame nor past the untracked
    // run.
    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("instanced motion")
            .with_vertices(vertices.clone())
            .with_indices(indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("instanced motion")
            .with_base_color(ow_math::Vec4::ONE)
            .with_roughness(0.9)
            .with_metallic(0.0),
    );
    for instance in instances(frames - 1) {
        reference.add_object(RenderObject::new(mesh_id, instance).with_material(material_id));
    }
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_direction)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let cycle = taa_jitter_cycle();
    let last_phase = (frames as u32 - 1) % cycle;
    let supersampled = software_lighting_supersampled(
        &reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        last_phase,
    );
    let covered = |index: usize| supersampled.coverage[index] >= 1.0;
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&tracked_resolved, &supersampled.lighting, covered);
    let (single_error, _) =
        mean_abs_difference_masked(&tracked_current, &supersampled.lighting, covered);
    let (untracked_error, _) =
        mean_abs_difference_masked(&mismatched_resolved, &supersampled.lighting, covered);
    println!(
        "  [instanced motion] vs supersampled over {covered_count} px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4} | mismatched-slice TAA MAE {untracked_error:.4}"
    );
    assert!(
        taa_error < 0.01,
        "instanced-motion TAA MAE {taa_error:.4} is far from the supersampled reference"
    );
    assert!(
        taa_error < single_error * 4.0,
        "instanced-motion TAA MAE {taa_error:.4} is over 4x one jittered frame ({single_error:.4})"
    );
    assert!(
        taa_error <= untracked_error + 0.005,
        "instanced-motion TAA MAE {taa_error:.4} regressed past the untracked run ({untracked_error:.4})"
    );

    gpu.set_taa_enabled(false);
    assert!(!gpu.taa_enabled(), "TAA must be off again after the pin");
}

/// One CPU replay of the TAA resolve with a combination of mechanisms.
///
/// The history is RGB only: the position history is the previous frame's
/// G-buffer position attachment and the motion history its velocity
/// attachment, exactly what the shader samples.
struct TaaReplay {
    name: &'static str,
    /// Apply the 3x3 neighbourhood clamp.
    clamp: bool,
    /// Reproject with the motion vector and apply its agreement/depth tests.
    velocity: bool,
    /// Reject when the previous world position disagrees with the current one.
    reject_position: bool,
    /// Sample the history with a Catmull-Rom kernel instead of bilinear.
    catmull_rom: bool,
    /// Mirror the exact-cycle path: maintain a bounded running mean of the
    /// phases instead of the exponential history.
    cycle: bool,
    history: Vec<Vec3>,
    /// Cycle state (layer 1 of the GPU history): running mean and count.
    running: Vec<Vec3>,
    counts: Vec<f32>,
    sampled: u64,
    rejected: u64,
    /// Rejected by the motion-vector agreement or depth test specifically.
    velocity_rejected: u64,
    clamped: u64,
    clamp_sum: f64,
    half_sum: f64,
}

impl TaaReplay {
    fn new(
        name: &'static str,
        clamp: bool,
        velocity: bool,
        reject_position: bool,
        catmull_rom: bool,
        cycle: bool,
        count: usize,
    ) -> Self {
        Self {
            name,
            clamp,
            velocity,
            reject_position,
            catmull_rom,
            cycle,
            history: vec![Vec3::ZERO; count],
            running: vec![Vec3::ZERO; count],
            counts: vec![0.0; count],
            sampled: 0,
            rejected: 0,
            velocity_rejected: 0,
            clamped: 0,
            clamp_sum: 0.0,
            half_sum: 0.0,
        }
    }
}

/// Rounds one f32 channel to the nearest half-float value (round to nearest
/// even), the storage format of the TAA history colour target.
fn round_to_half(value: f32) -> f32 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    let magnitude = value.abs();
    let rounded = if magnitude >= 65504.0 {
        // Half-float saturation.
        65504.0
    } else if magnitude < 2.0f32.powi(-14) {
        // Half subnormal: quantum 2^-24.
        (magnitude / 2.0f32.powi(-24)).round() * 2.0f32.powi(-24)
    } else {
        // Normal: keep 10 mantissa bits, round the 13 discarded ones to even.
        let bits = magnitude.to_bits();
        let bias = 0x0fff + ((bits >> 13) & 1);
        f32::from_bits((bits + bias) & 0xffff_e000)
    };
    if value.is_sign_negative() { -rounded } else { rounded }
}

fn round_to_half3(color: Vec3) -> Vec3 {
    Vec3::new(
        round_to_half(color.x),
        round_to_half(color.y),
        round_to_half(color.z),
    )
}

/// Bilinear fetch of the history colour at GL-convention `(u, v)` (v from the
/// bottom), matching the `GL_LINEAR` filtering of the history colour texture.
/// The buffer is stored top-down, like every readback in this harness.
fn sample_history_bilinear(buffer: &[Vec3], width: usize, height: usize, u: f32, v: f32) -> Vec3 {
    let x = u * width as f32 - 0.5;
    let y = v * height as f32 - 0.5;
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let fetch = |ix: i64, iy: i64| -> Vec3 {
        let ix = ix.clamp(0, width as i64 - 1) as usize;
        let iy = iy.clamp(0, height as i64 - 1) as usize;
        buffer[(height - 1 - iy) * width + ix]
    };
    let (x0, y0) = (x0 as i64, y0 as i64);
    let lower = fetch(x0, y0) * (1.0 - fx) + fetch(x0 + 1, y0) * fx;
    let upper = fetch(x0, y0 + 1) * (1.0 - fx) + fetch(x0 + 1, y0 + 1) * fx;
    lower * (1.0 - fy) + upper * fy
}

/// Catmull-Rom weights for the four taps at fractional offset `t` in `0..1`.
fn catmull_rom_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        0.5 * (-t3 + 2.0 * t2 - t),
        0.5 * (3.0 * t3 - 5.0 * t2 + 2.0),
        0.5 * (-3.0 * t3 + 4.0 * t2 + t),
        0.5 * (t3 - t2),
    ]
}

/// Bicubic (Catmull-Rom) fetch of the history colour at GL-convention `(u, v)`,
/// the sharper alternative to [`sample_history_bilinear`]: a bilinear fetch
/// blurs the history a little every frame it is resampled, and the EMA
/// reuses it ~10 times.
fn sample_history_catmull_rom(
    buffer: &[Vec3],
    width: usize,
    height: usize,
    u: f32,
    v: f32,
) -> Vec3 {
    let x = u * width as f32 - 0.5;
    let y = v * height as f32 - 0.5;
    let x0 = x.floor();
    let y0 = y.floor();
    let wx = catmull_rom_weights(x - x0);
    let wy = catmull_rom_weights(y - y0);
    let fetch = |ix: i64, iy: i64| -> Vec3 {
        let ix = ix.clamp(0, width as i64 - 1) as usize;
        let iy = iy.clamp(0, height as i64 - 1) as usize;
        buffer[(height - 1 - iy) * width + ix]
    };
    let (x0, y0) = (x0 as i64, y0 as i64);
    let mut sum = Vec3::ZERO;
    for (j, weight_y) in wy.iter().enumerate() {
        let mut row = Vec3::ZERO;
        for (i, weight_x) in wx.iter().enumerate() {
            row += fetch(x0 + i as i64, y0 + j as i64) * *weight_x;
        }
        sum += row * *weight_y;
    }
    sum
}

/// CPU replay of the TAA resolve fed by the real GPU buffers, to attribute the
/// TAA-resolved parity error to one mechanism at a time.
///
/// Re-renders the same 32-frame static sequence the parity comparison ends on
/// (history reset, then `TAA_CONVERGENCE_FRAMES` frames) and reads back, every
/// frame, the lighting buffer, the world-position and motion-vector
/// attachments, the resolved history colour and the history position. Seven
/// replay variants then re-run the resolve on the CPU with different
/// mechanisms: the current GPU resolve (motion-vector reprojection, velocity/
/// depth and position rejection, bounded exact-cycle mean, clamp), the
/// pre-motion-vector resolve (position reprojection, position rejection,
/// clamp), the clamp without rejection, pure EMA (no clamp, no rejection),
/// motion-vector reprojection with only the clamp, the resolve with a
/// Catmull-Rom history fetch, and the cycle path without the final clamp. Each
/// is scored against the supersampled software reference over the same covered
/// pixels, so the printout decomposes the TAA-vs-single-frame gap instead of
/// guessing at it.
#[allow(clippy::too_many_arguments)]
fn taa_resolve_diagnostic(
    gpu: &GpuDeferred,
    objects: &[GpuObject<'_>],
    base_eye: Vec3,
    projection: &Mat4,
    lighting: &GpuLighting<'_>,
    supersampled: &[Vec4],
    covered: &[bool],
    temporally_excluded: &[bool],
) {
    let width = PARITY_WIDTH as usize;
    let height = PARITY_HEIGHT as usize;
    let count = width * height;
    let cycle = taa_jitter_cycle();
    let view = Mat4::look_at(base_eye, Vec3::ZERO, Vec3::UP);
    let frame_lighting = GpuLighting { eye: base_eye, ..*lighting };
    let view_projection = |phase: u32| {
        jittered_projection(projection, taa_jitter(phase), PARITY_WIDTH as i32, PARITY_HEIGHT as i32)
            * view
    };

    // The same sequence the parity comparison ends on: history reset, then the
    // static-camera convergence frames (frame counter 0..31, phase = frame % 16).
    gpu.reset_taa_history();

    let mut variants = [
        // The GPU resolve: motion-vector reprojection, velocity/depth and
        // world-position rejection, the bounded exact-cycle mean on a static
        // camera, neighbourhood clamp.
        TaaReplay::new(
            "resolve (velocity+clamp+reject, GPU)",
            true,
            true,
            true,
            false,
            true,
            count,
        ),
        // The pre-motion-vector resolve (position reprojection + clamp +
        // position rejection), kept so one run reports the before number.
        TaaReplay::new(
            "old resolve (position+clamp+reject)",
            true,
            false,
            true,
            false,
            false,
            count,
        ),
        TaaReplay::new("clamp only", true, false, false, false, false, count),
        TaaReplay::new("ema (no clamp/reject)", false, false, false, false, false, count),
        TaaReplay::new(
            "velocity reproject, clamp only",
            true,
            true,
            false,
            false,
            false,
            count,
        ),
        TaaReplay::new(
            "velocity+clamp+reject, catmull-rom",
            true,
            true,
            true,
            true,
            false,
            count,
        ),
        // Attribution for the cycle path: the same mean without the clamp.
        TaaReplay::new("cycle, reject, no clamp", false, true, true, false, true, count),
    ];
    let mut prev_position = vec![Vec4::ZERO; count];
    let mut uniform_sum = vec![Vec3::ZERO; count];
    let mut uniform_frames = 0u32;
    let mut last = vec![Vec4::ZERO; count];
    let mut last_actual = vec![Vec4::ZERO; count];
    let mut distances: Vec<f32> = Vec::new();
    let mut invalid_previous = 0u64;
    let mut phase_single = [f32::NAN; 16];
    let mut temporal_lo = vec![f32::INFINITY; count];
    let mut temporal_hi = vec![f32::NEG_INFINITY; count];
    let pixel_error = |a: Vec4, b: Vec4| -> f64 {
        ((a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()) as f64 / 3.0
    };
    let mut reprojected = 0u64;
    let mut actual_gap_sum = 0.0f64;
    let mut actual_gap_max = 0.0f32;

    for frame in 0..TAA_CONVERGENCE_FRAMES {
        gpu.render(objects, &view, projection, &frame_lighting);
        gpu.finish();
        let current = gpu.read_lighting();
        let position = gpu.read_position();
        let motion = gpu.read_velocity();
        let actual = gpu.read_taa_resolved().expect("TAA history target");
        let weight = taa_history_weight(frame);
        let phase = frame % cycle;
        let prev_vp = if frame == 0 {
            view * *projection
        } else {
            view_projection((frame - 1) % cycle)
        };
        let ema_window = frame >= cycle;

        for y in 0..height {
            for x in 0..width {
                let index = y * width + x;
                let p = position[index];
                let current_pixel = current[index];
                let centre = sanitize_color(
                    Vec3::new(current_pixel.x, current_pixel.y, current_pixel.z),
                    Vec3::ZERO,
                );
                // 3x3 neighbourhood box of the current frame, exactly as the shader.
                let (mut lo3, mut hi3) = (centre, centre);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let nx = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                        let ny = (y as i32 + dy).clamp(0, height as i32 - 1) as usize;
                        let neighbour = current[ny * width + nx];
                        let n = sanitize_color(
                            Vec3::new(neighbour.x, neighbour.y, neighbour.z),
                            centre,
                        );
                        lo3 = Vec3::new(lo3.x.min(n.x), lo3.y.min(n.y), lo3.z.min(n.z));
                        hi3 = Vec3::new(hi3.x.max(n.x), hi3.y.max(n.y), hi3.z.max(n.z));
                    }
                }
                // Camera reprojection of the current world position through
                // the previous frame's (jittered) view-projection: the
                // previous pixel the old resolve sampled and the view depth
                // every rejection tolerance scales with.
                let mut camera_reprojection = None;
                if p.w >= 0.5 && weight > 0.0 && p.x.is_finite() && p.y.is_finite() && p.z.is_finite()
                {
                    let clip = prev_vp * Vec4::new(p.x, p.y, p.z, 1.0);
                    if clip.w > 0.0 {
                        camera_reprojection =
                            Some((clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5, clip.w));
                    }
                }
                let mut previous_uv = None;
                if let Some((u, v, clip_w)) = camera_reprojection {
                    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                        previous_uv = Some((u, v, clip_w));
                    }
                }

                // Nearest fetch of the previous frame's position at the
                // reprojected coordinate, shared by every variant.
                let mut previous_sample = None;
                if let Some((u, v, clip_w)) = previous_uv {
                    let ix = ((u * width as f32) as i32).clamp(0, width as i32 - 1) as usize;
                    let iy = ((v * height as f32) as i32).clamp(0, height as i32 - 1) as usize;
                    let previous = prev_position[(height - 1 - iy) * width + ix];
                    let previous_finite =
                        previous.x.is_finite() && previous.y.is_finite() && previous.z.is_finite();
                    let distance =
                        Vec3::new(previous.x - p.x, previous.y - p.y, previous.z - p.z).length();
                    if ema_window {
                        reprojected += 1;
                        if previous.w < 0.5 || !previous_finite {
                            invalid_previous += 1;
                        } else {
                            distances.push(distance);
                        }
                    }
                    previous_sample = Some((u, v, clip_w, previous, previous_finite, distance));
                }

                // Motion-vector reprojection. The G-buffer rows are read back
                // top-down while the attachment is written in GL window space
                // (v from the bottom), so the current v is flipped here; the
                // stored vector itself is in that GL space.
                let motion_pixel = motion[index];
                let mut velocity_uv = None;
                if p.w >= 0.5
                    && weight > 0.0
                    && p.x.is_finite()
                    && p.y.is_finite()
                    && p.z.is_finite()
                    && motion_pixel.w >= 0.5
                    && motion_pixel.x.is_finite()
                    && motion_pixel.y.is_finite()
                {
                    let u = (x as f32 + 0.5) / width as f32 + motion_pixel.x / width as f32;
                    let v = ((height - 1 - y) as f32 + 0.5) / height as f32
                        + motion_pixel.y / height as f32;
                    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
                        velocity_uv = Some((u, v));
                    }
                }

                for variant in variants.iter_mut() {
                    let mut resolved = centre;
                    let mut rejected = false;
                    let mut velocity_rejected = false;
                    let mut clamped = false;
                    let mut clamp_delta = 0.0f32;
                    let mut sampled = false;
                    // Which previous pixel this variant samples, and the view
                    // depth its rejection tolerance scales with.
                    let mut candidate = None;
                    if variant.velocity {
                        if let Some((u, v)) = velocity_uv {
                            // The shader's camera-only velocity/depth agreement
                            // tests: the stored vector must name the
                            // camera-reprojected pixel to within one pixel,
                            // and carry the same previous view depth. The
                            // shader's object-motion acceptance path
                            // (GpuObjectHistory) has no samples in this scene,
                            // so the replay mirrors the camera-only branch.
                            let agrees = match camera_reprojection {
                                Some((expected_u, expected_v, clip_w)) => {
                                    let error_px = ((u - expected_u) * width as f32)
                                        .hypot((v - expected_v) * height as f32);
                                    let tolerance = 0.05f32.max(0.02 * clip_w);
                                    error_px <= 1.0
                                        && (motion_pixel.z - clip_w).abs() <= tolerance
                                }
                                None => false,
                            };
                            if agrees {
                                candidate = Some((u, v, camera_reprojection.map_or(0.0, |c| c.2)));
                            } else {
                                rejected = true;
                                velocity_rejected = true;
                            }
                        }
                    } else {
                        candidate = previous_sample.map(|(u, v, w, _, _, _)| (u, v, w));
                    }
                    if let Some((u, v, clip_w)) = candidate {
                        let ix = ((u * width as f32) as i32).clamp(0, width as i32 - 1) as usize;
                        let iy = ((v * height as f32) as i32).clamp(0, height as i32 - 1) as usize;
                        let previous = prev_position[(height - 1 - iy) * width + ix];
                        let previous_finite = previous.x.is_finite()
                            && previous.y.is_finite()
                            && previous.z.is_finite();
                        let distance =
                            Vec3::new(previous.x - p.x, previous.y - p.y, previous.z - p.z).length();
                        let tolerance = 0.05f32.max(0.02 * clip_w);
                        let invalid =
                            previous.w < 0.5 || !previous_finite || distance > tolerance;
                        if variant.reject_position && invalid {
                            rejected = true;
                            // The GPU writes a zero cycle state on rejection.
                            variant.running[index] = Vec3::ZERO;
                            variant.counts[index] = 0.0;
                        } else {
                            sampled = true;
                            let history = if variant.catmull_rom {
                                sample_history_catmull_rom(&variant.history, width, height, u, v)
                            } else {
                                sample_history_bilinear(&variant.history, width, height, u, v)
                            };
                            if variant.cycle && frame > 0 {
                                // Mirror the exact-cycle resolve: bounded
                                // running mean of the phases, blended into the
                                // previous resolved mean by count / cycle.
                                let (running, count) = cycle_accumulate(
                                    variant.running[index],
                                    variant.counts[index],
                                    centre,
                                    cycle,
                                );
                                resolved = resolve_cycle(history, running, count, cycle);
                                variant.running[index] = round_to_half3(running);
                                variant.counts[index] = round_to_half(count);
                            } else {
                                let clamped_history = if variant.clamp {
                                    clamp_history(history, lo3, hi3)
                                } else {
                                    history
                                };
                                clamp_delta = (clamped_history.x - history.x)
                                    .abs()
                                    .max((clamped_history.y - history.y).abs())
                                    .max((clamped_history.z - history.z).abs());
                                clamped = clamp_delta > 0.0;
                                resolved = centre * (1.0 - weight) + clamped_history * weight;
                            }
                            if variant.cycle && variant.clamp {
                                // The GPU's final anti-ghosting clamp.
                                let before = resolved;
                                resolved = clamp_history(resolved, lo3, hi3);
                                clamp_delta = (resolved.x - before.x)
                                    .abs()
                                    .max((resolved.y - before.y).abs())
                                    .max((resolved.z - before.z).abs());
                                clamped = clamp_delta > 0.0;
                            }
                        }
                    }
                    let sanitized = sanitize_color(resolved, centre);
                    let stored = round_to_half3(sanitized);
                    let half_delta = (stored.x - sanitized.x)
                        .abs()
                        .max((stored.y - sanitized.y).abs())
                        .max((stored.z - sanitized.z).abs());
                    variant.history[index] = stored;
                    if ema_window {
                        if sampled {
                            variant.sampled += 1;
                        }
                        if rejected {
                            variant.rejected += 1;
                        }
                        if velocity_rejected {
                            variant.velocity_rejected += 1;
                        }
                        if clamped {
                            variant.clamped += 1;
                            variant.clamp_sum += clamp_delta as f64;
                        }
                        variant.half_sum += half_delta as f64;
                    }
                }

                if ema_window {
                    let luma = (current_pixel.x + current_pixel.y + current_pixel.z) / 3.0;
                    temporal_lo[index] = temporal_lo[index].min(luma);
                    temporal_hi[index] = temporal_hi[index].max(luma);
                    uniform_sum[index] +=
                        Vec3::new(current_pixel.x, current_pixel.y, current_pixel.z);
                }
            }
        }
        uniform_frames += ema_window as u32;
        if ema_window {
            let mut phase_error = 0.0f64;
            let mut phase_count = 0usize;
            for index in 0..count {
                if covered[index] {
                    phase_error += pixel_error(current[index], supersampled[index]);
                    phase_count += 1;
                }
            }
            phase_single[phase as usize] = (phase_error / phase_count.max(1) as f64) as f32;
        }
        // How far the half-float replay is from what the GPU actually stored.
        for index in 0..count {
            let simulated = variants[0].history[index];
            let real = actual[index];
            let delta = (simulated.x - real.x)
                .abs()
                .max((simulated.y - real.y).abs())
                .max((simulated.z - real.z).abs());
            actual_gap_sum += delta as f64;
            actual_gap_max = actual_gap_max.max(delta);
        }
        prev_position = position;
        last = current;
        last_actual = actual;
    }

    let to_vec4 = |buffer: &[Vec3]| -> Vec<Vec4> {
        buffer
            .iter()
            .map(|color| Vec4::new(color.x, color.y, color.z, 1.0))
            .collect()
    };
    let mae = |buffer: &[Vec4]| mean_abs_difference_masked(buffer, supersampled, |i| covered[i]).0;
    println!("\n  -- TAA resolve diagnostic (CPU replay of the real GPU buffers) --");
    println!(
        "  [TAA diag] replay vs GPU history: mean {:.6} max {:.6} (resolve half must reproduce the GPU)",
        actual_gap_sum / (count * TAA_CONVERGENCE_FRAMES as usize) as f64,
        actual_gap_max
    );
    println!(
        "  [TAA diag] single jittered frame MAE {:.4} | uniform 16-phase GPU mean MAE {:.4} | actual TAA MAE {:.4}",
        mae(&last),
        mae(&(0..count)
            .map(|index| {
                let mean = uniform_sum[index] / uniform_frames.max(1) as f32;
                Vec4::new(mean.x, mean.y, mean.z, 1.0)
            })
            .collect::<Vec<_>>()),
        mae(&last_actual)
    );
    // Edge mask from the last frame's world position: any 4-neighbour more
    // than 0.1 m away is a silhouette (the same tolerance the geometry
    // cross-check uses).
    let edge: Vec<bool> = (0..count)
        .map(|index| {
            let x = index % width;
            let y = index / width;
            let centre = prev_position[index];
            [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| {
                let nx = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                let ny = (y as i32 + dy).clamp(0, height as i32 - 1) as usize;
                let neighbour = prev_position[ny * width + nx];
                Vec3::new(
                    neighbour.x - centre.x,
                    neighbour.y - centre.y,
                    neighbour.z - centre.z,
                )
                .length()
                    > 0.1
            })
        })
        .collect();
    let single_mae = mae(&last);
    let (mut single_stable, mut single_stable_n) = (0.0f64, 0usize);
    let (mut single_excluded, mut single_excluded_n) = (0.0f64, 0usize);
    let (mut single_smooth, mut single_smooth_n) = (0.0f64, 0usize);
    let (mut single_busy, mut single_busy_n) = (0.0f64, 0usize);
    for index in 0..count {
        if !covered[index] {
            continue;
        }
        let error = pixel_error(last[index], supersampled[index]);
        if temporally_excluded.get(index).copied().unwrap_or(false) {
            single_excluded += error;
            single_excluded_n += 1;
        } else {
            single_stable += error;
            single_stable_n += 1;
        }
        if temporal_hi[index] - temporal_lo[index] > 0.05 {
            single_busy += error;
            single_busy_n += 1;
        } else {
            single_smooth += error;
            single_smooth_n += 1;
        }
    }
    println!(
        "  [TAA diag] single frame split by temporal exclusion: stable {:.4} ({} px) | excluded-by-identity {:.4} ({} px) | smooth {:.4} ({} px) | lighting-edge {:.4} ({} px)",
        single_stable / single_stable_n.max(1) as f64,
        single_stable_n,
        single_excluded / single_excluded_n.max(1) as f64,
        single_excluded_n,
        single_smooth / single_smooth_n.max(1) as f64,
        single_smooth_n,
        single_busy / single_busy_n.max(1) as f64,
        single_busy_n,
    );
    for variant in &variants {
        let buffer = to_vec4(&variant.history);
        let (mut interior_sum, mut interior_n) = (0.0f64, 0usize);
        let (mut edge_sum, mut edge_n) = (0.0f64, 0usize);
        let (mut stable_sum, mut stable_n) = (0.0f64, 0usize);
        let (mut excluded_sum, mut excluded_n) = (0.0f64, 0usize);
        let (mut smooth_sum, mut smooth_n) = (0.0f64, 0usize);
        let (mut busy_sum, mut busy_n) = (0.0f64, 0usize);
        let (mut better, mut worse) = (0usize, 0usize);
        for index in 0..count {
            if !covered[index] {
                continue;
            }
            let error = pixel_error(buffer[index], supersampled[index]);
            let single = pixel_error(last[index], supersampled[index]);
            if edge[index] {
                edge_sum += error;
                edge_n += 1;
            } else {
                interior_sum += error;
                interior_n += 1;
            }
            if temporally_excluded.get(index).copied().unwrap_or(false) {
                excluded_sum += error;
                excluded_n += 1;
            } else {
                stable_sum += error;
                stable_n += 1;
            }
            if temporal_hi[index] - temporal_lo[index] > 0.05 {
                busy_sum += error;
                busy_n += 1;
            } else {
                smooth_sum += error;
                smooth_n += 1;
            }
            if error + 1.0e-4 < single {
                better += 1;
            } else if error > single + 1.0e-4 {
                worse += 1;
            }
        }
        let total = variant.sampled + variant.rejected;
        println!(
            "  [TAA diag] {:36} MAE {:.4} (interior {:.4} edge {:.4} stable {:.4} excluded {:.4} smooth {:.4} lighting-edge {:.4}) | vs single better {better} worse {worse} | sampled {:5.1}% rejected {:5.1}% | clamp {:5.1}% D {:.5} | half D {:.6} | v-rejected {:5.1}%",
            variant.name,
            mae(&buffer),
            interior_sum / interior_n.max(1) as f64,
            edge_sum / edge_n.max(1) as f64,
            stable_sum / stable_n.max(1) as f64,
            excluded_sum / excluded_n.max(1) as f64,
            smooth_sum / smooth_n.max(1) as f64,
            busy_sum / busy_n.max(1) as f64,
            100.0 * variant.sampled as f64 / total.max(1) as f64,
            100.0 * variant.rejected as f64 / total.max(1) as f64,
            100.0 * variant.clamped as f64 / variant.sampled.max(1) as f64,
            variant.clamp_sum / variant.clamped.max(1) as f64,
            variant.half_sum / (count * TAA_CONVERGENCE_FRAMES as usize) as f64,
            100.0 * variant.velocity_rejected as f64 / total.max(1) as f64,
        );
    }
    println!("  [TAA diag] single jittered frame MAE {single_mae:.4}");
    let finite_phases: Vec<f32> = phase_single
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if !finite_phases.is_empty() {
        let min = finite_phases.iter().copied().fold(f32::MAX, f32::min);
        let max = finite_phases.iter().copied().fold(0.0f32, f32::max);
        let mean = finite_phases.iter().sum::<f32>() / finite_phases.len() as f32;
        println!(
            "  [TAA diag] single-frame MAE per phase: min {min:.4} mean {mean:.4} max {max:.4} | phase 15 {:.4}",
            phase_single[15]
        );
    }
    distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let percentile = |p: f64| -> f32 {
        if distances.is_empty() {
            0.0
        } else {
            distances[((distances.len() - 1) as f64 * p).round() as usize]
        }
    };
    println!(
        "  [TAA diag] position distance at reprojected pixels: p50 {:.4} p90 {:.4} p99 {:.4} max {:.4} m | {} invalid previous ({:.2}% of {})",
        percentile(0.5),
        percentile(0.9),
        percentile(0.99),
        distances.last().copied().unwrap_or(0.0),
        invalid_previous,
        100.0 * invalid_previous as f64 / reprojected.max(1) as f64,
        reprojected
    );

    // Phase weights of the steady-state history at the last frame: the running
    // mean of the first cycle (uniform, scaled by the surviving fraction) plus
    // the 0.9 EMA over the second cycle. The weighted mean jitter is the phase
    // bias the resolve carries against the uniform cycle average.
    let mut phase_weights = [0.0f32; 16];
    for age in 0..cycle {
        phase_weights[((TAA_CONVERGENCE_FRAMES - 1 - age) % cycle) as usize] +=
            0.1 * 0.9f32.powi(age as i32);
    }
    let remnant = 0.9f32.powi(cycle as i32) / cycle as f32;
    for weight in phase_weights.iter_mut() {
        *weight += remnant;
    }
    let uniform_mean = (0..cycle).fold(Vec2::ZERO, |acc, phase| acc + taa_jitter(phase))
        / cycle as f32;
    let weighted_mean = (0..cycle).fold(Vec2::ZERO, |acc, phase| {
        acc + taa_jitter(phase) * phase_weights[phase as usize]
    });
    let (low, high) = phase_weights
        .iter()
        .fold((f32::MAX, 0.0f32), |(low, high), weight| {
            (low.min(*weight), high.max(*weight))
        });
    println!(
        "  [TAA diag] phase weights: {low:.4}..{high:.4} ({:.2}x) | mean jitter weighted ({:.3},{:.3}) vs uniform ({:.3},{:.3}) -> {:.3} px bias",
        high / low.max(1.0e-9),
        weighted_mean.x,
        weighted_mean.y,
        uniform_mean.x,
        uniform_mean.y,
        (weighted_mean - uniform_mean).length()
    );
}

/// Readback probe for the point-shadow cube orientation.
///
/// Renders one small occluder just off the centre of each cube face, then
/// compares the stored face depth at the texel the face matrix projects the
/// occluder to against the texel the GL sampler reads for the same world
/// direction (the specification's `(s, t)` table). A cube rendered upside
/// down stores the occluder at the first texel while the sampler looks at the
/// second, so the two depths differ.
fn point_cube_orientation_probe(gpu: &GpuDeferred) {
    let light = GpuPointLight {
        position: Vec3::new(0.0, 3.0, 0.0),
        color: Vec3::ONE,
        intensity: 1.0,
        radius: 12.0,
        cast_shadows: true,
    };
    let (cube_vertices, cube_indices) = bench_cube_buffers();
    let mut probes = Vec::new();
    let mut transforms = Vec::new();
    for face in 0..6 {
        let (right, up) = ow_render::gpu_deferred::cube_face_axes(face);
        let direction = (ow_render::gpu_deferred::CUBE_FACE_DIRECTIONS[face]
            + right * 0.15
            + up * 0.4)
            .normalize();
        probes.push((face, direction));
        transforms.push(
            Mat4::identity()
                .translate(light.position + direction * 2.0)
                .scale(Vec3::splat(0.12)),
        );
    }
    let objects: Vec<GpuObject> = transforms
        .iter()
        .map(|transform| GpuObject {
            vertices: &cube_vertices,
            indices: &cube_indices,
            model: *transform,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .collect();
    let eye = Vec3::new(0.0, 3.0, 9.0);
    let view = Mat4::look_at(eye, Vec3::new(0.0, 3.0, 0.0), Vec3::UP);
    let projection = parity_projection();
    let lights = [light];
    let lighting = GpuLighting {
        point_lights: &lights,
        ..GpuLighting::new(Vec3::new(0.0, -1.0, 0.0), Vec3::ONE, eye, Vec3::ZERO)
    };
    gpu.render(&objects, &view, &projection, &lighting);
    gpu.finish();

    let size = 256.0f32;
    let faces =
        ow_render::gpu_deferred::cube_face_view_projections(light.position, 0.1, light.radius);
    let mut mismatched = 0usize;
    for (face, direction) in probes {
        let point = light.position + direction * 2.0;
        let clip = faces[face] * Vec4::new(point.x, point.y, point.z, 1.0);
        let ndc = Vec3::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w);
        let matrix_x = (((ndc.x + 1.0) * 0.5) * size) as i32;
        let matrix_y = (((ndc.y + 1.0) * 0.5) * size) as i32;
        let (right, up) = ow_render::gpu_deferred::cube_face_axes(face);
        let axis = direction
            .dot(&ow_render::gpu_deferred::CUBE_FACE_DIRECTIONS[face])
            .abs();
        let sampler_x = ((direction.dot(&right) / axis + 1.0) * 0.5 * size) as i32;
        let sampler_y = ((direction.dot(&up) / axis + 1.0) * 0.5 * size) as i32;
        let matrix_depth = gpu.read_point_shadow_face(face as u32, matrix_x, matrix_y);
        let sampler_depth = gpu.read_point_shadow_face(face as u32, sampler_x, sampler_y);
        println!(
            "  [cube probe] face {face}: occluder renders at ({matrix_x}, {matrix_y}) depth {matrix_depth:.4} | GL sampler reads ({sampler_x}, {sampler_y}) depth {sampler_depth:.4}"
        );
        if (matrix_depth - sampler_depth).abs() > 0.01 {
            mismatched += 1;
        }
    }
    assert_eq!(
        mismatched, 0,
        "the point cube is rendered in a different orientation than the GL sampler reads it ({mismatched}/6 faces)"
    );
}

/// GPU/software lighting parity as a discoverable test. It needs a working
/// OpenGL context, so it is ignored by default:
/// `cargo test --bin benchmark -- --ignored gpu_deferred_parity`
#[test]
#[ignore = "requires a working OpenGL context"]
fn gpu_deferred_parity() {
    bench_deferred_gpu(0.0, true);
}

// ---------------------------------------------------------------------------
// Focused GPU/software parity scenes (render-parity finding 1.4)
// ---------------------------------------------------------------------------
//
// The base scene exercises a flat, uniformly scaled cube grid with no texture
// maps, zero fog and one shadow caster per light type, so it cannot catch
// divergences in those paths. Every scene below isolates one feature, runs the
// same coverage/p95/edge/MAE checks as the base scene, and is asserted
// independently. A diverging scene fails the run with its exact metric instead
// of being weakened until it passes.

const PARITY_WIDTH: u32 = 640;
const PARITY_HEIGHT: u32 = 480;

// GL constants the platform binding does not expose (core GL 3.x values).
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA8: i32 = 0x8058;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: u32 = 0x2601;
const GL_REPEAT: u32 = 0x2901;

fn parity_projection() -> Mat4 {
    Mat4::perspective(
        60f32.to_radians(),
        PARITY_WIDTH as f32 / PARITY_HEIGHT as f32,
        0.1,
        200.0,
    )
}

/// Software reference renderer with a camera matching the GPU submission.
fn parity_reference(eye: Vec3, view: Mat4, projection: Mat4) -> DeferredRenderer {
    let reference = DeferredRenderer::new(DeferredConfig {
        width: PARITY_WIDTH,
        height: PARITY_HEIGHT,
        shadow_map_size: 1024,
        ..DeferredConfig::default()
    });
    let mut camera = DeferredCamera::new_perspective(eye, 60f32.to_radians(), 0.1, 200.0);
    camera.view_matrix = view;
    camera.projection_matrix = projection;
    reference.add_camera(camera);
    reference
}

/// Minimum per-pixel lighting difference worth a G-buffer surface probe.
///
/// A pixel below this floor stays in the interior/edge sums, so skipping its
/// probe can only make an error metric larger, never smaller: the strict gates
/// are never weakened. It simply cannot be excluded, which is the conservative
/// outcome.
const SURFACE_PROBE_DIFF_FLOOR: f64 = 0.01;

/// Radius, in pixels, searched in the software normal buffer for the face the
/// GPU may have picked instead of the software one.
const SURFACE_NORMAL_NEIGHBOURHOOD: i32 = 6;

/// World-position tolerance for treating two G-buffer samples as the same
/// corner (the same 0.1 m scale the geometry cross-check uses).
const SURFACE_POSITION_TOLERANCE: f32 = 0.1;

/// Normal dot product at and above which the two paths are considered to have
/// picked the same surface.
const SURFACE_NORMAL_AGREEMENT: f32 = 0.9;

/// One pixel's G-buffer sample, as returned by a surface probe.
struct SurfaceSample {
    software_normal: Vec4,
    gpu_normal: Vec4,
    software_position: Vec4,
    gpu_position: Vec4,
}

fn finite_vec4(value: Vec4) -> bool {
    value.x.is_finite() && value.y.is_finite() && value.z.is_finite()
}

fn normal_dot(a: Vec4, b: Vec4) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

/// Whether the software normal buffer holds `target` within
/// [`SURFACE_NORMAL_NEIGHBOURHOOD`] pixels of `(x, y)`.
///
/// A coplanar corner is a boundary between faces, so the face the GPU picked is
/// the software normal of an adjacent pixel. A mislit face has no such
/// neighbour: its GPU normal exists nowhere on the surrounding software
/// surface.
fn software_normal_near(
    normals: &[Vec4],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    target: Vec4,
) -> bool {
    let radius = SURFACE_NORMAL_NEIGHBOURHOOD;
    let x0 = (x as i32 - radius).max(0) as usize;
    let x1 = ((x as i32 + radius).max(0) as usize).min(width - 1);
    let y0 = (y as i32 - radius).max(0) as usize;
    let y1 = ((y as i32 + radius).max(0) as usize).min(height - 1);
    for ny in y0..=y1 {
        for nx in x0..=x1 {
            let normal = normals[ny * width + nx];
            if finite_vec4(normal) && normal_dot(normal, target) >= SURFACE_NORMAL_AGREEMENT {
                return true;
            }
        }
    }
    false
}

/// Whether the surface-identity exclusion may drop this pixel from the strict
/// interior/edge/max gates.
///
/// Only a coplanar corner qualifies: the two rasterizers picked different
/// faces of the same corner, so the normals disagree while the world positions
/// coincide, and the GPU's normal must belong to a face that is present next
/// to the pixel in the software G-buffer. Everything else is kept: a mislit
/// face (positions agree, but no neighbouring software normal matches the GPU
/// one), a stale or wrong surface (positions disagree) and a non-finite normal
/// or position (a real defect, never a corner).
fn surface_exclusion_allowed(
    sample: &SurfaceSample,
    normal_near: impl FnOnce(Vec4) -> bool,
) -> bool {
    if !finite_vec4(sample.software_normal) || !finite_vec4(sample.gpu_normal) {
        return false;
    }
    if normal_dot(sample.software_normal, sample.gpu_normal) >= SURFACE_NORMAL_AGREEMENT {
        return false;
    }
    let (a, b) = (sample.software_position, sample.gpu_position);
    if !finite_vec4(a) || !finite_vec4(b) {
        return false;
    }
    let delta = Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z).length();
    let same_position = delta.is_finite() && delta <= SURFACE_POSITION_TOLERANCE;
    if !same_position {
        return false;
    }
    normal_near(sample.gpu_normal)
}

/// Interior/edge split of one parity comparison.
struct ParityClassification {
    /// Pixels covered by both paths inside the two-pixel border.
    covered: usize,
    interior_error: f64,
    interior_count: usize,
    edge_error: f64,
    edge_count: usize,
    max_interior_diff: f64,
    max_interior_at: usize,
    /// Pixels dropped by the surface-identity exclusion.
    surface_excluded: usize,
    /// Of those, pixels that would have been interior samples.
    excluded_interior: usize,
    buckets: [usize; 5],
}

/// Classifies every covered pixel into the interior/edge buckets.
///
/// Pixels selected by `excluded` are skipped entirely (they are reported by
/// the caller's exclusion guard, never silently dropped). `probe` is only
/// called for pixels whose lighting difference reaches
/// [`SURFACE_PROBE_DIFF_FLOOR`], so the per-pixel GPU G-buffer readback is paid
/// on candidates instead of on every covered pixel.
#[allow(clippy::too_many_arguments)]
fn classify_parity(
    width: usize,
    height: usize,
    software: &[Vec4],
    gpu_lighting: &[Vec4],
    software_depth: &[f32],
    software_normals: &[Vec4],
    excluded: &[bool],
    mut probe: impl FnMut(usize) -> SurfaceSample,
) -> ParityClassification {
    let mut classification = ParityClassification {
        covered: 0,
        interior_error: 0.0,
        interior_count: 0,
        edge_error: 0.0,
        edge_count: 0,
        max_interior_diff: 0.0,
        max_interior_at: 0,
        surface_excluded: 0,
        excluded_interior: 0,
        buckets: [0; 5],
    };
    for y in 2..height - 2 {
        for x in 2..width - 2 {
            let index = y * width + x;
            if excluded.get(index).copied().unwrap_or(false) {
                continue;
            }
            if software_depth[index] >= 1.0 || gpu_lighting[index].w < 0.5 {
                continue;
            }
            classification.covered += 1;
            let depth = software_depth[index];
            let flat = [index - 2, index + 2, index - 2 * width, index + 2 * width]
                .iter()
                .all(|neighbor| (software_depth[*neighbor] - depth).abs() < 1.0e-4);
            let diff = ((software[index].x - gpu_lighting[index].x).abs()
                + (software[index].y - gpu_lighting[index].y).abs()
                + (software[index].z - gpu_lighting[index].z).abs()) as f64
                / 3.0;
            if diff >= SURFACE_PROBE_DIFF_FLOOR {
                let sample = probe(index);
                if surface_exclusion_allowed(&sample, |target| {
                    software_normal_near(software_normals, width, height, x, y, target)
                }) {
                    classification.surface_excluded += 1;
                    if flat {
                        classification.excluded_interior += 1;
                    }
                    continue;
                }
            }
            if flat {
                classification.interior_error += diff;
                classification.interior_count += 1;
                if diff > classification.max_interior_diff {
                    classification.max_interior_diff = diff;
                    classification.max_interior_at = index;
                }
            } else {
                classification.edge_error += diff;
                classification.edge_count += 1;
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
            classification.buckets[bucket] += 1;
        }
    }
    classification
}

/// Structural bounds that keep the surface-identity exclusion from vacating
/// the strict gates (wave10 B1).
///
/// The exclusion may drop at most 1% of the covered pixels (with a 64-pixel
/// allowance for a handful of corner texels), at least 90% of the interior
/// sample that would exist without it must survive, and at least 90% of the
/// covered pixels must stay classified at all. Edge pixels are ~30% of the
/// base scene, so the last floor is on interior+edge while the interior
/// survival is checked separately.
fn surface_exclusion_failures(
    scene: &str,
    covered: usize,
    excluded: usize,
    interior: usize,
    excluded_interior: usize,
    edge: usize,
) -> Vec<String> {
    let mut failures = Vec::new();
    let allowed = (covered / 100).max(64);
    if excluded > allowed {
        failures.push(format!(
            "[{scene}] surface-identity exclusion dropped {excluded} of {covered} covered px (bound {allowed} = 1%)"
        ));
    }
    let would_be_interior = interior + excluded_interior;
    if interior * 10 < would_be_interior * 9 {
        failures.push(format!(
            "[{scene}] surface-identity exclusion left {interior} of {would_be_interior} interior px (< 90%)"
        ));
    }
    if (interior + edge) * 10 < covered * 9 {
        failures.push(format!(
            "[{scene}] only {} of {covered} covered px remain classified (< 90%)",
            interior + edge
        ));
    }
    failures
}

/// Per-metric gates of one comparison.
///
/// The defaults are the global single-frame gates every non-TAA scene keeps.
/// The TAA variant derives its own from the supersampled measurement: a
/// temporal average cannot meet a point-sample gate, and the phase-weight
/// bias is analytic (`taa_ema_phase_weights_stay_near_the_uniform_cycle_average`
/// in ow-render pins it at 0.0743 of a full-contrast step, 4.85x phase ratio).
#[derive(Clone, Copy)]
struct ParityBounds {
    mae: f64,
    p95: f32,
    edge_mae: f64,
    interior_mae: f64,
    interior_max: f64,
}

impl Default for ParityBounds {
    fn default() -> Self {
        Self {
            mae: 0.02,
            p95: 0.02,
            edge_mae: 0.01,
            interior_mae: 0.005,
            interior_max: 0.1,
        }
    }
}

/// Every metric one GPU/software comparison produces.
struct ParityMetrics {
    scene: &'static str,
    mae: f64,
    p95: f32,
    compared: usize,
    software_occupied: usize,
    gpu_occupied: usize,
    missing_on_gpu: usize,
    extra_on_gpu: usize,
    software_alpha_mismatch: usize,
    edge_mae: f64,
    edge_count: usize,
    interior_mae: f64,
    interior_count: usize,
    interior_max_diff: f64,
    interior_max_at: usize,
    /// Pixels covered by both paths inside the border.
    covered: usize,
    /// Pixels dropped by the surface-identity exclusion.
    surface_excluded: usize,
    /// Of those, pixels that would have been interior samples.
    excluded_interior: usize,
    /// Pixels the caller excluded a priori (temporal surface-identity
    /// instability or fractional coverage) that would otherwise be covered.
    temporally_excluded: usize,
    /// Metrics this scene asserts. Defaults to the global gates.
    bounds: ParityBounds,
}

impl ParityMetrics {
    /// The base scene's asserts as messages, so all focused scenes can report
    /// before the run fails once with the complete list.
    fn failures(&self) -> Vec<String> {
        let scene = self.scene;
        let bounds = self.bounds;
        let coverage_slack = (self.software_occupied / 100).max(64);
        let mut failures = Vec::new();
        if self.software_alpha_mismatch != 0 {
            failures.push(format!(
                "[{scene}] software lighting alpha disagrees with its depth coverage on {} px",
                self.software_alpha_mismatch
            ));
        }
        if self.software_occupied <= 10_000 {
            failures.push(format!(
                "[{scene}] not enough software-covered pixels to compare: {}",
                self.software_occupied
            ));
        }
        if self.compared + coverage_slack < self.software_occupied {
            failures.push(format!(
                "[{scene}] compared-pixel count {} is not close to software-occupied {} (missing {} px on the GPU)",
                self.compared, self.software_occupied, self.missing_on_gpu
            ));
        }
        if self.missing_on_gpu > coverage_slack {
            failures.push(format!(
                "[{scene}] GPU left {} software-occupied pixels empty (tolerance {coverage_slack})",
                self.missing_on_gpu
            ));
        }
        let extra_slack = (self.gpu_occupied / 100).max(coverage_slack);
        if self.extra_on_gpu > extra_slack {
            failures.push(format!(
                "[{scene}] GPU covered {} pixels the software reference left empty (tolerance {extra_slack})",
                self.extra_on_gpu
            ));
        }
        if self.p95 >= bounds.p95 {
            failures.push(format!(
                "[{scene}] 95th percentile per-pixel diff {:.4} exceeds {}",
                self.p95, bounds.p95
            ));
        }
        if self.mae >= bounds.mae {
            failures.push(format!(
                "[{scene}] GPU lighting diverges from the software reference: MAE {:.4} exceeds {}",
                self.mae, bounds.mae
            ));
        }
        if self.edge_mae >= bounds.edge_mae {
            failures.push(format!(
                "[{scene}] edge-region lighting diverges: edge MAE {:.4} over {} px exceeds {}",
                self.edge_mae, self.edge_count, bounds.edge_mae
            ));
        }
        if self.interior_mae >= bounds.interior_mae {
            failures.push(format!(
                "[{scene}] interior lighting diverges: interior MAE {:.4} over {} px exceeds {}",
                self.interior_mae, self.interior_count, bounds.interior_mae
            ));
        }
        if self.interior_max_diff >= bounds.interior_max {
            failures.push(format!(
                "[{scene}] interior max diff {:.4} at ({}, {}) exceeds {}",
                self.interior_max_diff,
                self.interior_max_at % PARITY_WIDTH as usize,
                self.interior_max_at / PARITY_WIDTH as usize,
                bounds.interior_max
            ));
        }
        failures.extend(surface_exclusion_failures(
            scene,
            self.covered,
            self.surface_excluded,
            self.interior_count,
            self.excluded_interior,
            self.edge_count,
        ));
        // The temporal exclusion is the caller's, so it is capped here: it may
        // never vacate the strict gates by dropping most of the image.
        let temporal_allowed = (self.covered.max(1) / 5).max(64);
        if self.temporally_excluded > temporal_allowed {
            failures.push(format!(
                "[{scene}] temporal exclusion dropped {} of {} covered px (bound {temporal_allowed} = 20%)",
                self.temporally_excluded,
                self.covered + self.temporally_excluded
            ));
        }
        failures
    }
}

/// Compares a GPU lighting readback against a software lighting readback and
/// prints the full diagnostic block (MAE, percentiles, coverage, max-diff
/// pixel, histogram, interior/edge split and geometry cross-check).
#[allow(clippy::too_many_arguments)]
fn parity_metrics(
    scene: &'static str,
    gpu: &ow_render::gpu_deferred::GpuDeferred,
    reference: &DeferredRenderer,
    view: &Mat4,
    projection: &Mat4,
    gpu_lighting: &[Vec4],
    software: &[Vec4],
    software_depth: &[f32],
) -> ParityMetrics {
    parity_metrics_excluding(
        scene,
        gpu,
        reference,
        view,
        projection,
        gpu_lighting,
        software,
        software_depth,
        &[],
    )
}

/// [`parity_metrics`] with an a-priori pixel exclusion.
///
/// `excluded` marks pixels where the comparison is not defined (for the TAA
/// variant: the software surface identity is not stable across the jitter
/// cycle, or the pixel is only fractionally covered). The exclusion is capped
/// in [`ParityMetrics::failures`], so it can never vacate the gates.
#[allow(clippy::too_many_arguments)]
fn parity_metrics_excluding(
    scene: &'static str,
    gpu: &ow_render::gpu_deferred::GpuDeferred,
    reference: &DeferredRenderer,
    view: &Mat4,
    projection: &Mat4,
    gpu_lighting: &[Vec4],
    software: &[Vec4],
    software_depth: &[f32],
    excluded: &[bool],
) -> ParityMetrics {
    let width = PARITY_WIDTH as usize;
    let height = PARITY_HEIGHT as usize;
    let mut error = 0.0f64;
    let mut compared = 0usize;
    let mut software_occupied = 0usize;
    let mut gpu_occupied = 0usize;
    let mut missing_on_gpu = 0usize;
    let mut extra_on_gpu = 0usize;
    let mut software_alpha_mismatch = 0usize;
    let mut temporally_excluded = 0usize;
    let mut missing_at: Vec<usize> = Vec::new();
    let mut extra_at: Vec<usize> = Vec::new();
    let mut diffs: Vec<f32> = Vec::with_capacity(gpu_lighting.len());
    let mut max_diff = 0.0f32;
    let mut max_at = 0usize;
    for (index, (software_pixel, gpu_pixel)) in software.iter().zip(gpu_lighting.iter()).enumerate() {
        let software_covered = software_depth[index] < 1.0;
        let gpu_covered = gpu_pixel.w >= 0.5;
        if excluded.get(index).copied().unwrap_or(false) {
            if software_covered && gpu_covered {
                temporally_excluded += 1;
            }
            continue;
        }
        if software_covered {
            software_occupied += 1;
        }
        if (software_pixel.w >= 0.5) != software_covered {
            software_alpha_mismatch += 1;
        }
        if gpu_covered {
            gpu_occupied += 1;
        }
        match (software_covered, gpu_covered) {
            (true, true) => {
                let diff = (software_pixel.x - gpu_pixel.x)
                    .abs()
                    .max((software_pixel.y - gpu_pixel.y).abs())
                    .max((software_pixel.z - gpu_pixel.z).abs());
                error += ((software_pixel.x - gpu_pixel.x).abs()
                    + (software_pixel.y - gpu_pixel.y).abs()
                    + (software_pixel.z - gpu_pixel.z).abs()) as f64
                    / 3.0;
                compared += 1;
                if diff > max_diff {
                    max_diff = diff;
                    max_at = index;
                }
                diffs.push(diff);
            }
            (true, false) => {
                missing_on_gpu += 1;
                missing_at.push(index);
            }
            (false, true) => {
                extra_on_gpu += 1;
                extra_at.push(index);
            }
            (false, false) => {}
        }
    }
    diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let percentile = |p: f64| -> f32 {
        if diffs.is_empty() {
            0.0
        } else {
            diffs[(((diffs.len() - 1) as f64 * p).round() as usize).min(diffs.len() - 1)]
        }
    };
    let p95 = percentile(0.95);
    let p99 = percentile(0.99);
    let mae = error / compared.max(1) as f64;
    println!(
        "  [{scene}] lighting parity (GPU vs software): MAE {mae:.4} over {compared} covered pixels | p95 {p95:.4} p99 {p99:.4}"
    );
    println!(
        "  [{scene}] coverage: software {software_occupied} px | gpu {gpu_occupied} px | missing on gpu {missing_on_gpu} | extra on gpu {extra_on_gpu} | alpha mismatches {software_alpha_mismatch}"
    );
    // Coverage disagreements are only counted by the gates above. Locate the
    // actual pixel(s) with both paths' depth and surface so a recorded
    // residual can be classified (a rasterisation/depth tie at a shared edge
    // vs a real hole) instead of living on as an unexamined count.
    if !missing_at.is_empty() || !extra_at.is_empty() {
        let frame = reference.deferred_frame();
        let reads = frame.gbuffer.read();
        let gpu_pixel_at = |x: usize, y: usize| {
            let pixel = gpu.read_gbuffer_pixel(x as i32, height as i32 - 1 - y as i32);
            let world = pixel[2];
            let clip = *projection * (*view * Vec4::new(world.x, world.y, world.z, 1.0));
            let depth = if world.w >= 0.5 && clip.w.abs() > f32::EPSILON {
                clip.z / clip.w * 0.5 + 0.5
            } else {
                f32::NAN
            };
            (pixel, depth)
        };
        // One disagreement pixel with both paths' own values and the nearest
        // pixel the other path covers. The same surface one pixel over means
        // the shared edge simply rasterised to the other side; a surface at a
        // different depth is where a D24-vs-f32 depth tie can flip the test;
        // no surface at all nearby would be a real hole.
        let report = |missing: bool, index: usize| {
            let x = index % width;
            let y = index / width;
            let (pixel, gpu_depth) = gpu_pixel_at(x, y);
            let software_world = reads.position.get(x as u32, y as u32);
            let software_normal = reads.normal.get(x as u32, y as u32);
            let anchor = if missing { software_world } else { pixel[2] };
            let mut nearest = (f32::INFINITY, usize::MAX);
            for ny in y.saturating_sub(2)..=(y + 2).min(height - 1) {
                for nx in x.saturating_sub(2)..=(x + 2).min(width - 1) {
                    let other = ny * width + nx;
                    if other == index {
                        continue;
                    }
                    let position = if missing {
                        if gpu_lighting[other].w < 0.5 {
                            continue;
                        }
                        gpu_pixel_at(nx, ny).0[2]
                    } else {
                        if software_depth[other] >= 1.0 {
                            continue;
                        }
                        reads.position.get(nx as u32, ny as u32)
                    };
                    let delta = Vec3::new(
                        anchor.x - position.x,
                        anchor.y - position.y,
                        anchor.z - position.z,
                    )
                    .length();
                    if delta < nearest.0 {
                        nearest = (delta, other);
                    }
                }
            }
            let here_depth = if missing { software_depth[index] } else { gpu_depth };
            let here_normal = if missing { software_normal } else { pixel[1] };
            let nearest_text = if nearest.1 == usize::MAX {
                "none within 2 px (a hole)".to_string()
            } else {
                let (nx, ny) = (nearest.1 % width, nearest.1 / width);
                let (neighbor_pixel, neighbor_gpu_depth) = gpu_pixel_at(nx, ny);
                let (neighbor_world, neighbor_normal, neighbor_depth) = if missing {
                    (neighbor_pixel[2], neighbor_pixel[1], neighbor_gpu_depth)
                } else {
                    (
                        reads.position.get(nx as u32, ny as u32),
                        reads.normal.get(nx as u32, ny as u32),
                        software_depth[nearest.1],
                    )
                };
                format!(
                    "({nx}, {ny}) at {:.5} m world={:?} normal={:?} depth {:.7} | |delta depth| {:.1} D24 steps | normal dot {:.3}",
                    nearest.0,
                    neighbor_world,
                    neighbor_normal,
                    neighbor_depth,
                    (here_depth - neighbor_depth).abs() * (1u32 << 24) as f32,
                    normal_dot(here_normal, neighbor_normal),
                )
            };
            println!(
                "  [{scene}] {} ({x}, {y}): software depth {:.7} world={:?} normal={:?} | gpu w {:.1} world={:?} normal={:?} depth-from-world {gpu_depth:.7} | nearest opposite-path px {nearest_text}",
                if missing { "missing on gpu" } else { "extra on gpu" },
                software_depth[index],
                software_world,
                software_normal,
                pixel[2].w,
                pixel[2],
                pixel[1],
            );
        };
        for &index in &missing_at {
            report(true, index);
        }
        for &index in &extra_at {
            report(false, index);
        }
    }
    {
        let s = software[max_at];
        let g = gpu_lighting[max_at];
        println!(
            "  [{scene}] max diff {max_diff:.4} at ({}, {}): software ({:.4},{:.4},{:.4}) gpu ({:.4},{:.4},{:.4})",
            max_at % width,
            max_at / width,
            s.x,
            s.y,
            s.z,
            g.x,
            g.y,
            g.z
        );
        let x = (max_at % width) as u32;
        let y = (max_at / width) as u32;
        {
            let frame = reference.deferred_frame();
            let reads = frame.gbuffer.read();
            println!(
                "  [{scene}] gbuffer software albedo={:?} normal={:?} world={:?} depth={:.4}",
                reads.albedo.get(x, y),
                reads.normal.get(x, y),
                reads.position.get(x, y),
                reads.depth.get(x, y)
            );
        }
        let gpu_gbuffer = gpu.read_gbuffer_pixel(x as i32, height as i32 - 1 - y as i32);
        println!(
            "  [{scene}] gbuffer gpu      albedo={:?} normal={:?} world={:?}",
            gpu_gbuffer[0], gpu_gbuffer[1], gpu_gbuffer[2]
        );
    }

    // Difference histogram split by surface interior vs depth edges.
    let frame = reference.deferred_frame();
    let gbuffer = frame.gbuffer.read();
    let mut probed: HashMap<usize, [Vec4; 3]> = HashMap::new();
    let classification = classify_parity(
        width,
        height,
        software,
        gpu_lighting,
        software_depth,
        &gbuffer.normal.pixels,
        excluded,
        |index| {
            let x = index % width;
            let y = index / width;
            let gpu_pixel = *probed
                .entry(index)
                .or_insert_with(|| gpu.read_gbuffer_pixel(x as i32, height as i32 - 1 - y as i32));
            SurfaceSample {
                software_normal: gbuffer.normal.pixels[index],
                gpu_normal: gpu_pixel[1],
                software_position: gbuffer.position.pixels[index],
                gpu_position: gpu_pixel[2],
            }
        },
    );
    let interior_mae = classification.interior_error / classification.interior_count.max(1) as f64;
    let edge_mae = classification.edge_error / classification.edge_count.max(1) as f64;
    println!(
        "  [{scene}] interior MAE {interior_mae:.4} ({} px) | edge MAE {edge_mae:.4} ({} px) | interior max diff {:.4} at ({}, {})",
        classification.interior_count,
        classification.edge_count,
        classification.max_interior_diff,
        classification.max_interior_at % width,
        classification.max_interior_at / width
    );
    println!(
        "  [{scene}] diff histogram: <0.02 {} | <0.05 {} | <0.1 {} | <0.2 {} | >=0.2 {}",
        classification.buckets[0],
        classification.buckets[1],
        classification.buckets[2],
        classification.buckets[3],
        classification.buckets[4]
    );
    println!(
        "  [{scene}] surface-identity excluded: {} px (corner: G-buffer normal dot < 0.9, positions agree)",
        classification.surface_excluded
    );
    if classification.max_interior_diff >= 0.1 {
        // Never relax the bound: report the offending pixel with both
        // surfaces so a real divergence stays diagnosable.
        let max_interior_at = classification.max_interior_at;
        let x = max_interior_at % width;
        let y = max_interior_at / width;
        let software_normal = gbuffer.normal.get(x as u32, y as u32);
        let software_depth = gbuffer.depth.get(x as u32, y as u32);
        let gpu_pixel = gpu.read_gbuffer_pixel(x as i32, (height - 1 - y) as i32);
        let gpu_normal = gpu_pixel[1];
        let gpu_world = gpu_pixel[2];
        let clip = *projection * (*view * Vec4::new(gpu_world.x, gpu_world.y, gpu_world.z, 1.0));
        let gpu_depth = if clip.w.abs() > f32::EPSILON {
            clip.z / clip.w * 0.5 + 0.5
        } else {
            f32::NAN
        };
        println!(
            "  [{scene}] interior max pixel ({x}, {y}): software normal={software_normal:?} depth={software_depth:.6} | gpu normal={gpu_normal:?} depth={gpu_depth:.6} (from world {gpu_world:?})"
        );
    }

    // Does the two paths' geometry even agree? Sample a grid and compare world positions.
    let (mut geometry_mismatched, mut geometry_sampled) = (0usize, 0usize);
    {
        let frame = reference.deferred_frame();
        let gbuffer = frame.gbuffer.read();
        for y in (8..height - 8).step_by(16) {
            for x in (8..width - 8).step_by(16) {
                let index = y * width + x;
                if gbuffer.depth.depth[index] >= 1.0 {
                    continue;
                }
                let gpu_pixel = match probed.get(&index) {
                    Some(pixel) => *pixel,
                    None => gpu.read_gbuffer_pixel(x as i32, height as i32 - 1 - y as i32),
                };
                if gpu_pixel[2].w < 0.5 {
                    continue;
                }
                geometry_sampled += 1;
                let software_position = gbuffer.position.pixels[index];
                let delta = Vec3::new(
                    software_position.x - gpu_pixel[2].x,
                    software_position.y - gpu_pixel[2].y,
                    software_position.z - gpu_pixel[2].z,
                )
                .length();
                if delta > 0.1 {
                    geometry_mismatched += 1;
                }
            }
        }
    }
    println!(
        "  [{scene}] geometry mismatch (sampled grid): {geometry_mismatched}/{geometry_sampled} pixels differ by >0.1 m"
    );

    ParityMetrics {
        scene,
        mae,
        p95,
        compared,
        software_occupied,
        gpu_occupied,
        missing_on_gpu,
        extra_on_gpu,
        software_alpha_mismatch,
        edge_mae,
        edge_count: classification.edge_count,
        interior_mae,
        interior_count: classification.interior_count,
        interior_max_diff: classification.max_interior_diff,
        interior_max_at: classification.max_interior_at,
        covered: classification.covered,
        surface_excluded: classification.surface_excluded,
        excluded_interior: classification.excluded_interior,
        temporally_excluded,
        bounds: ParityBounds::default(),
    }
}

/// Shadow map resolution every parity comparison fits for.
const PARITY_SHADOW_MAP_SIZE: u32 = 1024;

/// Directional cascades the shipped game loop renders (`SHADOW_CASCADE_COUNT`
/// in `prologue/src/render.rs`).
const PARITY_CASCADE_COUNT: u32 = 4;

/// Shadow pass for one parity comparison, at an explicit cascade count (CSM-4).
///
/// The count used to be the literal `1` in [`software_lighting`], so no scene
/// could fit the multi-cascade scheme: every scene compared a single software
/// map against the GPU's legacy single-map path, and the cascade pipeline the
/// game actually ships (`PARITY_CASCADE_COUNT` cascades,
/// [`GpuLighting::with_cascades`]) had no image-level parity check at all.
///
/// A parity scene is only meaningful when both sides fit the same scheme, so
/// the count is now a parameter of the scene rather than a default nobody
/// revisited. The legacy scenes pass `1` because `GpuLighting::new` renders one
/// map — that is what their reference image is, not an oversight.
fn parity_shadow_pass(cascade_count: u32) -> ShadowPass {
    ShadowPass::new(PARITY_SHADOW_MAP_SIZE, cascade_count)
}

/// Runs the software deferred passes for one frame and returns the lighting
/// buffer plus the depth buffer. `shadow` decides the cascade scheme the
/// software fit uses, so it must describe the same cascades handed to the GPU.
fn software_lighting(
    reference: &DeferredRenderer,
    shadow: &ShadowPass,
    use_ssao: bool,
) -> (Vec<Vec4>, Vec<f32>) {
    shadow.execute(reference);
    GeometryPass::new().execute(reference);
    let mut lighting_pass = LightingPass::new();
    lighting_pass.set_ssao(use_ssao);
    lighting_pass.execute(reference);
    let frame = reference.deferred_frame();
    let lighting = frame.lighting.read().pixels.clone();
    let depth = frame.gbuffer.read().depth.depth.clone();
    (lighting, depth)
}

/// Renders one scene in both paths and compares their lighting buffers.
#[allow(clippy::too_many_arguments)]
fn run_parity(
    scene: &'static str,
    gpu: &ow_render::gpu_deferred::GpuDeferred,
    reference: &DeferredRenderer,
    view: &Mat4,
    projection: &Mat4,
    objects: &[ow_render::gpu_deferred::GpuObject],
    lighting: &ow_render::gpu_deferred::GpuLighting,
    use_ssao: bool,
    shadow: &ShadowPass,
) -> ParityMetrics {
    gpu.render(objects, view, projection, lighting);
    gpu.finish();
    let (software, software_depth) = software_lighting(reference, shadow, use_ssao);
    let gpu_lighting = gpu.read_lighting();
    parity_metrics(
        scene,
        gpu,
        reference,
        view,
        projection,
        &gpu_lighting,
        &software,
        &software_depth,
    )
}

/// Applies the GPU lighting shader's fog formula to a software lighting
/// buffer. The software deferred path has no fog at all, so this is the
/// independent CPU reference the fog scene asserts against:
/// `mix(color, fog_color, 1 - exp(-density * distance))`.
fn apply_reference_fog(
    lighting: &[Vec4],
    positions: &[Vec4],
    eye: Vec3,
    density: f32,
    fog_color: Vec3,
) -> Vec<Vec4> {
    lighting
        .iter()
        .zip(positions.iter())
        .map(|(color, position)| {
            if color.w < 0.5 {
                return *color;
            }
            let distance = (position.xyz() - eye).length();
            let fog = (1.0 - (-density * distance).exp()).clamp(0.0, 1.0);
            Vec4::new(
                color.x + (fog_color.x - color.x) * fog,
                color.y + (fog_color.y - color.y) * fog,
                color.z + (fog_color.z - color.z) * fog,
                color.w,
            )
        })
        .collect()
}

/// Like [`run_parity`], but fogs the software lighting buffer on the CPU first.
#[allow(clippy::too_many_arguments)]
fn run_parity_with_reference_fog(
    scene: &'static str,
    gpu: &ow_render::gpu_deferred::GpuDeferred,
    reference: &DeferredRenderer,
    view: &Mat4,
    projection: &Mat4,
    objects: &[ow_render::gpu_deferred::GpuObject],
    lighting: &ow_render::gpu_deferred::GpuLighting,
    shadow: &ShadowPass,
) -> ParityMetrics {
    gpu.render(objects, view, projection, lighting);
    gpu.finish();
    let (software, software_depth) = software_lighting(reference, shadow, true);
    let positions = reference.deferred_frame().gbuffer.read().position.pixels.clone();
    let fogged_reference = apply_reference_fog(
        &software,
        &positions,
        lighting.eye,
        lighting.fog_density,
        lighting.fog_color,
    );
    let gpu_lighting = gpu.read_lighting();
    parity_metrics(
        scene,
        gpu,
        reference,
        view,
        projection,
        &gpu_lighting,
        &fogged_reference,
        &software_depth,
    )
}

// ---------------------------------------------------------------------------
// Focused parity scenes
// ---------------------------------------------------------------------------

/// Uploads a 1x1 RGBA8 texture for the GPU material slots.
///
/// # Safety
/// Requires a current OpenGL context.
unsafe fn parity_texture(texel: [u8; 4]) -> u32 {
    let mut texture = 0u32;
    gl::glGenTextures(1, &mut texture);
    gl::glBindTexture(GL_TEXTURE_2D, texture);
    gl::glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
    gl::glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
    gl::glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT as i32);
    gl::glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT as i32);
    gl::glTexImage2D(
        GL_TEXTURE_2D,
        0,
        GL_RGBA8,
        1,
        1,
        0,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        texel.as_ptr() as *const _,
    );
    texture
}

fn bench_cube_buffers() -> (Vec<Vertex>, Vec<u32>) {
    let mesh = bench_cube_mesh();
    (mesh.vertex_buffer.vertices, mesh.index_buffer.indices)
}

/// Camera-facing quad with a full tangent frame and UVs, for texture-map parity.
fn bench_plane_mesh(half: f32) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::with_capacity(4);
    for (x, y, u, v) in [
        (-half, -half, 0.0, 0.0),
        (half, -half, 1.0, 0.0),
        (half, half, 1.0, 1.0),
        (-half, half, 0.0, 1.0),
    ] {
        let mut vertex = Vertex::new(Vec3::new(x, y, 0.0))
            .with_normal(Vec3::FORWARD)
            .with_uv(Vec2::new(u, v));
        vertex.tangent = Vec3::RIGHT;
        vertex.bitangent = Vec3::UP;
        vertices.push(vertex);
    }
    (vertices, vec![0, 1, 2, 0, 2, 3])
}

/// Unit UV sphere with smooth normals, used to expose normal transforms.
fn bench_uv_sphere(rings: u32, segments: u32) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    for ring in 0..=rings {
        let v = ring as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        let (sin_theta, cos_theta) = theta.sin_cos();
        for segment in 0..=segments {
            let u = segment as f32 / segments as f32;
            let phi = u * std::f32::consts::TAU;
            let (sin_phi, cos_phi) = phi.sin_cos();
            let normal = Vec3::new(sin_theta * cos_phi, cos_theta, sin_theta * sin_phi);
            let mut vertex = Vertex::new(normal)
                .with_normal(normal)
                .with_uv(Vec2::new(u, v));
            vertex.tangent = Vec3::new(-sin_phi, 0.0, cos_phi);
            vertex.bitangent = normal.cross(vertex.tangent);
            vertices.push(vertex);
        }
    }
    let stride = segments + 1;
    let mut indices = Vec::new();
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * stride + segment;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    (vertices, indices)
}

/// Scene 1: textured material with a normal map.
///
/// The GPU samples an sRGB albedo map (decoded with `pow 2.2`) and a
/// tangent-space normal map through the TBN basis. The software shader has no
/// texture path, so its equivalent inputs are the detail-albedo and
/// wrinkle-normal material properties; both paths are fed the same texel
/// values, which asserts the GPU decode/TBN math against the software
/// implementation instead of skipping the feature.
fn parity_scene_textured_normal_map(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 0.0, 6.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let (plane_vertices, plane_indices) = bench_plane_mesh(4.0);

    // sRGB albedo texel and the linear value the GPU shader decodes it to.
    let albedo_srgb = [128u8, 153, 179, 255];
    let srgb_to_linear = |byte: u8| (byte as f32 / 255.0).powf(2.2);
    let albedo_linear = Vec3::new(
        srgb_to_linear(albedo_srgb[0]),
        srgb_to_linear(albedo_srgb[1]),
        srgb_to_linear(albedo_srgb[2]),
    );

    // Tangent-space normal, quantized to 8 bits so the software property and
    // the GPU texture decode exactly the same vector.
    let encode_normal = |value: f32| ((value * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
    let decode_normal = |byte: u8| byte as f32 / 255.0 * 2.0 - 1.0;
    let normal_texel = [encode_normal(0.25), encode_normal(-0.15), encode_normal(0.9), 255];
    let normal_tangent = Vec3::new(
        decode_normal(normal_texel[0]),
        decode_normal(normal_texel[1]),
        decode_normal(normal_texel[2]),
    );

    let albedo_texture = unsafe { parity_texture(albedo_srgb) };
    let normal_texture = unsafe { parity_texture(normal_texel) };
    let objects = [GpuObject {
        vertices: &plane_vertices,
        indices: &plane_indices,
        model: Mat4::identity(),
        material: GpuMaterial {
            albedo: albedo_texture,
            normal: normal_texture,
            ..GpuMaterial::flat(0.5, 0.0)
        },
        bones: None,
        bone_count: 0,
    }];
    let lighting = GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO);

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("textured")
            .with_vertices(plane_vertices.clone())
            .with_indices(plane_indices.clone()),
    );
    let mut material = DeferredMaterial::new("textured")
        .with_base_color(Vec4::ONE)
        .with_roughness(0.5)
        .with_metallic(0.0);
    material.set_property(
        ow_render::deferred::DETAIL_ALBEDO_PROPERTY,
        MaterialProperty::Vec4(Vec4::new(
            albedo_linear.x,
            albedo_linear.y,
            albedo_linear.z,
            1.0,
        )),
    );
    material.set_property(
        ow_render::deferred::WRINKLE_NORMAL_PROPERTY,
        MaterialProperty::Vec3(normal_tangent),
    );
    material.set_property(
        ow_render::deferred::WRINKLE_STRENGTH_PROPERTY,
        MaterialProperty::Float(1.0),
    );
    let material_id = reference.register_material(material);
    reference.add_object(RenderObject::new(mesh_id, Mat4::identity()).with_material(material_id));
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(true),
    );

    let metrics = run_parity(
        "textured + normal map",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &lighting,
        true,
        // Single map on both sides: `GpuLighting::new` renders one map here.
        &parity_shadow_pass(1),
    );
    unsafe {
        gl::glDeleteTextures(1, &albedo_texture);
        gl::glDeleteTextures(1, &normal_texture);
    }
    vec![metrics]
}

/// Scene 2: non-uniform scale on a rotated object.
///
/// A smooth-normal sphere under an anisotropic scale is the case where the
/// model matrix and the inverse-transpose disagree on normal direction, so a
/// path that transforms normals with the model matrix shows up immediately.
fn parity_scene_non_uniform_scale(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 1.5, 8.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.5, -1.0, -0.4).normalize();
    let (sphere_vertices, sphere_indices) = bench_uv_sphere(24, 32);
    let model = Mat4::rotation_y(0.7)
        .rotate(Quat::from_axis_angle(Vec3::RIGHT, 0.4))
        .scale(Vec3::new(2.5, 1.6, 2.0));

    let objects = [GpuObject {
        vertices: &sphere_vertices,
        indices: &sphere_indices,
        model,
        material: GpuMaterial::flat(0.45, 0.1),
        bones: None,
        bone_count: 0,
    }];
    let lighting = GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO);

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("sphere")
            .with_vertices(sphere_vertices.clone())
            .with_indices(sphere_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("sphere")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.45)
            .with_metallic(0.1),
    );
    reference.add_object(RenderObject::new(mesh_id, model).with_material(material_id));
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(true),
    );

    vec![run_parity(
        "non-uniform scale",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &lighting,
        true,
        &parity_shadow_pass(1),
    )]
}

/// Scene 3: concave corner for SSAO.
///
/// Three boxes form an inside corner, where both ambient-occlusion
/// implementations (GPU ring taps vs software ring taps on the position
/// buffer) accumulate real occlusion instead of returning 1.0 on flat faces.
fn parity_scene_concave_ssao(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(4.0, 3.0, 6.0);
    let target = Vec3::new(-0.5, -0.5, -0.5);
    let view = Mat4::look_at(eye, target, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(0.3, -1.0, 0.2).normalize();
    let (cube_vertices, cube_indices) = bench_cube_buffers();
    let transforms = [
        Mat4::identity()
            .translate(Vec3::new(0.0, -2.0, 0.0))
            .scale(Vec3::new(6.0, 0.5, 6.0)),
        Mat4::identity()
            .translate(Vec3::new(0.0, 0.5, -3.0))
            .scale(Vec3::new(6.0, 2.0, 0.5)),
        Mat4::identity()
            .translate(Vec3::new(-3.0, 0.5, 0.0))
            .scale(Vec3::new(0.5, 2.0, 6.0)),
        Mat4::identity()
            .translate(Vec3::new(1.5, -1.0, 1.5))
            .scale(Vec3::splat(0.5)),
    ];

    let objects: Vec<GpuObject> = transforms
        .iter()
        .map(|transform| GpuObject {
            vertices: &cube_vertices,
            indices: &cube_indices,
            model: *transform,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .collect();

    let point_lights = [GpuPointLight {
        position: Vec3::new(2.0, 2.0, 3.0),
        color: Vec3::new(1.0, 0.9, 0.8),
        intensity: 1.2,
        radius: 12.0,
        cast_shadows: false,
    }];
    let lighting = GpuLighting {
        point_lights: &point_lights,
        ..GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO)
    };

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("corner")
            .with_vertices(cube_vertices.clone())
            .with_indices(cube_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("corner")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5),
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
    reference.add_light(
        DeferredLight::new("point", DeferredLightType::Point)
            .with_position(point_lights[0].position)
            .with_color(point_lights[0].color)
            .with_intensity(point_lights[0].intensity)
            .with_range(point_lights[0].radius)
            .with_shadows(false),
    );

    // The corner must actually exercise AO: if both paths returned 1.0 the
    // scene would trivially agree like the flat cube grid does.
    let (with_ao, _) = software_lighting(&reference, &parity_shadow_pass(1), true);
    let (without_ao, _) = software_lighting(&reference, &parity_shadow_pass(1), false);
    let (mut ao_mean, mut ao_max) = (0.0f32, 0.0f32);
    for (a, b) in with_ao.iter().zip(without_ao.iter()) {
        let delta = ((a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()) / 3.0;
        ao_mean += delta;
        ao_max = ao_max.max(delta);
    }
    let ao_mean = ao_mean / with_ao.len().max(1) as f32;
    println!(
        "  [concave SSAO corner] software SSAO darkening: mean {ao_mean:.4} | max {ao_max:.4}"
    );
    assert!(
        ao_max > 0.01,
        "SSAO scene does not actually exercise ambient occlusion (max delta {ao_max:.4})"
    );

    vec![run_parity(
        "concave SSAO corner",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &lighting,
        true,
        &parity_shadow_pass(1),
    )]
}

/// Scene 4: second casting spot/point light with a non-casting first light.
///
/// Both paths keep a single shadow map per light type, so the owner must be
/// the first *casting* light (index 1 here). A path that samples index 0
/// regardless of `cast_shadows` produces visibly different shadows.
fn parity_scene_second_casting_light(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 6.0, 10.0);
    let target = Vec3::ZERO;
    let view = Mat4::look_at(eye, target, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.3, -1.0, -0.2).normalize();
    let (cube_vertices, cube_indices) = bench_cube_buffers();
    let transforms = [
        Mat4::identity()
            .translate(Vec3::new(0.0, -1.5, 0.0))
            .scale(Vec3::new(10.0, 0.3, 10.0)),
        Mat4::identity()
            .translate(Vec3::new(1.5, 0.3, 1.5))
            .scale(Vec3::new(0.8, 1.2, 0.8)),
        Mat4::identity()
            .translate(Vec3::new(-1.2, 0.0, -1.0))
            .scale(Vec3::new(0.6, 1.0, 0.6)),
    ];

    let point_lights = [
        // First point light does not cast: the second must own the cube map.
        GpuPointLight {
            position: Vec3::new(-4.0, 3.5, -2.0),
            color: Vec3::new(1.0, 0.4, 0.2),
            intensity: 2.0,
            radius: 12.0,
            cast_shadows: false,
        },
        GpuPointLight {
            position: Vec3::new(3.0, 4.5, 3.0),
            color: Vec3::new(0.2, 0.5, 1.0),
            intensity: 2.5,
            radius: 12.0,
            cast_shadows: true,
        },
    ];
    let spot_lights = [
        GpuSpotLight {
            position: Vec3::new(0.0, 7.0, 2.0),
            direction: Vec3::new(0.0, -1.0, 0.0),
            color: Vec3::new(1.0, 0.5, 0.2),
            intensity: 2.0,
            radius: 14.0,
            inner_cone_cosine: 18f32.to_radians().cos(),
            outer_cone_cosine: 30f32.to_radians().cos(),
        },
        GpuSpotLight {
            position: Vec3::new(-6.0, 6.0, 3.0),
            direction: (target - Vec3::new(-6.0, 6.0, 3.0)).normalize(),
            color: Vec3::new(0.3, 0.8, 1.0),
            intensity: 2.5,
            radius: 16.0,
            inner_cone_cosine: 16f32.to_radians().cos(),
            outer_cone_cosine: 28f32.to_radians().cos(),
        },
    ];
    // First spot does not cast either; only index 1 owns the spot map.
    let spot_casters = [false, true];
    // The first point/spot light does not cast, so index 1 must own each map.
    assert_eq!(
        ow_render::gpu_deferred::point_shadow_light_index(&point_lights),
        Some(1),
        "first casting point light should own the cube shadow map"
    );
    assert_eq!(
        ow_render::gpu_deferred::spot_shadow_light_index(&spot_lights, &spot_casters),
        Some(1),
        "first casting spot light should own the spot shadow map"
    );
    println!(
        "  [second casting light] shadow owners in the submitted arrays: point 1, spot 1 \
         (index 0 has cast_shadows=false; the shader slots follow the nearest-first order, \
         so they are not these indices)"
    );
    let lighting = GpuLighting {
        point_lights: &point_lights,
        spot_lights: &spot_lights,
        spot_shadow_casters: &spot_casters,
        ..GpuLighting::new(light_dir, Vec3::new(0.9, 0.9, 1.0), eye, Vec3::ZERO)
    };

    let objects: Vec<GpuObject> = transforms
        .iter()
        .map(|transform| GpuObject {
            vertices: &cube_vertices,
            indices: &cube_indices,
            model: *transform,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .collect();

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("occluders")
            .with_vertices(cube_vertices.clone())
            .with_indices(cube_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("occluders")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5),
    );
    for transform in &transforms {
        reference.add_object(RenderObject::new(mesh_id, *transform).with_material(material_id));
    }
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::new(0.9, 0.9, 1.0))
            .with_intensity(1.0)
            .with_shadows(true),
    );
    for light in &point_lights {
        reference.add_light(
            DeferredLight::new("point", DeferredLightType::Point)
                .with_position(light.position)
                .with_color(light.color)
                .with_intensity(light.intensity)
                .with_range(light.radius)
                .with_shadows(light.cast_shadows),
        );
    }
    reference.add_light(
        DeferredLight::new("spot", DeferredLightType::Spot)
            .with_position(spot_lights[0].position)
            .with_direction(spot_lights[0].direction)
            .with_color(spot_lights[0].color)
            .with_intensity(spot_lights[0].intensity)
            .with_range(spot_lights[0].radius)
            .with_cone_angles(18.0, 30.0)
            .with_shadows(false),
    );
    reference.add_light(
        DeferredLight::new("spot", DeferredLightType::Spot)
            .with_position(spot_lights[1].position)
            .with_direction(spot_lights[1].direction)
            .with_color(spot_lights[1].color)
            .with_intensity(spot_lights[1].intensity)
            .with_range(spot_lights[1].radius)
            .with_cone_angles(16.0, 28.0)
            .with_shadows(true),
    );

    vec![run_parity(
        "second casting light",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &lighting,
        true,
        &parity_shadow_pass(1),
    )]
}

/// Scene 5: fog density > 0.
///
/// The GPU lighting shader applies distance fog and the software lighting
/// pass has the matching [`ow_render::deferred::FogSettings`] path, so the
/// reference is given the same density/colour and the direct comparison is
/// asserted. An independent CPU application of the shader's fog formula to
/// the software lighting buffer is kept as a second, formula-level check.
fn parity_scene_fog(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    const FOG_DENSITY: f32 = 0.006;
    let fog_color = Vec3::new(0.76, 0.80, 0.88);
    let eye = Vec3::new(0.0, 2.0, 6.0);
    let target = Vec3::new(0.0, 0.0, -20.0);
    let view = Mat4::look_at(eye, target, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let (cube_vertices, cube_indices) = bench_cube_buffers();

    let mut transforms = Vec::new();
    for i in 0..12 {
        let z = 2.0 - i as f32 * 5.0;
        let x = if i % 2 == 0 { -2.5 } else { 2.5 };
        transforms.push(
            Mat4::identity()
                .translate(Vec3::new(x, -0.5, z))
                .scale(Vec3::splat(0.6)),
        );
    }
    // Long floor and a far wall so fog accumulates over the full corridor.
    transforms.push(
        Mat4::identity()
            .translate(Vec3::new(0.0, -2.0, -20.0))
            .scale(Vec3::new(6.0, 0.5, 26.0)),
    );
    transforms.push(
        Mat4::identity()
            .translate(Vec3::new(0.0, 0.0, -26.0))
            .scale(Vec3::new(6.0, 3.0, 0.5)),
    );

    let objects: Vec<GpuObject> = transforms
        .iter()
        .map(|transform| GpuObject {
            vertices: &cube_vertices,
            indices: &cube_indices,
            model: *transform,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .collect();

    let point_lights = [GpuPointLight {
        position: Vec3::new(0.0, 4.0, 0.0),
        color: Vec3::new(1.0, 0.9, 0.8),
        intensity: 1.5,
        radius: 20.0,
        cast_shadows: false,
    }];
    let clear = GpuLighting {
        point_lights: &point_lights,
        ..GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO)
    };
    let fogged = GpuLighting {
        point_lights: &point_lights,
        fog_density: FOG_DENSITY,
        fog_color,
        ..GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO)
    };

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("fog")
            .with_vertices(cube_vertices.clone())
            .with_indices(cube_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("fog")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5),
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
    reference.add_light(
        DeferredLight::new("point", DeferredLightType::Point)
            .with_position(point_lights[0].position)
            .with_color(point_lights[0].color)
            .with_intensity(point_lights[0].intensity)
            .with_range(point_lights[0].radius)
            .with_shadows(false),
    );

    let control = run_parity(
        "fog control (density 0)",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &clear,
        true,
        &parity_shadow_pass(1),
    );
    // Same fog on both sides: the software lighting pass reads FogSettings,
    // so the direct comparison now measures the two implementations instead
    // of the presence of fog.
    reference.deferred_frame().set_fog(FOG_DENSITY, fog_color);
    let direct = run_parity(
        "fog (density 0.006, software fog)",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &fogged,
        true,
        &parity_shadow_pass(1),
    );
    reference.deferred_frame().clear_fog();
    let scoped = run_parity_with_reference_fog(
        "fog (density 0.006, CPU fog reference)",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &fogged,
        &parity_shadow_pass(1),
    );
    vec![control, direct, scoped]
}

/// Scene 6: skinned geometry.
///
/// The GPU G-buffer skins vertices through `GpuObject::bones`; the software
/// reference skins through [`ow_render::deferred::SkinnedObject`]. Both get
/// the same two-bone palette and per-face weights that sum to exactly one in
/// f32 (0.75/0.25, 0.5/0.5, 1.0), so the GPU's raw weighted sum and the
/// software's renormalised one are the same arithmetic. Weights are constant
/// per cube face, so the normal is constant across every triangle and the two
/// normalisation orders (per vertex on the CPU, per fragment on the GPU)
/// agree exactly.
fn parity_scene_skinned(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 2.5, 9.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.5, -1.0, -0.4).normalize();
    let (mut vertices, indices) = bench_cube_buffers();

    // Two-bone bend: bone 0 is the bind pose, bone 1 rotates and lifts.
    let palette = [
        Mat4::IDENTITY,
        Mat4::translation(Vec3::new(0.9, 0.4, 0.0)) * Mat4::rotation_z(0.7),
    ];
    // `bench_cube_mesh` emits four vertices per face in the order
    // (-z, +z, -x, +x, -y, +y): one blend per face keeps the weights constant
    // inside every triangle.
    let face_weights = [0.5f32, 0.25, 0.75, 0.25, 0.0, 0.5];
    for (index, vertex) in vertices.iter_mut().enumerate() {
        let weight = face_weights[(index / 4).min(face_weights.len() - 1)];
        vertex.bone_weights = Vec4::new(1.0 - weight, weight, 0.0, 0.0);
        vertex.bone_indices = [0, 1, 0, 0];
    }
    let model = Mat4::identity().scale(Vec3::splat(2.2));

    let objects = [GpuObject {
        vertices: &vertices,
        indices: &indices,
        model,
        material: GpuMaterial::flat(0.5, 0.0),
        bones: Some(&palette),
        bone_count: palette.len() as u32,
    }];
    let lighting = GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO);

    let reference = parity_reference(eye, view, projection);
    reference.deferred_frame().submit_skinned(
        ow_render::deferred::SkinnedObject::new(
            DeferredMesh::new("skinned")
                .with_vertices(vertices.clone())
                .with_indices(indices.clone()),
            model,
        )
        .with_material(
            DeferredMaterial::new("skinned")
                .with_base_color(Vec4::ONE)
                .with_roughness(0.5),
        )
        .with_bone_palette(palette.to_vec()),
    );
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(true),
    );

    vec![run_parity(
        "skinned geometry",
        gpu,
        &reference,
        &view,
        &projection,
        &objects,
        &lighting,
        true,
        &parity_shadow_pass(1),
    )]
}

/// Pins the software deferred skinning against the animation crate's LBS
/// reference: for a known skeleton and pose the skinned vertices agree within
/// 1e-6.
///
/// The deferred path sums the bone matrices first and applies the sum once
/// (like the GPU shader), while the reference sums the per-bone vertex
/// results; the two orders differ only in f32 rounding.
#[test]
fn software_skinning_matches_the_animation_reference() {
    use ow_animation::skinning::{apply_skinning, BoneWeight, Skin, VertexInfluences};

    let palette = [
        Mat4::IDENTITY,
        Mat4::translation(Vec3::new(1.5, -0.5, 0.25)) * Mat4::rotation_y(0.6),
        Mat4::rotation_z(-0.8) * Mat4::scaling(Vec3::new(1.0, 2.0, 0.5)),
        Mat4::translation(Vec3::new(-0.75, 2.0, 1.0)) * Mat4::rotation_x(0.35),
    ];
    let influence_sets: [&[(u16, f32)]; 4] = [
        &[(0, 0.5), (1, 0.25), (2, 0.25)],
        &[(1, 1.0)],
        &[(2, 0.4), (3, 0.6)],
        &[(0, 0.125), (3, 0.375), (1, 0.5)],
    ];
    let base_positions = [
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(1.0, -2.0, 0.5),
        Vec3::new(-3.0, 1.5, 2.0),
        Vec3::new(0.25, 0.75, -1.0),
    ];
    let base_normals = [
        Vec3::UP,
        Vec3::RIGHT,
        Vec3::new(0.3, -0.4, 0.5).normalize(),
        Vec3::FORWARD,
    ];

    let mut skin = Skin::new(Vec::with_capacity(influence_sets.len()));
    let mut vertices = Vec::with_capacity(influence_sets.len());
    for (index, entries) in influence_sets.iter().enumerate() {
        let mut influences = VertexInfluences::default();
        for (slot, (bone, weight)) in entries.iter().enumerate() {
            influences.weights[slot] = BoneWeight {
                bone_index: *bone,
                weight: *weight,
            };
        }
        let mut vertex = Vertex::new(base_positions[index]).with_normal(base_normals[index]);
        for (slot, influence) in influences.weights.iter().enumerate() {
            vertex.bone_indices[slot] = influence.bone_index as u32;
        }
        vertex.bone_weights = Vec4::new(
            influences.weights[0].weight,
            influences.weights[1].weight,
            influences.weights[2].weight,
            influences.weights[3].weight,
        );
        vertices.push(vertex);
        skin.influences.push(influences);
    }

    let (expected_positions, expected_normals) =
        apply_skinning(&skin, &base_positions, &base_normals, &palette);
    for (index, vertex) in vertices.iter().enumerate() {
        let skinned = ow_render::deferred::skin_vertex(vertex, &palette);
        let position_error = (skinned.position - expected_positions[index]).length();
        let normal_error = (skinned.normal - expected_normals[index]).length();
        assert!(
            position_error <= 1.0e-6,
            "vertex {index}: position {:?} vs reference {:?} (error {position_error})",
            skinned.position,
            expected_positions[index]
        );
        assert!(
            normal_error <= 1.0e-6,
            "vertex {index}: normal {:?} vs reference {:?} (error {normal_error})",
            skinned.normal,
            expected_normals[index]
        );
    }
}

/// Scene 7: the multi-cascade directional shadow scheme the game ships (CSM-4).
///
/// Every scene above fits one directional map on both paths, because
/// `GpuLighting::new` leaves `cascades` empty and the GPU then renders a single
/// map. That leaves the pipeline the game loop actually runs — four cascades at
/// 1024, `SHADOW_CASCADE_COUNT` in `prologue/src/render.rs` — with no
/// image-level parity coverage at all. This scene fits the shipped count on
/// both sides: the software frame through `ShadowPass::execute`, the GPU through
/// [`GpuCascade::from_shadow_pass`] plus [`GpuLighting::with_cascades`], from the
/// same camera range and light, and asserts the same parity checks as the
/// single-map scenes.
///
/// It also lights the same scene from a single 1024 map and requires that
/// control to diverge from the cascade image. Without that assertion the scene
/// could pass on a layout where every cascade looks alike and never exercise
/// the cascade selection it exists to cover.
fn parity_scene_cascaded_shadows(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 5.0, 14.0);
    let target = Vec3::new(0.0, 0.0, -20.0);
    let view = Mat4::look_at(eye, target, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let (cube_vertices, cube_indices) = bench_cube_buffers();

    // Ground plus one occluder per cascade depth band. The shipped 0.1..200
    // four-way practical split puts its boundaries near 13/28/60, so these
    // casters sit at view depths around 10, 20, 34 and 66: each cascade owns
    // casters the others do not, and which map a receiver samples is decided
    // by its distance alone. The ground stops short of the camera plane
    // (z = +10, the eye is at z = 14) so neither path has to clip a primitive
    // through the near plane, which the software rasterizer does not do.
    let transforms = [
        Mat4::identity()
            .translate(Vec3::new(0.0, -1.5, -25.0))
            .scale(Vec3::new(30.0, 0.3, 35.0)),
        Mat4::identity()
            .translate(Vec3::new(0.0, 0.4, 4.0))
            .scale(Vec3::new(0.7, 1.9, 0.7)),
        Mat4::identity()
            .translate(Vec3::new(-1.8, 0.4, -6.0))
            .scale(Vec3::new(0.7, 1.9, 0.7)),
        Mat4::identity()
            .translate(Vec3::new(1.9, 0.4, -20.0))
            .scale(Vec3::new(0.9, 1.9, 0.9)),
        Mat4::identity()
            .translate(Vec3::new(-2.1, 0.4, -52.0))
            .scale(Vec3::new(1.2, 1.9, 1.2)),
    ];

    let objects: Vec<GpuObject> = transforms
        .iter()
        .map(|transform| GpuObject {
            vertices: &cube_vertices,
            indices: &cube_indices,
            model: *transform,
            material: GpuMaterial::flat(0.5, 0.0),
            bones: None,
            bone_count: 0,
        })
        .collect();

    let reference = parity_reference(eye, view, projection);
    let mesh_id = reference.register_mesh(
        DeferredMesh::new("cascade casters")
            .with_vertices(cube_vertices.clone())
            .with_indices(cube_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("cascade casters")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5),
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

    // Fit the shipped scheme exactly as the software frame will fit it: same
    // view, fov, aspect and range. The same pass object is then executed by
    // `software_lighting` and uploaded to the GPU, so the two paths cannot end
    // up comparing different fits (`execute_renders_the_same_perspective_
    // cascades_the_pass_fits` pins that property in the crate's own suite).
    let camera = reference
        .get_camera(0)
        .expect("the parity reference always registers one camera");
    let mut cascaded = ShadowPass::new(PARITY_SHADOW_MAP_SIZE, PARITY_CASCADE_COUNT);
    cascaded.update_cascades(
        &camera.view_matrix,
        camera.fov_y,
        camera.viewport.aspect_ratio(),
        camera.near,
        camera.far,
        light_dir,
    );
    let gpu_cascades = GpuCascade::from_shadow_pass(&cascaded);
    assert_eq!(
        gpu_cascades.len(),
        PARITY_CASCADE_COUNT as usize,
        "the GPU must receive every fitted cascade"
    );
    assert!(
        gpu_cascades[0].split_far < gpu_cascades[gpu_cascades.len() - 1].split_far,
        "a multi-cascade scheme must fit more than one depth range: {gpu_cascades:?}"
    );
    let lighting =
        GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO).with_cascades(&gpu_cascades);

    gpu.render(&objects, &view, &projection, &lighting);
    gpu.finish();
    let gpu_lighting = gpu.read_lighting();
    let (software, software_depth) = software_lighting(&reference, &cascaded, true);
    let cascaded_metrics = parity_metrics(
        "cascaded shadows (4 cascades)",
        gpu,
        &reference,
        &view,
        &projection,
        &gpu_lighting,
        &software,
        &software_depth,
    );

    // The software image must have been lit from the scheme the GPU was handed,
    // otherwise the comparison above measures two different shadow schemes.
    let software_cascades = reference.deferred_frame().cascades();
    assert_eq!(
        software_cascades.len(),
        gpu_cascades.len(),
        "the software frame fitted {} cascades, the GPU got {}",
        software_cascades.len(),
        gpu_cascades.len()
    );
    for (software_cascade, gpu_cascade) in software_cascades.iter().zip(&gpu_cascades) {
        assert!(
            (software_cascade.split_far - gpu_cascade.split_far).abs() <= 1.0e-4,
            "cascade {} split diverges: software {} vs GPU {}",
            software_cascade.index,
            software_cascade.split_far,
            gpu_cascade.split_far
        );
        let delta = software_cascade
            .view_projection
            .m
            .iter()
            .zip(gpu_cascade.view_projection.m.iter())
            .map(|(software, gpu)| (software - gpu).abs())
            .fold(0.0f32, f32::max);
        assert!(
            delta <= 1.0e-4,
            "cascade {} view-projection diverges between the software frame and the GPU upload \
             (max element delta {delta})",
            software_cascade.index
        );
    }

    // Control: the same scene lit from a single 1024 map over the same range.
    // It must disagree with the cascade image, which is what proves this scene
    // depends on cascade selection and is not a layout that any number of maps
    // would light identically.
    let single = ShadowPass::new(PARITY_SHADOW_MAP_SIZE, 1);
    let (single_software, single_depth) = software_lighting(&reference, &single, true);
    // The software half must actually change with the cascade count; otherwise
    // the parity check above would be comparing the two paths on the single-map
    // image no matter what `GpuLighting::with_cascades` submitted.
    let changed = software
        .iter()
        .zip(&single_software)
        .filter(|(cascaded, single)| {
            (cascaded.x - single.x).abs().max((cascaded.y - single.y).abs())
                .max((cascaded.z - single.z).abs())
                > 0.02
        })
        .count();
    assert!(
        changed > 500,
        "the 4-cascade software image is nearly identical to the single-map one \
         ({changed} pixels differ by more than 0.02), so this scene does not \
         exercise cascade selection"
    );
    println!(
        "  [cascaded shadows] software cascade count: {} | pixels differing from the single-map \
         render: {changed}",
        software_cascades.len()
    );
    let control = parity_metrics(
        "cascaded shadows (control: 1 map)",
        gpu,
        &reference,
        &view,
        &projection,
        &gpu_lighting,
        &single_software,
        &single_depth,
    );
    assert!(
        !control.failures().is_empty(),
        "the single-map control matches the 4-cascade image, so this scene never exercises \
         cascade selection"
    );
    println!(
        "  [cascaded shadows] single-map control diverged as required: the scene is \
         cascade-sensitive"
    );

    vec![cascaded_metrics]
}

/// Checkerboard quad in the xy plane: `cells` x `cells` alternating
/// vertex-coloured squares. The high-frequency albedo is the same idea the
/// object-motion pin uses: a wrong history texel cannot average into a flat
/// surface, so an accepted or rejected sample is visible in the resolved image.
fn parity_checker_quad(cells: u32, extent: f32) -> (Vec<Vertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for row in 0..cells {
        for column in 0..cells {
            let x0 = -extent + 2.0 * extent * column as f32 / cells as f32;
            let x1 = -extent + 2.0 * extent * (column + 1) as f32 / cells as f32;
            let y0 = -extent + 2.0 * extent * row as f32 / cells as f32;
            let y1 = -extent + 2.0 * extent * (row + 1) as f32 / cells as f32;
            let shade = if (row + column) % 2 == 0 { 1.0 } else { 0.0 };
            let color = Vec4::new(shade, shade * 0.4, 1.0 - shade, 1.0);
            let base = vertices.len() as u32;
            for (x, y) in [(x0, y0), (x0, y1), (x1, y1), (x1, y0)] {
                vertices.push(
                    Vertex::new(Vec3::new(x, y, 0.0))
                        .with_normal(Vec3::FORWARD)
                        .with_color(color),
                );
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    (vertices, indices)
}

/// The motion-vector rule before the clip-volume fix (`motion_vector_between`
/// as of `a31afbb^`): only the sign of `w` is tested, so under an
/// orthographic projection (constant `w = 1`) a point behind the camera still
/// yields a vector with a mirrored UV. Kept as the scene's mutation control.
fn legacy_motion_vector_between(
    prev_view_projection: &Mat4,
    current_view_projection: &Mat4,
    previous_world: Vec3,
    current_world: Vec3,
    resolution: Vec2,
) -> Option<(Vec2, f32)> {
    let previous =
        *prev_view_projection * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
    let current =
        *current_view_projection * Vec4::new(current_world.x, current_world.y, current_world.z, 1.0);
    if previous.w <= 1.0e-5 || current.w <= 1.0e-5 {
        return None;
    }
    let prev_ndc = Vec2::new(previous.x / previous.w, previous.y / previous.w);
    let current_ndc = Vec2::new(current.x / current.w, current.y / current.w);
    Some((
        Vec2::new(
            (prev_ndc.x - current_ndc.x) * 0.5 * resolution.x,
            (prev_ndc.y - current_ndc.y) * 0.5 * resolution.y,
        ),
        previous.w,
    ))
}

/// The resolve's history acceptance before the ortho-aware clip test
/// (`8d94c2f`): a bare `clip.w > 0.0` gate and depth agreements expressed on
/// `clip.w`, which is a constant 1 under an orthographic projection, so the
/// object branch accepts any valid surface the vector names.
fn legacy_motion_history_accepts(
    prev_view_projection: &Mat4,
    current: Vec3,
    previous: Option<Vec3>,
    motion_w: f32,
    prev_uv: Vec2,
    inv_resolution: Vec2,
) -> bool {
    if !(0.0..=1.0).contains(&prev_uv.x) || !(0.0..=1.0).contains(&prev_uv.y) {
        return false;
    }
    let clip = *prev_view_projection * Vec4::new(current.x, current.y, current.z, 1.0);
    if clip.w <= 0.0 {
        return false;
    }
    let Some(previous) = previous else {
        return false;
    };
    let previous_clip = *prev_view_projection * Vec4::new(previous.x, previous.y, previous.z, 1.0);
    let expected = Vec2::new(clip.x / clip.w * 0.5 + 0.5, clip.y / clip.w * 0.5 + 0.5);
    let velocity_error_px = Vec2::new(
        (prev_uv.x - expected.x) / inv_resolution.x,
        (prev_uv.y - expected.y) / inv_resolution.y,
    )
    .length();
    if velocity_error_px <= 1.0 {
        let tolerance = 0.05f32.max(0.02 * clip.w);
        (motion_w - clip.w).abs() <= tolerance && (previous - current).length() <= tolerance
    } else {
        let tolerance = 0.05f32.max(0.02 * previous_clip.w.abs());
        previous_clip.w > 0.0 && (motion_w - previous_clip.w).abs() <= tolerance
    }
}

/// The ortho scene's view volume: 16 x 12 world units (matching the 640x480
/// parity target's aspect) spanning `0.1..=20` in front of the camera. The far
/// plane stays moderate on purpose: the resolve classifies a projection as
/// orthographic from the magnitude of the previous view-projection's depth
/// translation, which a very deep ortho range inflates past its threshold.
const ORTHO_SCENE_HALF_WIDTH: f32 = 8.0;
const ORTHO_SCENE_HALF_HEIGHT: f32 = 6.0;
const ORTHO_SCENE_NEAR: f32 = 0.1;
const ORTHO_SCENE_FAR: f32 = 20.0;

/// Software reference renderer with a genuine orthographic camera: the camera
/// library's own [`ow_render::camera::CameraType::Orthographic`] type with the
/// same view and projection as the GPU submission (not a perspective camera
/// with an overridden matrix).
fn parity_ortho_reference(eye: Vec3, view: Mat4, projection: Mat4) -> DeferredRenderer {
    let reference = DeferredRenderer::new(DeferredConfig {
        width: PARITY_WIDTH,
        height: PARITY_HEIGHT,
        shadow_map_size: 1024,
        ..DeferredConfig::default()
    });
    let mut camera = DeferredCamera::new_orthographic(
        eye,
        -ORTHO_SCENE_HALF_WIDTH,
        ORTHO_SCENE_HALF_WIDTH,
        -ORTHO_SCENE_HALF_HEIGHT,
        ORTHO_SCENE_HALF_HEIGHT,
        ORTHO_SCENE_NEAR,
        ORTHO_SCENE_FAR,
    );
    camera.view_matrix = view;
    camera.projection_matrix = projection;
    camera.view_projection_matrix = projection * view;
    camera.viewport = ow_render::camera::Viewport::new(0, 0, PARITY_WIDTH, PARITY_HEIGHT);
    reference.add_camera(camera);
    reference
}

/// Scene 8: orthographic TAA resolve and behind-camera history rejection.
///
/// The ortho depth rules are unit-pinned in `ow-render` (`clip_in_view`,
/// `motion_history_accepts`, `motion_vector_between`); this drives them through
/// real frames. A checkerboard quad crosses the camera plane in front of a wall
/// while the orthographic camera stays fixed, so at the crossing frame the
/// quad's previous position is behind the camera - where `clip.w` is a constant
/// 1 and the pre-fix `w`-only rule accepted the mirrored history sample.
///
/// At every covered pixel whose previous position is outside the previous clip
/// volume it asserts that `motion_vector_between` (fixed) returns `None` while
/// its pre-fix `w`-only body returns a vector, that the resolved image equals
/// the current lighting (no history contributed), and that the pre-fix
/// acceptance rule would have kept history at most of them.
///
/// The mutation control replays the resolve for that frame with the pre-fix
/// rule and must diverge from the shipped resolve above the unchanged MAE
/// bound. After the quad settles, the resolved image is compared against the
/// supersampled software reference under the same TAA bounds as the base
/// variant, so the whole ortho depth path is checked on a frame.
fn parity_scene_ortho_taa(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let eye = Vec3::new(0.0, 0.0, 8.0);
    let view = Mat4::look_at(eye, Vec3::ZERO, Vec3::UP);
    let projection = Mat4::orthographic(
        -ORTHO_SCENE_HALF_WIDTH,
        ORTHO_SCENE_HALF_WIDTH,
        -ORTHO_SCENE_HALF_HEIGHT,
        ORTHO_SCENE_HALF_HEIGHT,
        ORTHO_SCENE_NEAR,
        ORTHO_SCENE_FAR,
    );
    // The resolve classifies the projection kind from the matrix's last row;
    // the scene is only meaningful if that classifier agrees it is ortho.
    assert!(
        orthographic_projection(&(projection * view)),
        "the ortho scene must be classified as orthographic by the resolve's own rule"
    );
    let light_dir = Vec3::new(-0.2, -0.3, -0.93).normalize();
    let lighting = GpuLighting::new(light_dir, Vec3::ONE, eye, Vec3::ZERO);
    let width = PARITY_WIDTH as usize;
    let height = PARITY_HEIGHT as usize;
    let inv_resolution = Vec2::new(1.0 / width as f32, 1.0 / height as f32);
    let resolution = Vec2::new(width as f32, height as f32);

    let (plane_vertices, plane_indices) = bench_plane_mesh(1.0);
    let wall_model = Mat4::identity()
        .translate(Vec3::new(0.0, 0.0, -2.0))
        .scale(Vec3::new(20.0, 20.0, 1.0));
    // Midway between the checker's 1.0 and 0.0 shades: the wall's settled
    // history then lands inside the 3x3 neighbourhood box at cell edges, so
    // the mutation control measures the blend itself instead of the clamp.
    let wall_vertices: Vec<Vertex> = plane_vertices
        .iter()
        .map(|vertex| vertex.with_color(Vec4::new(0.5, 0.2, 0.5, 1.0)))
        .collect();
    const CHECKER_CELLS: u32 = 96;
    const CHECKER_EXTENT: f32 = 8.0;
    let (checker_vertices, checker_indices) =
        parity_checker_quad(CHECKER_CELLS, CHECKER_EXTENT);

    let wall = || GpuObject {
        vertices: &wall_vertices,
        indices: &plane_indices,
        model: wall_model,
        material: GpuMaterial::flat(0.5, 0.0),
        bones: None,
        bone_count: 0,
    };
    let checker = |model: Mat4| GpuObject {
        vertices: &checker_vertices,
        indices: &checker_indices,
        model,
        material: GpuMaterial::flat(0.5, 0.0),
        bones: None,
        bone_count: 0,
    };

    assert!(
        !gpu.taa_enabled(),
        "the ortho TAA scene drives TAA itself and starts with it off"
    );
    gpu.set_taa_enabled(true);
    assert!(
        gpu.taa_enabled(),
        "TAA history targets could not be allocated"
    );
    gpu.reset_taa_history();
    let mut frame = 0u32;
    let mut previous_projection = projection;
    // Warm-up: the wall fills a full jitter cycle of history while the quad
    // sits behind the camera and is clipped out of the frame entirely.
    for _ in 0..TAA_CONVERGENCE_FRAMES / 2 {
        let objects = [GpuObjectHistory::new(wall())];
        previous_projection = gpu.render_with_history(&objects, &view, &projection, &lighting);
        gpu.finish();
        frame += 1;
    }
    let previous_resolved = gpu.read_taa_resolved().expect("TAA history target");
    let previous_position = gpu.read_position();
    let previous_view_projection = previous_projection * view;
    let weight = taa_history_weight(frame);

    // Crossing frame: the quad was behind the camera last frame (z = 12, the
    // eye is at z = 8) and is in front now (z = 4), shifted sideways so its
    // stored vector is an object vector, not the camera reprojection, and the
    // wall's settled history sits at the mirrored pixel.
    let behind_model = Mat4::translation(Vec3::new(2.0, 0.0, 12.0));
    let crossing_model = Mat4::translation(Vec3::new(0.0, 0.0, 4.0));
    let objects = [
        GpuObjectHistory::new(wall()),
        GpuObjectHistory::new(checker(crossing_model)).with_previous_model(behind_model),
    ];
    let crossing_projection = gpu.render_with_history(&objects, &view, &projection, &lighting);
    gpu.finish();
    let current_view_projection = crossing_projection * view;
    let current = gpu.read_lighting();
    let position = gpu.read_position();
    let velocity = gpu.read_velocity();
    let resolved = gpu.read_taa_resolved().expect("TAA history target");
    let accumulation = gpu.read_taa_accumulation().expect("cycle state");
    assert!(
        accumulation.iter().all(|state| state.w == 0.0),
        "the crossing frame must take the EMA path (tracked object motion), \
         otherwise the one-frame replay below does not describe the resolve"
    );

    let inverse_crossing = crossing_model
        .inverse()
        .expect("a translation is invertible");
    let previous_world_of = |current_world: Vec3| {
        behind_model.transform_point(inverse_crossing.transform_point(current_world))
    };
    let previous_colors: Vec<Vec3> = previous_resolved
        .iter()
        .map(|pixel| Vec3::new(pixel.x, pixel.y, pixel.z))
        .collect();
    let neighbourhood = |x: usize, y: usize| -> (Vec3, Vec3) {
        let centre = current[y * width + x];
        let mut lo = Vec3::new(centre.x, centre.y, centre.z);
        let mut hi = lo;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let nx = (x as i32 + dx).clamp(0, width as i32 - 1) as usize;
                let ny = (y as i32 + dy).clamp(0, height as i32 - 1) as usize;
                let neighbour = current[ny * width + nx];
                lo = Vec3::new(
                    lo.x.min(neighbour.x),
                    lo.y.min(neighbour.y),
                    lo.z.min(neighbour.z),
                );
                hi = Vec3::new(
                    hi.x.max(neighbour.x),
                    hi.y.max(neighbour.y),
                    hi.z.max(neighbour.z),
                );
            }
        }
        (lo, hi)
    };

    let (mut behind, mut fixed_vector_some, mut legacy_vector_some) = (0usize, 0usize, 0usize);
    let (mut legacy_accepts, mut behind_leaked, mut behind_without_vector) = (0usize, 0usize, 0usize);
    let (mut mutation_count, mut mutation_sum) = (0usize, 0.0f64);
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            let p = position[index];
            if p.w < 0.5 {
                continue;
            }
            // Only quad fragments: the wall is a different world depth.
            let local = inverse_crossing.transform_point(Vec3::new(p.x, p.y, p.z));
            if local.z.abs() > 0.01
                || local.x.abs() > CHECKER_EXTENT
                || local.y.abs() > CHECKER_EXTENT
            {
                continue;
            }
            let world = Vec3::new(p.x, p.y, p.z);
            let previous_world = previous_world_of(world);
            let previous_clip = previous_view_projection
                * Vec4::new(previous_world.x, previous_world.y, previous_world.z, 1.0);
            let current_clip = current_view_projection
                * Vec4::new(world.x, world.y, world.z, 1.0);
            if clip_in_view(previous_clip) || !clip_in_view(current_clip) {
                continue;
            }
            behind += 1;
            if motion_vector_between(
                &previous_view_projection,
                &current_view_projection,
                previous_world,
                world,
                resolution,
            )
            .is_some()
            {
                fixed_vector_some += 1;
            }
            if legacy_motion_vector_between(
                &previous_view_projection,
                &current_view_projection,
                previous_world,
                world,
                resolution,
            )
            .is_some()
            {
                legacy_vector_some += 1;
            }
            // What the shipped resolve actually did with this pixel's history.
            let shipped_diff = (resolved[index].x - current[index].x)
                .abs()
                .max((resolved[index].y - current[index].y).abs())
                .max((resolved[index].z - current[index].z).abs());
            if shipped_diff > 1.0e-3 {
                behind_leaked += 1;
            }

            let motion = velocity[index];
            if motion.w < 0.5 || !motion.x.is_finite() || !motion.y.is_finite() {
                behind_without_vector += 1;
                continue;
            }
            let u = (x as f32 + 0.5) / width as f32;
            let v = ((height - 1 - y) as f32 + 0.5) / height as f32;
            let prev_uv = Vec2::new(
                u + motion.x / width as f32,
                v + motion.y / height as f32,
            );
            if !(0.0..=1.0).contains(&prev_uv.x) || !(0.0..=1.0).contains(&prev_uv.y) {
                continue;
            }
            // Nearest fetch of the previous position: the shader filters it
            // bilinearly, but the wall is one flat depth, so the acceptance
            // decision below is the same either way.
            let ix = ((prev_uv.x * width as f32) as i32).clamp(0, width as i32 - 1) as usize;
            let iy = ((prev_uv.y * height as f32) as i32).clamp(0, height as i32 - 1) as usize;
            let previous_surface = previous_position[(height - 1 - iy) * width + ix];
            let previous_surface =
                if previous_surface.w >= 0.5 && finite_vec4(previous_surface) {
                    Some(previous_surface.xyz())
                } else {
                    None
                };
            let fixed_accept = motion_history_accepts(
                &previous_view_projection,
                world,
                previous_surface,
                motion.z,
                prev_uv,
                inv_resolution,
            );
            let legacy_accept = legacy_motion_history_accepts(
                &previous_view_projection,
                world,
                previous_surface,
                motion.z,
                prev_uv,
                inv_resolution,
            );
            if legacy_accept {
                legacy_accepts += 1;
            }
            if legacy_accept && !fixed_accept {
                // One-frame replay of the pre-fix resolve at this pixel: same
                // history fetch, neighbourhood box and blend as the shader,
                // only the acceptance rule differs.
                let (lo, hi) = neighbourhood(x, y);
                let history =
                    sample_history_bilinear(&previous_colors, width, height, prev_uv.x, prev_uv.y);
                let mut replayed = Vec3::new(current[index].x, current[index].y, current[index].z)
                    * (1.0 - weight)
                    + clamp_history(history, lo, hi) * weight;
                replayed = clamp_history(replayed, lo, hi);
                mutation_sum += ((replayed.x - resolved[index].x).abs()
                    + (replayed.y - resolved[index].y).abs()
                    + (replayed.z - resolved[index].z).abs())
                    as f64
                    / 3.0;
                mutation_count += 1;
            }
        }
    }
    println!(
        "  [ortho TAA] behind-camera covered px: {behind} | fixed motion_vector_between Some: {fixed_vector_some} | pre-fix w-only Some: {legacy_vector_some}"
    );
    println!(
        "  [ortho TAA] behind-camera px: shipped resolve leaked history at {behind_leaked} | pre-fix resolve rule would have kept it at {legacy_accepts} | pixels without a stored vector {behind_without_vector}"
    );
    assert!(behind > 10_000, "only {behind} behind-camera pixels were covered");
    assert_eq!(
        behind_without_vector, 0,
        "the geometry pass must store a valid vector for every behind-camera point under ortho \
         (w is a constant 1), so the rejection above comes from the clip-volume test, not from an \
         invalid vector"
    );
    assert_eq!(
        fixed_vector_some, 0,
        "the fixed clip-volume rule must reject every behind-camera point"
    );
    assert_eq!(
        legacy_vector_some, behind,
        "the pre-fix w-only rule accepts every behind-camera point (w is a constant 1)"
    );
    assert_eq!(
        behind_leaked, 0,
        "a behind-camera point contributed history to {behind_leaked} px"
    );
    assert!(
        legacy_accepts * 2 > behind,
        "only {legacy_accepts} of {behind} behind-camera px are mutation-sensitive"
    );
    let mutation_mae = mutation_sum / (width * height) as f64;
    let mae_bound = ParityBounds::default().mae;
    println!(
        "  [ortho TAA] mutation control (pre-fix w-only rule): {mutation_count} px re-accepted history | MAE vs the shipped resolve {mutation_mae:.4} (bound {mae_bound})"
    );
    assert!(
        mutation_count > 10_000,
        "the mutation control touched only {mutation_count} px"
    );
    assert!(
        mutation_mae > mae_bound,
        "the pre-fix rule only diverges {mutation_mae:.4} (< {mae_bound}), so this scene does not exercise the fix"
    );

    // Final pose: the quad settles in front of the wall and the static-camera
    // cycle resolve converges to the uniform jitter-phase mean.
    gpu.reset_taa_history();
    let final_model = Mat4::identity();
    for _ in 0..TAA_CONVERGENCE_FRAMES {
        let objects = [
            GpuObjectHistory::new(wall()),
            GpuObjectHistory::new(checker(final_model)),
        ];
        gpu.render_with_history(&objects, &view, &projection, &lighting);
        gpu.finish();
    }
    let resolved_final = gpu.read_taa_resolved().expect("TAA history target");
    let last_lighting = gpu.read_lighting();
    let last_phase = (TAA_CONVERGENCE_FRAMES - 1) % taa_jitter_cycle();

    let reference = parity_ortho_reference(eye, view, projection);
    let wall_mesh = reference.register_mesh(
        DeferredMesh::new("ortho wall")
            .with_vertices(wall_vertices.clone())
            .with_indices(plane_indices.clone()),
    );
    let checker_mesh = reference.register_mesh(
        DeferredMesh::new("ortho checker")
            .with_vertices(checker_vertices.clone())
            .with_indices(checker_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("ortho")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5)
            .with_metallic(0.0),
    );
    reference.add_object(RenderObject::new(wall_mesh, wall_model).with_material(material_id));
    reference.add_object(RenderObject::new(checker_mesh, final_model).with_material(material_id));
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let supersampled = software_lighting_supersampled(
        &reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        last_phase,
    );
    let covered = |index: usize| resolved_final[index].w >= 0.5;
    let excluded: Vec<bool> = (0..supersampled.lighting.len())
        .map(|index| {
            supersampled.coverage[index] < 1.0
                || supersampled.position_instability[index] > TAA_TEMPORAL_IDENTITY_TOLERANCE
        })
        .collect();
    let mut metrics = parity_metrics_excluding(
        "ortho TAA resolved (supersampled reference)",
        gpu,
        &reference,
        &view,
        &projection,
        &resolved_final,
        &supersampled.lighting,
        &supersampled.depth,
        &excluded,
    );
    // Same TAA bounds as the base variant: MAE and interior MAE keep the
    // global gates, the rest are regression bounds for a temporal image.
    metrics.bounds = ParityBounds {
        p95: 0.08,
        edge_mae: 0.03,
        interior_max: 0.15,
        ..ParityBounds::default()
    };
    println!(
        "  [ortho TAA] asserted bounds: MAE {:.4} < {} | p95 {:.4} < {} | edge MAE {:.4} < {} | interior MAE {:.4} < {} | interior max {:.4} < {}",
        metrics.mae,
        metrics.bounds.mae,
        metrics.p95,
        metrics.bounds.p95,
        metrics.edge_mae,
        metrics.bounds.edge_mae,
        metrics.interior_mae,
        metrics.bounds.interior_mae,
        metrics.interior_max_diff,
        metrics.bounds.interior_max
    );
    let failures = metrics.failures();
    println!(
        "  [ortho TAA] failures() checks: {}",
        if failures.is_empty() {
            "none".to_string()
        } else {
            failures.join(" | ")
        }
    );
    assert!(
        failures.is_empty(),
        "ortho TAA parity failed {} check(s):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&resolved_final, &supersampled.lighting, covered);
    let (single_error, _) =
        mean_abs_difference_masked(&last_lighting, &supersampled.lighting, covered);
    println!(
        "  [ortho TAA] vs supersampled over {covered_count} covered px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4}"
    );
    assert!(
        taa_error < 0.014,
        "ortho TAA-resolved MAE {taa_error:.4} regressed past the existing 0.014 bound"
    );

    gpu.set_taa_enabled(false);
    assert!(
        !gpu.taa_enabled(),
        "TAA must be off again for the remaining scenes"
    );
    vec![metrics]
}

/// One moving-camera motion period, in frames. The camera offset is a sine of
/// `TAU * frame / MOVING_TAA_FRAMES`, so frame `MOVING_TAA_FRAMES` returns
/// exactly to the base pose the supersampled software reference is rendered
/// at - and the last rendered frame's jitter phase is `MOVING_TAA_FRAMES %
/// cycle = 0`.
const MOVING_TAA_FRAMES: u32 = 32;

/// Steady-state weight the exponential history gives each jitter phase,
/// indexed by age within the cycle, for a settled history weight `weight`.
///
/// Sums `(1 - weight) * weight^age` over every age sharing a phase: the same
/// model `taa_ema_phase_weights_stay_near_the_uniform_cycle_average` pins in
/// `ow-render`, printed here as the scene's attribution.
fn ema_phase_weights(weight: f32, phases: u32) -> Vec<f32> {
    let mut weights = vec![0.0f32; phases as usize];
    for age in 0..2000u32 {
        weights[(age % phases) as usize] += (1.0 - weight) * weight.powi(age as i32);
    }
    weights
}

/// Scene 9: moving-camera TAA weighting against the supersampled reference.
///
/// The camera orbits a small offset around a fixed pose for exactly one motion
/// period, so every frame takes the reprojected history path (the exact-cycle
/// accumulation requires an unchanged camera) and the last frame is back at
/// the pose the software reference samples. The resolved image is therefore a
/// weighted temporal average of jittered frames of the same scene, and its MAE
/// against the uniform jitter-phase mean measures the weighting itself: the
/// settled EMA gives the newest phase `0.9^15` (4.85x) the weight of the
/// oldest, so the average is phase-biased.
///
/// The phase-normalised alternative was implemented and measured here and is
/// *worse*, so the EMA is what this scene pins:
/// - uniform running mean over the 16-phase cycle (count saturating at the
///   cycle length, reprojected through the motion vector, span 2.63x instead
///   of 4.85x): MAE 0.0199, p95 0.1191, interior MAE 0.0199;
/// - shipped EMA: MAE 0.0136, p95 0.0861, interior MAE 0.0137.
///
/// The flatter weights do not pay for the longer window: every reprojection
/// resamples the history bilinearly, so a window that keeps samples twice as
/// long accumulates visibly more blur on moving content. The TAA-07 skew is
/// bounded (`taa_ema_phase_weights_stay_near_the_uniform_cycle_average` in
/// `ow-render`), not eliminated. The scene keeps the EMA's measured numbers
/// pinned so a later weighting change must re-measure here.
fn parity_scene_moving_taa(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let base_eye = Vec3::new(0.0, 0.5, 8.0);
    let base_view = Mat4::look_at(base_eye, Vec3::ZERO, Vec3::UP);
    let projection = parity_projection();
    let light_dir = Vec3::new(-0.2, -0.3, -0.93).normalize();
    let lighting = GpuLighting::new(light_dir, Vec3::ONE, base_eye, Vec3::ZERO);

    let (plane_vertices, plane_indices) = bench_plane_mesh(1.0);
    let wall_model = Mat4::identity()
        .translate(Vec3::new(0.0, 0.0, -2.0))
        .scale(Vec3::new(20.0, 20.0, 1.0));
    let wall_vertices: Vec<Vertex> = plane_vertices
        .iter()
        .map(|vertex| vertex.with_color(Vec4::new(0.5, 0.2, 0.5, 1.0)))
        .collect();
    const CHECKER_CELLS: u32 = 64;
    const CHECKER_EXTENT: f32 = 4.0;
    let (checker_vertices, checker_indices) =
        parity_checker_quad(CHECKER_CELLS, CHECKER_EXTENT);
    let checker_model = Mat4::identity();
    let wall = || GpuObject {
        vertices: &wall_vertices,
        indices: &plane_indices,
        model: wall_model,
        material: GpuMaterial::flat(0.5, 0.0),
        bones: None,
        bone_count: 0,
    };
    let checker = || GpuObject {
        vertices: &checker_vertices,
        indices: &checker_indices,
        model: checker_model,
        material: GpuMaterial::flat(0.5, 0.0),
        bones: None,
        bone_count: 0,
    };

    // The pose of frame `frame` of the motion period: zero offset at frame 0
    // and at frame MOVING_TAA_FRAMES, so the last frame matches the reference.
    //
    // The motion is rotation-dominated on purpose. A pure camera rotation
    // reprojects every pixel exactly (the same homography at every depth), so
    // history stays sharp and the only difference between weighting schemes
    // is which jitter phase gets how much weight - the quantity this scene
    // measures. A small lateral offset keeps the motion fully 6-DoF.
    let pose = |frame: u32| {
        let angle = std::f32::consts::TAU * frame as f32 / MOVING_TAA_FRAMES as f32;
        let eye = base_eye + Vec3::new(0.02 * angle.sin(), 0.0, 0.0);
        // Rotate the base view direction (toward the origin), never a fresh
        // forward axis: at frame MOVING_TAA_FRAMES the rotation is the
        // identity and the pose must be exactly the reference's.
        let base_forward = (Vec3::ZERO - base_eye).normalize();
        let rotation = Mat4::rotation_y(0.004 * angle.sin())
            * Mat4::rotation_x(0.002 * (2.0 * angle).sin());
        let forward = rotation.transform_vector(base_forward);
        (eye, Mat4::look_at(eye, eye + forward, Vec3::UP))
    };

    assert!(
        !gpu.taa_enabled(),
        "the moving TAA scene drives TAA itself and starts with it off"
    );
    gpu.set_taa_enabled(true);
    assert!(gpu.taa_enabled(), "TAA history targets could not be allocated");
    gpu.reset_taa_history();
    let cycle = taa_jitter_cycle();
    for frame in 0..=MOVING_TAA_FRAMES {
        let (eye, view) = pose(frame);
        if frame > 0 {
            let (_, previous_view) = pose(frame - 1);
            assert!(
                !ow_render::gpu_deferred::camera_cut(&previous_view, &projection, &view, &projection),
                "moving-camera step {frame} must not count as a camera cut"
            );
        }
        let frame_lighting = GpuLighting { eye, ..lighting };
        let objects = [
            GpuObjectHistory::new(wall()),
            GpuObjectHistory::new(checker()),
        ];
        gpu.render_with_history(&objects, &view, &projection, &frame_lighting);
        gpu.finish();
    }
    let resolved_final = gpu.read_taa_resolved().expect("TAA history target");
    let last_lighting = gpu.read_lighting();
    let blended = max_abs_difference(&resolved_final, &last_lighting);
    println!("  [moving TAA] last frame vs single jittered frame: max diff {blended:.6}");
    assert!(
        blended > 1.0e-3,
        "the moving camera never blended history into the resolved frame: max diff {blended:.6}"
    );
    // The camera moved on every frame, so the resolve must have taken the
    // reprojected EMA path, which writes no cycle state. If the cycle path had
    // run, this scene would not be measuring moving-camera weighting at all.
    let accumulation = gpu.read_taa_accumulation().expect("cycle state");
    assert!(
        accumulation.iter().all(|state| state.w == 0.0),
        "the moving-camera frame took the exact-cycle path: no moving weighting was measured"
    );

    let last_phase = MOVING_TAA_FRAMES % cycle;
    let settled_weight = taa_history_weight(MOVING_TAA_FRAMES);
    let weights = ema_phase_weights(settled_weight, cycle);
    let (low, high) = weights
        .iter()
        .fold((f32::MAX, 0.0f32), |(low, high), weight| {
            (low.min(*weight), high.max(*weight))
        });
    println!(
        "  [moving TAA] settled history weight {settled_weight:.4} | phase weights {low:.4}..{high:.4} ({:.2}x span) | last phase {last_phase}",
        high / low
    );

    let reference = parity_reference(base_eye, base_view, projection);
    let wall_mesh = reference.register_mesh(
        DeferredMesh::new("moving wall")
            .with_vertices(wall_vertices.clone())
            .with_indices(plane_indices.clone()),
    );
    let checker_mesh = reference.register_mesh(
        DeferredMesh::new("moving checker")
            .with_vertices(checker_vertices.clone())
            .with_indices(checker_indices.clone()),
    );
    let material_id = reference.register_material(
        DeferredMaterial::new("moving")
            .with_base_color(Vec4::ONE)
            .with_roughness(0.5)
            .with_metallic(0.0),
    );
    reference.add_object(RenderObject::new(wall_mesh, wall_model).with_material(material_id));
    reference.add_object(RenderObject::new(checker_mesh, checker_model).with_material(material_id));
    reference.add_light(
        DeferredLight::new("sun", DeferredLightType::Directional)
            .with_direction(light_dir)
            .with_color(Vec3::ONE)
            .with_intensity(1.0)
            .with_shadows(false),
    );
    let supersampled = software_lighting_supersampled(
        &reference,
        &parity_shadow_pass(1),
        &projection,
        true,
        last_phase,
    );
    let covered = |index: usize| resolved_final[index].w >= 0.5;
    let excluded: Vec<bool> = (0..supersampled.lighting.len())
        .map(|index| {
            supersampled.coverage[index] < 1.0
                || supersampled.position_instability[index] > TAA_TEMPORAL_IDENTITY_TOLERANCE
        })
        .collect();
    let mut metrics = parity_metrics_excluding(
        "moving TAA resolved (supersampled reference)",
        gpu,
        &reference,
        &base_view,
        &projection,
        &resolved_final,
        &supersampled.lighting,
        &supersampled.depth,
        &excluded,
    );
    let (taa_error, covered_count) =
        mean_abs_difference_masked(&resolved_final, &supersampled.lighting, covered);
    let (single_error, _) =
        mean_abs_difference_masked(&last_lighting, &supersampled.lighting, covered);
    println!(
        "  [moving TAA] vs supersampled over {covered_count} covered px: TAA MAE {taa_error:.4} | single jittered frame MAE {single_error:.4} | ratio {:.2}x",
        single_error / taa_error.max(1.0e-9)
    );
    // The moving EMA cannot beat one jittered frame on this scene (measured
    // 0.0136 vs 0.0116 = 1.17x): a moving history is resampled every frame, so
    // its temporal average is blurrier than the newest sample. The bound keeps
    // that trade bounded instead of pretending the average improves it.
    assert!(
        taa_error < single_error * 1.3,
        "moving-camera TAA MAE {taa_error:.4} fell behind 1.3x one jittered frame ({single_error:.4})"
    );
    // Regression bounds from the first measurement of this scene (EMA): the
    // moving history is resampled every frame, so its residual is far above
    // the static cycle resolve; the bounds pin it without touching any
    // existing gate.
    metrics.bounds = ParityBounds {
        mae: 0.02,
        p95: 0.1,
        edge_mae: 0.03,
        interior_mae: 0.02,
        interior_max: 0.15,
    };
    println!(
        "  [moving TAA] asserted bounds: MAE {:.4} < {} | p95 {:.4} < {} | edge MAE {:.4} < {} | interior MAE {:.4} < {} | interior max {:.4} < {}",
        metrics.mae,
        metrics.bounds.mae,
        metrics.p95,
        metrics.bounds.p95,
        metrics.edge_mae,
        metrics.bounds.edge_mae,
        metrics.interior_mae,
        metrics.bounds.interior_mae,
        metrics.interior_max_diff,
        metrics.bounds.interior_max
    );
    let failures = metrics.failures();
    println!(
        "  [moving TAA] failures() checks: {}",
        if failures.is_empty() {
            "none".to_string()
        } else {
            failures.join(" | ")
        }
    );
    assert!(
        failures.is_empty(),
        "moving TAA parity failed {} check(s):\n  {}",
        failures.len(),
        failures.join("\n  ")
    );
    assert!(
        taa_error < 0.02,
        "moving-camera TAA-resolved MAE {taa_error:.4} regressed past the 0.02 bound"
    );

    gpu.set_taa_enabled(false);
    assert!(
        !gpu.taa_enabled(),
        "TAA must be off again after the moving-camera scene"
    );
    vec![metrics]
}

fn focused_parity_scenes(gpu: &GpuDeferred) -> Vec<ParityMetrics> {
    let mut metrics = Vec::new();
    metrics.extend(parity_scene_textured_normal_map(gpu));
    metrics.extend(parity_scene_non_uniform_scale(gpu));
    metrics.extend(parity_scene_concave_ssao(gpu));
    metrics.extend(parity_scene_second_casting_light(gpu));
    metrics.extend(parity_scene_fog(gpu));
    metrics.extend(parity_scene_skinned(gpu));
    metrics.extend(parity_scene_cascaded_shadows(gpu));
    metrics.extend(parity_scene_ortho_taa(gpu));
    metrics.extend(parity_scene_moving_taa(gpu));
    metrics
}

/// Runs every focused scene and fails once with the complete list of checks
/// that diverged, after all scenes have printed their metrics.
fn check_focused_scenes(gpu: &GpuDeferred) {
    let mut failures = Vec::new();
    for metrics in focused_parity_scenes(gpu) {
        failures.extend(metrics.failures());
    }
    if !failures.is_empty() {
        panic!(
            "GPU/software parity failed {} focused-scene check(s):\n  {}",
            failures.len(),
            failures.join("\n  ")
        );
    }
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
        "  {:>4} Textures (512MB Budget) : {:>6.2} µs/frame | {:>5.0} FPS headroom | {:>6.1} MB active VRAM",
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

/// District render-path benchmark: the Prologue's `DistrictScene` planner.
///
/// The district path lives in the Prologue app crate, which `ferge` now
/// depends on directly (`ferge-prologue` in `Cargo.toml`), so this exercises
/// the actual `DistrictScene`/`DistrictPlan` types instead of a copy that
/// would drift.
///
/// Everything printed is measured on this host; only deterministic counters
/// are asserted (visibility against a brute-force reference, batch and
/// triangle totals, LOD tallies), never wall-clock thresholds.
#[cfg(not(test))]
mod district_bench {
    use std::collections::BTreeSet;

    use ow_render::mesh::Mesh;
    use ow_render::renderer::{LodMetric, MeshLodGroup};

    use ferge_prologue::geom::MeshBuf;
    use ferge_prologue::render::{
        DistrictCamera, DistrictMaterial, DistrictObject, DistrictPlan, DistrictScene,
        DISTRICT_MAX_LODS,
    };
    use super::*;

    const VIEW_WIDTH: u32 = 1280;
    const VIEW_HEIGHT: u32 = 720;
    const PROTOTYPES: u32 = 3;
    const CHUNKS: u32 = 8;
    const RESIDENT_CHUNKS: u32 = 6;
    const MATERIALS: u32 = 4;

    /// One LOD level: a 12-triangle box at LOD0, a 2-triangle quad at LOD1 and
    /// a single triangle at LOD2, so the triangle counter distinguishes levels.
    fn lod_mesh(level: usize) -> Mesh {
        let mut buf = MeshBuf::new();
        match level {
            0 => buf.aabb(Vec3::ZERO, Vec3::splat(0.5), Vec4::ONE, 1.0),
            1 => buf.quad(
                Vec3::new(-0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, 0.5),
                Vec3::new(-0.5, 0.0, 0.5),
                Vec3::UP,
                Vec4::ONE,
            ),
            _ => buf.tri(
                Vec3::new(0.0, 0.0, 0.5),
                Vec3::new(-0.5, 0.0, -0.5),
                Vec3::new(0.5, 0.0, -0.5),
                Vec3::UP,
                Vec4::ONE,
            ),
        }
        Mesh::new(format!("district-lod{level}"))
            .with_vertices(buf.verts)
            .with_indices(buf.indices)
    }

    /// A three-level distance-LOD prototype chain.
    fn prototype_group(bounds: [f32; 3]) -> MeshLodGroup {
        let mut group = MeshLodGroup::new(LodMetric::Distance);
        for (level, max) in bounds.into_iter().enumerate() {
            group = group.with_level(lod_mesh(level), max);
        }
        group
    }

    /// Street-level camera looking down the district, built like the
    /// Prologue's own perspective view at 1280x720.
    fn district_camera() -> DistrictCamera {
        let eye = Vec3::new(0.0, 6.0, -35.0);
        let fov_y = 60f32.to_radians();
        let view = Mat4::look_at(eye, Vec3::new(0.0, 0.0, 40.0), Vec3::UP);
        let projection =
            Mat4::perspective(fov_y, VIEW_WIDTH as f32 / VIEW_HEIGHT as f32, 0.1, 900.0);
        DistrictCamera::new(eye, projection * view, fov_y, VIEW_HEIGHT as f32)
    }

    /// A district-sized object set: a square grid of props at 3 m spacing
    /// around the origin with the camera standing in it, four materials, three
    /// LOD prototypes and eight stream chunks (six resident).
    fn build_scene(objects: u32) -> DistrictScene {
        let side = (objects as f32).sqrt().ceil() as u32;
        let mut scene = DistrictScene::new();
        for index in 0..PROTOTYPES {
            scene
                .register_prototype(prototype_group([
                    25.0 + index as f32 * 5.0,
                    80.0,
                    f32::INFINITY,
                ]))
                .expect("district prototype");
        }
        for i in 0..objects {
            let col = i % side;
            let row = i / side;
            let transform = Mat4::translation(Vec3::new(
                (col as f32 - side as f32 * 0.5) * 3.0,
                0.0,
                (row as f32 - side as f32 * 0.5) * 3.0 - 10.0,
            )) * Mat4::rotation_y((i % 16) as f32 * (std::f32::consts::TAU / 16.0));
            scene.add_object(DistrictObject::new(
                (row + col) % PROTOTYPES,
                DistrictMaterial::ALL[((row * 7 + col) % MATERIALS) as usize],
                transform,
                (row + col) % CHUNKS,
            ));
        }
        scene.set_resident_chunks(0..RESIDENT_CHUNKS);
        scene
    }

    /// OpenGL clip-volume containment for a world point.
    fn point_in_clip(view_projection: &Mat4, point: Vec3) -> bool {
        let clip = *view_projection * Vec4::new(point.x, point.y, point.z, 1.0);
        clip.w > 0.0
            && clip.x.abs() <= clip.w
            && clip.y.abs() <= clip.w
            && clip.z.abs() <= clip.w
    }

    /// Six inward-facing world-space frustum planes, derived independently of
    /// the planner: the clip-space boundary planes (`x = ±w`, `y = ±w`,
    /// `z = ±w`) are pushed through the transpose of the view-projection and
    /// normalised, instead of the planner's clip-row extraction.
    fn clip_planes(view_projection: &Mat4) -> [Vec4; 6] {
        let m = &view_projection.m;
        // Column-major `m[col * 4 + row]`: (Mᵀ p)[row] = Σ m[row * 4 + col] p[col].
        let transform = |p: Vec4| {
            let mut out = [0.0f32; 4];
            for row in 0..4 {
                for col in 0..4 {
                    let coefficient = match col {
                        0 => p.x,
                        1 => p.y,
                        2 => p.z,
                        _ => p.w,
                    };
                    out[row] += m[row * 4 + col] * coefficient;
                }
            }
            Vec4::new(out[0], out[1], out[2], out[3])
        };
        [
            transform(Vec4::new(1.0, 0.0, 0.0, 1.0)),
            transform(Vec4::new(-1.0, 0.0, 0.0, 1.0)),
            transform(Vec4::new(0.0, 1.0, 0.0, 1.0)),
            transform(Vec4::new(0.0, -1.0, 0.0, 1.0)),
            transform(Vec4::new(0.0, 0.0, 1.0, 1.0)),
            transform(Vec4::new(0.0, 0.0, -1.0, 1.0)),
        ]
        .map(|plane| {
            let length = Vec3::new(plane.x, plane.y, plane.z).length();
            if length.is_finite() && length > 1.0e-6 {
                plane * (1.0 / length)
            } else {
                Vec4::new(0.0, 0.0, 0.0, 1.0)
            }
        })
    }

    /// Whether a bounding sphere intersects the frustum described by `planes`.
    fn sphere_intersects(planes: &[Vec4; 6], center: Vec3, radius: f32) -> bool {
        planes.iter().all(|plane| {
            plane.x * center.x + plane.y * center.y + plane.z * center.z + plane.w
                >= -radius
        })
    }

    /// Brute-force reference over every object, with no batching at all.
    ///
    /// `box_visible` is the strict test the Prologue's own reference frame
    /// uses (project the eight LOD0 box corners): the plan may never lose one
    /// of those. `sphere_visible` models the planner's documented conservative
    /// contract (bounding sphere vs frustum), derived above from the
    /// clip-space planes. LOD selection is re-derived independently too.
    struct Reference {
        box_visible: BTreeSet<[u32; 16]>,
        sphere_visible: BTreeSet<[u32; 16]>,
        triangles: u64,
        lod_instances: [u32; DISTRICT_MAX_LODS],
    }

    fn reference(scene: &DistrictScene, camera: &DistrictCamera) -> Reference {
        let planes = clip_planes(&camera.view_projection);
        let mut reference = Reference {
            box_visible: BTreeSet::new(),
            sphere_visible: BTreeSet::new(),
            triangles: 0,
            lod_instances: [0; DISTRICT_MAX_LODS],
        };
        for object in scene.objects() {
            if !scene.chunk_is_resident(object.chunk)
                || !object.transform.m.iter().all(|value| value.is_finite())
            {
                continue;
            }
            let Some(group) = scene.prototype(object.prototype) else {
                continue;
            };
            let Some(first) = group.levels.first() else {
                continue;
            };
            let (min, max) = first.mesh.bounding_box;
            let (center, radius) = first.mesh.bounding_sphere;
            let world_center = object.transform.transform_point(center);
            // Largest axis scale, re-derived from the linear columns.
            let world_radius = radius
                * (0..3)
                    .map(|col| {
                        Vec3::new(
                            object.transform.m[col * 4],
                            object.transform.m[col * 4 + 1],
                            object.transform.m[col * 4 + 2],
                        )
                        .length()
                    })
                    .fold(0.0f32, f32::max);
            let distance = (world_center - camera.position).length();
            let lod = group
                .levels
                .iter()
                .position(|level| distance < level.max)
                .unwrap_or(group.levels.len() - 1);

            let corners = (0..8).map(|corner| {
                Vec3::new(
                    if corner & 1 == 0 { min.x } else { max.x },
                    if corner & 2 == 0 { min.y } else { max.y },
                    if corner & 4 == 0 { min.z } else { max.z },
                )
            });
            let box_visible = corners
                .map(|corner| object.transform.transform_point(corner))
                .any(|point| point_in_clip(&camera.view_projection, point));
            let sphere_visible = sphere_intersects(&planes, world_center, world_radius);

            if box_visible {
                reference
                    .box_visible
                    .insert(object.transform.m.map(f32::to_bits));
            }
            if sphere_visible {
                reference
                    .sphere_visible
                    .insert(object.transform.m.map(f32::to_bits));
                reference.triangles += group.levels[lod].mesh.triangle_count() as u64;
                reference.lod_instances[lod] += 1;
            }
        }
        reference
    }

    /// Every transform a plan submits, as exact bits.
    fn planned_transforms(plan: &DistrictPlan) -> BTreeSet<[u32; 16]> {
        plan.batches
            .iter()
            .flat_map(|batch| batch.instances.iter())
            .map(|instance| instance.transform.m.map(f32::to_bits))
            .collect()
    }

    /// One size's measured counters and timings.
    struct SceneReport {
        objects: u32,
        resident: u32,
        visible: u32,
        culled: u32,
        batches: u32,
        triangles: u32,
        lod0_triangles: u32,
        lod_instances: [u32; DISTRICT_MAX_LODS],
        lod_triangles: [u32; DISTRICT_MAX_LODS],
        reference_visible: usize,
        sphere_reference_visible: usize,
        conservative: usize,
        missing: usize,
        sphere_missing: usize,
        sphere_extra: usize,
        plan_ms: f64,
        pack_ms: f64,
        expand_ms: f64,
        expanded_vertices: usize,
    }

    /// Plans `scene` `frames` times, asserts every deterministic counter
    /// against the brute-force reference and returns the measured report.
    fn measure(
        scene: &DistrictScene,
        camera: &DistrictCamera,
        frames: u32,
    ) -> SceneReport {
        let plan = scene.plan(camera);
        let stats = plan.stats;
        let planned = planned_transforms(&plan);
        let reference = reference(scene, camera);

        let missing = reference.box_visible.difference(&planned).count();
        let sphere_missing = reference.sphere_visible.difference(&planned).count();
        let sphere_extra = planned.difference(&reference.sphere_visible).count();
        let conservative = planned.difference(&reference.box_visible).count();
        let instances: usize = plan.batches.iter().map(|batch| batch.instances.len()).sum();

        assert_eq!(stats.objects, scene.object_count() as u32, "objects counter");
        assert_eq!(stats.invalid, 0, "the scene has no hostile transforms");
        assert_eq!(stats.unresolved, 0, "every prototype is registered");
        assert_eq!(stats.visible as usize, planned.len(), "visible is submitted");
        assert_eq!(stats.visible as usize, instances, "every instance is in a batch");
        assert_eq!(stats.batches, plan.batches.len() as u32, "batches counter");
        assert_eq!(
            stats.resident,
            scene
                .objects()
                .iter()
                .filter(|object| object.chunk < RESIDENT_CHUNKS)
                .count() as u32,
            "residency counter is the objects in resident chunks"
        );
        assert!(
            planned.is_subset(
                &scene
                    .objects()
                    .iter()
                    .filter(|object| object.chunk < RESIDENT_CHUNKS)
                    .map(|object| object.transform.m.map(f32::to_bits))
                    .collect()
            ),
            "a streamed-out object was submitted"
        );
        assert_eq!(
            stats.culled + stats.visible,
            stats.resident,
            "resident = visible + culled when nothing is invalid/unresolved"
        );
        assert_eq!(missing, 0, "the plan culled a box-corner-visible object");
        assert_eq!(
            sphere_missing, 0,
            "the plan culled a sphere-visible object"
        );
        assert_eq!(
            sphere_extra, 0,
            "the plan kept objects the sphere reference rejects"
        );
        assert_eq!(
            stats.triangles as u64, reference.triangles,
            "submitted triangles must be the selected LOD levels' geometry"
        );
        assert_eq!(
            stats.lod_instances, reference.lod_instances,
            "per-LOD instance tally"
        );
        assert!(
            plan.batches.windows(2).all(|pair| pair[0].key < pair[1].key),
            "batches are emitted in stable key order"
        );
        assert!(
            plan.batches.iter().all(|batch| !batch.instances.is_empty()),
            "an empty batch would be a wasted draw"
        );
        assert_eq!(scene.plan(camera), plan, "planning is deterministic");

        let mut lod_triangles = [0u32; DISTRICT_MAX_LODS];
        for batch in &plan.batches {
            if let Some(level) = scene
                .prototype(batch.key.mesh_id)
                .and_then(|group| group.levels.get(batch.key.lod as usize))
            {
                lod_triangles[batch.key.lod as usize] +=
                    level.mesh.triangle_count() as u32 * batch.instances.len() as u32;
            }
        }
        assert_eq!(
            lod_triangles.iter().sum::<u32>(),
            stats.triangles,
            "per-LOD triangle tally adds up to the submitted total"
        );

        let lod0_triangles: u32 = plan
            .batches
            .iter()
            .map(|batch| {
                scene
                    .prototype(batch.key.mesh_id)
                    .and_then(|group| group.levels.first())
                    .map(|level| level.mesh.triangle_count() as u32 * batch.instances.len() as u32)
                    .unwrap_or(0)
            })
            .sum();

        // Best of a few rounds: the host may be shared with other builds, and a
        // single sample would report their contention as district cost.
        let frames = frames.max(1);
        let rounds = 3;
        for _ in 0..3 {
            std::hint::black_box(scene.plan(camera));
        }
        let mut plan_ms = f64::INFINITY;
        let mut checksum = 0u64;
        for _ in 0..rounds {
            let t0 = Instant::now();
            for _ in 0..frames {
                let planned = scene.plan(camera);
                checksum = checksum.wrapping_add(
                    planned.stats.visible as u64
                        + planned.stats.batches as u64
                        + planned.stats.triangles as u64,
                );
            }
            plan_ms = plan_ms.min(t0.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        std::hint::black_box(checksum);

        // CPU half of `Renderer::draw_district`: pack each batch's instance
        // matrices into one reused buffer.
        let mut matrices: Vec<Mat4> = Vec::new();
        let mut pack_ms = f64::INFINITY;
        for _ in 0..rounds {
            let t0 = Instant::now();
            for _ in 0..frames {
                for batch in &plan.batches {
                    matrices.clear();
                    matrices.extend(batch.instances.iter().map(|instance| instance.transform));
                }
            }
            pack_ms = pack_ms.min(t0.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        std::hint::black_box(&matrices);

        // Software fallback half: expand every instance into one scratch mesh
        // with the Prologue's own `MeshBuf::append_transformed`.
        let level_buffers: Vec<Vec<MeshBuf>> = (0..scene.prototype_count())
            .map(|index| {
                scene
                    .prototype(index as u32)
                    .map(|group| {
                        group
                            .levels
                            .iter()
                            .map(|level| MeshBuf {
                                verts: level.mesh.vertex_buffer.vertices.clone(),
                                indices: level.mesh.index_buffer.indices.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();
        let mut scratch = MeshBuf::new();
        let mut expanded_vertices = 0usize;
        let mut expand_ms = f64::INFINITY;
        for _ in 0..rounds {
            let t0 = Instant::now();
            for _ in 0..frames {
                expanded_vertices = 0;
                for batch in &plan.batches {
                    let source = &level_buffers[batch.key.mesh_id as usize][batch.key.lod as usize];
                    scratch.clear();
                    for instance in &batch.instances {
                        scratch.append_transformed(source, &instance.transform, Vec4::ONE);
                    }
                    expanded_vertices += scratch.verts.len();
                }
            }
            expand_ms = expand_ms.min(t0.elapsed().as_secs_f64() * 1000.0 / frames as f64);
        }
        std::hint::black_box(scratch.tri_count());

        SceneReport {
            objects: stats.objects,
            resident: stats.resident,
            visible: stats.visible,
            culled: stats.culled,
            batches: stats.batches,
            triangles: stats.triangles,
            lod0_triangles,
            lod_instances: stats.lod_instances,
            lod_triangles,
            reference_visible: reference.box_visible.len(),
            sphere_reference_visible: reference.sphere_visible.len(),
            conservative,
            missing,
            sphere_missing,
            sphere_extra,
            plan_ms,
            pack_ms,
            expand_ms,
            expanded_vertices,
        }
    }

    fn print_scene_report(label: &str, report: &SceneReport) {
        println!(
            "  {label} {} objects, {}/{} chunks resident:",
            report.objects, RESIDENT_CHUNKS, CHUNKS
        );
        println!(
            "    submitted : {:>6} visible | {:>6} culled | {:>3} batches | {:>8} tris",
            report.visible, report.culled, report.batches, report.triangles
        );
        println!(
            "    reference : box {:>6} visible | missing {} | sphere {:>6} visible | missing {} | extra {}",
            report.reference_visible,
            report.missing,
            report.sphere_reference_visible,
            report.sphere_missing,
            report.sphere_extra
        );
        println!(
            "    conservative keeps over the box test: {} (sphere straddles a frustum plane)",
            report.conservative
        );
        for (level, instances) in report.lod_instances.iter().enumerate() {
            if *instances == 0 {
                continue;
            }
            println!(
                "    LOD {level}     : {:>6} instances | {:>8} tris",
                instances, report.lod_triangles[level]
            );
        }
        println!(
            "    per-object submission would be {:>6} draws / {:>8} tris at LOD0",
            report.visible, report.lod0_triangles
        );
        println!(
            "    software  : plan {:>7.3} ms/frame | pack {:>7.3} ms | expand {:>7.3} ms ({} verts) [best of 3]",
            report.plan_ms, report.pack_ms, report.expand_ms, report.expanded_vertices
        );
    }

    pub fn run() {
        bench_section("District Render Path - cull/LOD/instance (ferge-prologue)");

        let camera = district_camera();
        let scene = build_scene(10_000);
        let report = measure(&scene, &camera, 32);
        print_scene_report("district", &report);
        assert_eq!(report.objects, 10_000);
        assert!(
            report.batches < report.visible,
            "a district must submit in batches, not one draw per object"
        );
        assert!(
            report.triangles < report.lod0_triangles,
            "LOD selection must submit less than every object at LOD0"
        );

        // A prop behind the camera is rejected by the frustum test.
        let mut probe = DistrictScene::new();
        let prototype = probe
            .register_prototype(prototype_group([f32::INFINITY; 3]))
            .expect("probe prototype");
        probe.add_object(DistrictObject::new(
            prototype,
            DistrictMaterial::Street,
            Mat4::translation(Vec3::new(0.0, 0.0, -100.0)),
            0,
        ));
        let probe_plan = probe.plan(&camera);
        assert_eq!(probe_plan.stats.culled, 1, "behind-camera prop is culled");
        assert_eq!(probe_plan.stats.visible, 0);
        println!(
            "  behind-camera probe: 1 object | {} culled | {} visible",
            probe_plan.stats.culled, probe_plan.stats.visible
        );

        println!("\n  scaling rows (same camera, growing district footprint; plan best of 3):");
        println!(
            "    {:>8} {:>9} {:>9} {:>9} {:>8} {:>12}",
            "objects", "resident", "visible", "batches", "tris", "plan ms/frame"
        );
        for (objects, frames) in [(1_000u32, 100u32), (10_000, 32), (50_000, 8)] {
            let scene = build_scene(objects);
            let report = measure(&scene, &camera, frames);
            assert_eq!(report.objects, objects);
            assert_eq!(report.missing, 0);
            assert_eq!(report.sphere_missing, 0);
            assert_eq!(report.sphere_extra, 0);
            println!(
                "    {:>8} {:>9} {:>9} {:>9} {:>8} {:>12.3}",
                objects,
                report.resident,
                report.visible,
                report.batches,
                report.triangles,
                report.plan_ms
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_WIDTH: usize = 32;
    const TEST_HEIGHT: usize = 32;

    /// Synthetic parity frame: every pixel covered, flat depth, a per-pixel
    /// software normal/position, and overridable GPU G-buffer/lighting values.
    struct SyntheticParity {
        software: Vec<Vec4>,
        gpu_lighting: Vec<Vec4>,
        depth: Vec<f32>,
        software_normals: Vec<Vec4>,
        software_positions: Vec<Vec4>,
        gpu_normals: Vec<Vec4>,
        gpu_positions: Vec<Vec4>,
    }

    impl SyntheticParity {
        fn new() -> Self {
            let count = TEST_WIDTH * TEST_HEIGHT;
            let positions: Vec<Vec4> = (0..count)
                .map(|index| {
                    Vec4::new(
                        (index % TEST_WIDTH) as f32,
                        (index / TEST_WIDTH) as f32,
                        1.0,
                        1.0,
                    )
                })
                .collect();
            Self {
                software: vec![Vec4::new(0.5, 0.5, 0.5, 1.0); count],
                gpu_lighting: vec![Vec4::new(0.5, 0.5, 0.5, 1.0); count],
                depth: vec![0.5; count],
                software_normals: vec![Vec4::new(0.0, 0.0, 1.0, 0.0); count],
                software_positions: positions.clone(),
                gpu_normals: vec![Vec4::new(0.0, 0.0, 1.0, 0.0); count],
                gpu_positions: positions,
            }
        }

        fn classify_with_probe_count(&self) -> (ParityClassification, usize) {
            let mut probes = 0usize;
            let classification = classify_parity(
                TEST_WIDTH,
                TEST_HEIGHT,
                &self.software,
                &self.gpu_lighting,
                &self.depth,
                &self.software_normals,
                &[],
                |index| {
                    probes += 1;
                    SurfaceSample {
                        software_normal: self.software_normals[index],
                        gpu_normal: self.gpu_normals[index],
                        software_position: self.software_positions[index],
                        gpu_position: self.gpu_positions[index],
                    }
                },
            );
            (classification, probes)
        }

        fn classify(&self) -> ParityClassification {
            self.classify_with_probe_count().0
        }

        fn guard(&self, classification: &ParityClassification) -> Vec<String> {
            surface_exclusion_failures(
                "synthetic",
                classification.covered,
                classification.surface_excluded,
                classification.interior_count,
                classification.excluded_interior,
                classification.edge_count,
            )
        }
    }

    #[test]
    fn mislit_face_is_not_hidden_by_the_surface_exclusion() {
        let mut scene = SyntheticParity::new();
        for y in 10..14 {
            for x in 10..14 {
                let index = y * TEST_WIDTH + x;
                scene.gpu_normals[index] = Vec4::new(1.0, 0.0, 0.0, 0.0);
                scene.gpu_lighting[index] = Vec4::new(1.0, 1.0, 1.0, 1.0);
            }
        }
        let classification = scene.classify();
        assert_eq!(
            classification.surface_excluded, 0,
            "a mislit face must not be excluded"
        );
        assert!(
            classification.max_interior_diff >= 0.1,
            "interior max {:.4} did not report the mislit face",
            classification.max_interior_diff
        );
        assert!(scene.guard(&classification).is_empty());
    }

    #[test]
    fn nan_normal_region_is_not_hidden_by_the_surface_exclusion() {
        let mut scene = SyntheticParity::new();
        for y in 10..14 {
            for x in 10..14 {
                let index = y * TEST_WIDTH + x;
                scene.gpu_normals[index] = Vec4::new(f32::NAN, f32::NAN, f32::NAN, 0.0);
                scene.gpu_lighting[index] = Vec4::new(1.0, 1.0, 1.0, 1.0);
            }
        }
        let classification = scene.classify();
        assert_eq!(
            classification.surface_excluded, 0,
            "a NaN normal must never be excluded"
        );
        assert!(classification.max_interior_diff >= 0.1);
    }

    #[test]
    fn coplanar_corner_is_excluded() {
        let mut scene = SyntheticParity::new();
        for y in 0..TEST_HEIGHT {
            for x in 0..TEST_WIDTH {
                let index = y * TEST_WIDTH + x;
                scene.software_normals[index] = if x < 16 {
                    Vec4::new(1.0, 0.0, 0.0, 0.0)
                } else {
                    Vec4::new(0.0, 1.0, 0.0, 0.0)
                };
            }
        }
        // One boundary pixel where the GPU picked the other face of the same
        // corner; its lighting difference is large.
        let corner = 16 * TEST_WIDTH + 15;
        scene.gpu_normals[corner] = Vec4::new(0.0, 1.0, 0.0, 0.0);
        scene.gpu_lighting[corner] = Vec4::new(1.0, 1.0, 1.0, 1.0);
        let classification = scene.classify();
        assert_eq!(
            classification.surface_excluded, 1,
            "the coplanar corner is excludable"
        );
        assert!(classification.max_interior_diff < 0.1);
        assert!(scene.guard(&classification).is_empty());
    }

    #[test]
    fn stale_position_is_not_excluded() {
        let mut scene = SyntheticParity::new();
        let index = 16 * TEST_WIDTH + 16;
        // The neighbouring software face matches the GPU normal, so only the
        // position mismatch keeps this pixel out of the exclusion.
        scene.software_normals[index - 1] = Vec4::new(1.0, 0.0, 0.0, 0.0);
        scene.gpu_normals[index] = Vec4::new(1.0, 0.0, 0.0, 0.0);
        scene.gpu_positions[index] = Vec4::new(100.0, 0.0, 0.0, 1.0);
        scene.gpu_lighting[index] = Vec4::new(1.0, 1.0, 1.0, 1.0);
        let classification = scene.classify();
        assert_eq!(
            classification.surface_excluded, 0,
            "a position mismatch must not be excluded"
        );
    }

    #[test]
    fn only_candidate_pixels_are_probed() {
        let mut scene = SyntheticParity::new();
        // Below the probe floor: stays in the sums, never probed.
        scene.gpu_lighting[10 * TEST_WIDTH + 10] = Vec4::new(0.505, 0.5, 0.5, 1.0);
        // Above the probe floor: is probed.
        scene.gpu_lighting[12 * TEST_WIDTH + 12] = Vec4::new(0.6, 0.6, 0.6, 1.0);
        let (classification, probes) = scene.classify_with_probe_count();
        assert_eq!(probes, 1, "only the pixel above the diff floor may be probed");
        assert_eq!(classification.covered, (TEST_WIDTH - 4) * (TEST_HEIGHT - 4));
    }

    #[test]
    fn guard_rejects_an_uncapped_exclusion() {
        // 200 of 10,000 covered pixels excluded is above the 1% bound.
        let failures = surface_exclusion_failures("synthetic", 10_000, 200, 9_000, 200, 800);
        assert!(!failures.is_empty(), "the 1% exclusion bound must trip");
        assert!(failures.iter().any(|failure| failure.contains("1%")));
        // A handful of corner texels stays inside the bound.
        assert!(surface_exclusion_failures("synthetic", 10_000, 50, 9_000, 50, 950).is_empty());
        // Losing more than 10% of the interior sample must also trip.
        assert!(
            !surface_exclusion_failures("synthetic", 10_000, 50, 8_000, 1_000, 950).is_empty()
        );
    }

    /// Under an orthographic projection `clip.w` is a constant 1, so the
    /// pre-fix `w`-only rule accepts a behind-camera surface while the fixed
    /// clip-volume rule rejects it. This is the predicate the ortho GPU scene's
    /// mutation control replays.
    #[test]
    fn ortho_legacy_w_only_rule_accepts_a_behind_camera_surface() {
        let view = Mat4::look_at(Vec3::new(0.0, 0.0, 8.0), Vec3::ZERO, Vec3::UP);
        let projection = Mat4::orthographic(-8.0, 8.0, -6.0, 6.0, 0.1, 100.0);
        let previous = projection * view;
        assert!(orthographic_projection(&previous));
        let inv_resolution = Vec2::new(1.0 / 640.0, 1.0 / 480.0);
        // The fragment is in front; the surface stored at the pixel its vector
        // names is behind the camera.
        let front = Vec3::new(0.0, 0.0, 0.0);
        let behind = Vec3::new(0.0, 0.0, 20.0);
        let front_clip = previous * Vec4::new(front.x, front.y, front.z, 1.0);
        let expected = Vec2::new(
            front_clip.x / front_clip.w * 0.5 + 0.5,
            front_clip.y / front_clip.w * 0.5 + 0.5,
        );
        // Three pixels away from the camera reprojection: an object vector.
        let object_uv = Vec2::new(expected.x + 3.0 * inv_resolution.x, expected.y);
        assert!(
            legacy_motion_history_accepts(
                &previous,
                front,
                Some(behind),
                front_clip.w,
                object_uv,
                inv_resolution
            ),
            "the pre-fix rule accepts the behind-camera surface: w is a constant 1"
        );
        assert!(
            !motion_history_accepts(
                &previous,
                front,
                Some(behind),
                front_clip.w,
                object_uv,
                inv_resolution
            ),
            "the fixed clip-volume rule rejects it"
        );
    }
}
