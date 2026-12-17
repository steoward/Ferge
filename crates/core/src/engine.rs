use std::sync::Arc;
use parking_lot::RwLock;
use crate::event::EventBus;
use crate::scene::Scene;
use crate::resource::ResourceManager;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub window_width: u32,
    pub window_height: u32,
    pub window_title: String,
    pub vsync: bool,
    pub target_fps: u32,
    pub enable_physics: bool,
    pub enable_audio: bool,
    pub enable_networking: bool,
    pub log_level: LogLevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            window_width: 1920,
            window_height: 1080,
            window_title: "Open World Engine".to_string(),
            vsync: true,
            target_fps: 60,
            enable_physics: true,
            enable_audio: true,
            enable_networking: false,
            log_level: LogLevel::Info,
        }
    }
}

pub struct Engine {
    config: EngineConfig,
    is_running: RwLock<bool>,
    event_bus: Arc<EventBus>,
    scene: Arc<RwLock<Scene>>,
    resource_manager: Arc<ResourceManager>,
    frame_count: RwLock<u64>,
    delta_time: RwLock<f32>,
    elapsed_time: RwLock<f32>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        Self {
            config,
            is_running: RwLock::new(false),
            event_bus: Arc::new(EventBus::new()),
            scene: Arc::new(RwLock::new(Scene::new("MainScene"))),
            resource_manager: Arc::new(ResourceManager::new()),
            frame_count: RwLock::new(0),
            delta_time: RwLock::new(0.0),
            elapsed_time: RwLock::new(0.0),
        }
    }

    pub fn initialize(&self) -> bool {
        *self.is_running.write() = true;
        true
    }

    pub fn shutdown(&self) {
        *self.is_running.write() = false;
    }

    pub fn is_running(&self) -> bool {
        *self.is_running.read()
    }

    pub fn run(&self) {
        if !self.initialize() {
            return;
        }

        while self.is_running() {
            // `update` keeps `delta_time` finite and non-negative, so the
            // clamp can never be handed a NaN (which it would pass through).
            let dt = self.delta_time.read().clamp(0.001, 0.1);
            self.update(dt);
            self.render();
        }

        self.shutdown();
    }

    /// Advances one frame.
    ///
    /// Elapsed time is advanced before queued events are dispatched, so a
    /// listener (and any code running after `update`) observes this frame's
    /// elapsed time, not the previous frame's.
    ///
    /// Non-finite (`NaN`, `±inf`) and negative frame times are rejected and
    /// recorded as `0.0`: they cannot be integrated into elapsed time and a
    /// stored `NaN` would poison every later delta/fps/elapsed value. The
    /// frame is still counted, and elapsed time saturates at `f32::MAX`
    /// instead of becoming infinite.
    pub fn update(&self, dt: f32) {
        let dt = if dt.is_finite() && dt >= 0.0 { dt } else { 0.0 };
        *self.delta_time.write() = dt;
        *self.frame_count.write() += 1;
        {
            // Drop the guard before dispatching: a listener may read the
            // engine's timing state and parking_lot locks are not reentrant.
            let mut elapsed = self.elapsed_time.write();
            *elapsed = (*elapsed + dt).min(f32::MAX);
        }
        self.event_bus.process_events();
    }

    pub fn render(&self) {
        // Rendering handled by render system
    }

    pub fn get_config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn get_event_bus(&self) -> Arc<EventBus> {
        Arc::clone(&self.event_bus)
    }

    pub fn get_scene(&self) -> Arc<RwLock<Scene>> {
        Arc::clone(&self.scene)
    }

    pub fn get_resource_manager(&self) -> Arc<ResourceManager> {
        Arc::clone(&self.resource_manager)
    }

    pub fn get_frame_count(&self) -> u64 {
        *self.frame_count.read()
    }

    pub fn get_delta_time(&self) -> f32 {
        *self.delta_time.read()
    }

    pub fn get_elapsed_time(&self) -> f32 {
        *self.elapsed_time.read()
    }

    pub fn get_fps(&self) -> f32 {
        let dt = *self.delta_time.read();
        if dt.is_finite() && dt > 0.0 {
            // A subnormal delta would make the reciprocal infinite.
            (1.0 / dt).min(f32::MAX)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Event;
    use std::any::Any;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Ping;

    impl Event for Ping {
        fn event_type(&self) -> &'static str {
            "Ping"
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[test]
    fn lifecycle_and_frame_accounting() {
        let engine = Engine::new(EngineConfig::default());
        assert!(!engine.is_running());
        assert_eq!(engine.get_frame_count(), 0);
        assert_eq!(engine.get_fps(), 0.0);

        assert!(engine.initialize());
        assert!(engine.is_running());

        engine.update(0.05);
        assert_eq!(engine.get_frame_count(), 1);
        assert_eq!(engine.get_delta_time(), 0.05);
        assert!((engine.get_fps() - 20.0).abs() < 1e-6);

        engine.shutdown();
        assert!(!engine.is_running());
    }

    #[test]
    fn update_dispatches_queued_events() {
        let engine = Engine::new(EngineConfig::default());
        let bus = engine.get_event_bus();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_listener = Arc::clone(&hits);
        bus.subscribe(move |_| {
            hits_for_listener.fetch_add(1, Ordering::SeqCst);
        });

        bus.emit(Ping);
        assert_eq!(bus.pending_events(), 1);
        engine.update(0.016);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(bus.pending_events(), 0);
    }

    #[test]
    fn config_defaults_are_sane() {
        let config = EngineConfig::default();
        assert_eq!(config.window_width, 1920);
        assert_eq!(config.window_height, 1080);
        assert_eq!(config.log_level, LogLevel::Info);
    }

    #[test]
    fn startup_and_shutdown_are_idempotent() {
        let engine = Engine::new(EngineConfig::default());
        assert!(engine.initialize());
        assert!(engine.initialize());
        assert!(engine.is_running());

        engine.shutdown();
        engine.shutdown();
        assert!(!engine.is_running());
    }

    #[test]
    fn non_finite_and_negative_frame_times_do_not_poison_timing() {
        let engine = Engine::new(EngineConfig::default());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            engine.update(bad);
            assert_eq!(engine.get_delta_time(), 0.0);
            assert_eq!(engine.get_elapsed_time(), 0.0);
            assert_eq!(engine.get_fps(), 0.0);
        }
        assert_eq!(engine.get_frame_count(), 4);

        // The engine recovers fully on the next valid frame.
        engine.update(0.05);
        assert_eq!(engine.get_delta_time(), 0.05);
        assert!((engine.get_elapsed_time() - 0.05).abs() < 1e-6);
        assert!((engine.get_fps() - 20.0).abs() < 1e-6);
    }

    #[test]
    fn update_accumulates_elapsed_time() {
        let engine = Engine::new(EngineConfig::default());
        engine.update(0.25);
        engine.update(0.25);
        assert!((engine.get_elapsed_time() - 0.5).abs() < 1e-6);

        // Repeated huge (but finite) steps saturate instead of reaching inf.
        engine.update(f32::MAX);
        engine.update(f32::MAX);
        assert!(engine.get_elapsed_time().is_finite());
    }

    #[test]
    fn fps_saturates_for_a_subnormal_frame_time() {
        let engine = Engine::new(EngineConfig::default());
        // Smallest positive subnormal: its reciprocal overflows to infinity.
        let smallest = f32::from_bits(1);
        assert!(!(1.0 / smallest).is_finite());
        engine.update(smallest);
        assert_eq!(engine.get_fps(), f32::MAX);
    }

    #[test]
    fn a_panicking_listener_does_not_break_the_frame() {
        let engine = Engine::new(EngineConfig::default());
        let bus = engine.get_event_bus();
        let hits = Arc::new(AtomicUsize::new(0));

        bus.subscribe(|_| panic!("listener boom"));
        let hits_for_listener = Arc::clone(&hits);
        bus.subscribe(move |_| {
            hits_for_listener.fetch_add(1, Ordering::SeqCst);
        });

        bus.emit(Ping);
        // Must not unwind out of the frame.
        engine.update(0.016);
        assert_eq!(bus.listener_panic_count(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(engine.get_frame_count(), 1);

        // The engine stays usable for the next frame.
        engine.update(0.016);
        assert_eq!(engine.get_frame_count(), 2);
    }
}
