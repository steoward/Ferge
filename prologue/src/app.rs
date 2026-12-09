//! Application shell: window, render loop, system ownership and frame assembly.
//!
//! The binary in `main.rs` only parses arguments and calls [`run`]; everything
//! else lives here so the loop can be exercised without duplicating setup.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ow_math::{Mat4, Vec2, Vec3, Vec4};
use ow_platform::settings::{default_settings_path, EngineSettings};
use ow_platform::NativeWindow;

use crate::{
    actors::ActorState,
    assets::{AssetLibrary, AssetRoots},
    audio::{Audio, Sound},
    camera::{CameraMode, CameraRig},
    fx::Fx,
    geom::MeshBuf,
    hud::{self, HudState},
    input::{InputState, PlayerInput},
    level::{Level, CASH_REQUIRED},
    menu::{key_vkey, MenuAction, MenuFingerprint, PauseMenu},
    mission::{Mission, MissionEvent, Stage},
    render::{CameraView, Renderer},
    smoke::{SmokeRun, DEFAULT_SMOKE_FRAMES},
    ui,
    FIXED_DT,
};

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub assets: Option<PathBuf>,
    /// Exit after this many frames.
    pub frames: Option<u64>,
    /// Drive the game with the scripted input sequence and validate the result.
    pub smoke: bool,
    /// Write one BMP screenshot.
    pub screenshot: Option<PathBuf>,
    /// Start with audio muted.
    pub no_audio: bool,
    /// Show the title card before the mission starts.
    pub splash: bool,
    /// Capture a frame every N frames (debug/observation).
    pub shot_every: Option<u64>,
    /// Base path for periodic captures (`<prefix>_<frame>.bmp`).
    pub shot_prefix: Option<PathBuf>,
    /// Render the opaque scene through the GPU deferred pipeline (default).
    pub gpu_deferred: bool,
    /// Skin characters in the G-buffer vertex shader instead of on the CPU.
    pub gpu_skinning: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            assets: None,
            frames: None,
            smoke: false,
            screenshot: None,
            no_audio: false,
            splash: false,
            shot_every: None,
            shot_prefix: None,
            gpu_deferred: true,
            gpu_skinning: false,
        }
    }
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

pub struct App {
    window: NativeWindow,
    renderer: Renderer,
    assets: AssetLibrary,
    level: Level,
    mission: Mission,
    camera: CameraRig,
    fx: Fx,
    audio: Audio,
    input: InputState,

    frames: u64,
    frame_time_sum: f64,
    last_frame: Instant,

    smoke: Option<SmokeRun>,
    pending_shot: Option<PathBuf>,
    shot_every: Option<u64>,
    shot_prefix: Option<PathBuf>,
    exit_requested: bool,
    print_fps: bool,
    menu: PauseMenu,
    /// Virtual menu cursor, driven by mouse deltas while the menu is open.
    menu_cursor: Option<Vec2>,
    /// Previous left-button state, for edge-triggered menu clicks.
    menu_click_held: bool,
    /// Inputs of the retained pause screen currently on the stack, so the
    /// screen is only rebuilt when something that shapes it changes.
    pause_key: Option<(MenuFingerprint, Vec2)>,
    ui: ui::ScreenStack,
    settings: EngineSettings,
    settings_path: PathBuf,
}

impl App {
    pub fn new(opts: &Options) -> Result<Self, String> {
        let w = if opts.width == 0 { 1280 } else { opts.width };
        let h = if opts.height == 0 { 720 } else { opts.height };

        let window = NativeWindow::new("Ferge - Prologue (Ludendorff 2004)", w, h)?;
        window.init_gl_context()?;
        window.set_vsync(false);

        if let Some((vendor, renderer, version)) = window.get_gl_renderer_info() {
            println!("[GPU] {vendor} | {renderer} | OpenGL {version}");
        }

        let roots = AssetRoots::resolve(opts.assets.as_deref());
        let assets = AssetLibrary::load(roots);

        let base = assets_base(&assets);
        let level = Level::load(&base);

        println!(
            "[LEVEL] source: {} | batches: {} | colliders: {} | markers: {} | triangles: {}",
            level.source,
            level.batches.len(),
            level.colliders.len(),
            level.markers.len(),
            level.total_triangles()
        );

        let renderer = Renderer::new(w, h, &level)?;
        let mut renderer = renderer;
        renderer.use_gpu_deferred = opts.gpu_deferred && renderer.gpu_deferred.is_some();
        renderer.use_gpu_skinning = opts.gpu_skinning;

        let mut assets = assets;
        assets.upload_textures();
        assets.report();
        println!("[ASSETS] model search path:");
        for d in assets.roots.models_dirs() {
            println!(
                "[ASSETS]   {}{}",
                d.display(),
                if d.exists() { "" } else { " (missing)" }
            );
        }

        let mut audio = Audio::new(&Audio::resolve_root(&base), !opts.no_audio);
        println!("[AUDIO] {}", audio.report());

        let settings_path = default_settings_path("Ferge");
        let settings = EngineSettings::load_or_default(&settings_path);
        audio.set_master_volume(if settings.audio.muted {
            0.0
        } else {
            settings.audio.master_volume
        });
        let mut menu = PauseMenu::new(
            settings.audio.master_volume,
            settings.audio.muted,
            settings.input.mouse_sensitivity,
        );
        menu.taa = settings.video.taa;
        menu.invert_y = settings.input.invert_y;
        // Defaults live in code; the file only carries the player's overrides.
        menu.load_bindings(&settings.input.bindings);
        renderer.set_taa_enabled(settings.video.taa);

        let mut input = InputState::new();
        input.set_sensitivity(0.0022 * settings.input.mouse_sensitivity);
        input.set_invert_y(settings.input.invert_y);

        let mission = Mission::with_suv_handling(&level, assets.vehicle_handling("rancherxl"));
        let camera = CameraRig::new();

        let smoke = if opts.smoke {
            Some(SmokeRun::new(
                opts.frames.unwrap_or(DEFAULT_SMOKE_FRAMES),
                opts.screenshot.as_ref().map(|p| p.display().to_string()),
            ))
        } else {
            None
        };

        Ok(Self {
            window,
            renderer,
            assets,
            level,
            mission,
            camera,
            fx: Fx::new(0x9E37_79B9_7F4A_7C15),
            audio,
            input,
            frames: 0,
            frame_time_sum: 0.0,
            last_frame: Instant::now(),
            smoke,
            pending_shot: None,
            shot_every: opts.shot_every,
            shot_prefix: opts.shot_prefix.clone(),
            exit_requested: false,
            print_fps: opts.frames.is_none() && !opts.smoke,
            menu,
            menu_cursor: None,
            menu_click_held: false,
            pause_key: None,
            ui: ui::ScreenStack::new(),
            settings,
            settings_path,
        })
    }

    /// Main loop. Returns the process exit code.
    pub fn run(&mut self, opts: &Options) -> i32 {
        self.window.set_mouse_capture(!opts.smoke);

        if opts.splash && !opts.smoke {
            let (w, h) = self.window.client_size();
            unsafe { hud::draw_title_card(w as f32, h as f32) };
            self.window.swap_buffers();
            std::thread::sleep(Duration::from_millis(700));
        }

        let frame_limit = opts.frames;
        let pace = !opts.smoke && frame_limit.is_none();

        while self.window.process_messages() && self.window.is_open() {
            if self.exit_requested {
                break;
            }

            let input = match self.smoke.as_mut() {
                Some(s) => s.input(&self.mission, &self.level, &self.camera),
                None => self.sample_player_input(),
            };

            self.step(&input);
            self.frames += 1;

            if let Some(s) = self.smoke.as_mut() {
                s.tick();
                s.observe(&self.mission);
                if s.finished(&self.mission) {
                    break;
                }
            }

            if let Some(limit) = frame_limit {
                if self.frames >= limit {
                    break;
                }
            }

            if pace {
                self.pace_frame();
            }
        }

        if !opts.smoke {
            self.persist_settings();
        }

        // One final frame so a screenshot requested on the last simulated frame
        // is captured even when the frame budget ran out first. A smoke run
        // already wrote its own screenshot, so do not overwrite it.
        if self.smoke.is_none() {
            if let Some(path) = opts.screenshot.clone() {
                self.pending_shot = Some(path);
                self.step(&PlayerInput::default());
            }
        }

        if let Some(smoke) = self.smoke.take() {
            let report = smoke.finish();
            println!("[SMOKE] {}", report.summary());
            println!("[SMOKE] stages: {:?}", report.stages);
            if let Some(path) = &report.screenshot {
                println!("[SMOKE] screenshot: {}", path);
            }
            if report.errors.is_empty() {
                println!("[SMOKE] PASS");
                return 0;
            }
            for e in &report.errors {
                eprintln!("[SMOKE] FAIL: {}", e);
            }
            return 1;
        }

        if self.print_fps && self.frames > 0 {
            println!(
                "[PERF] {} frames | avg {:.2} ms",
                self.frames,
                self.frame_time_sum / self.frames as f64 * 1000.0
            );
        }
        0
    }

    /// One simulation + render step.
    pub fn step(&mut self, input: &PlayerInput) {
        let frame_start = Instant::now();
        let dt = FIXED_DT;

        // --- Pause / settings menu ---
        // A smoke run has no interactive user, so window key state must never
        // pause it (a stray Escape used to freeze the simulation).
        let menu_action = if self.smoke.is_some() {
            MenuAction::None
        } else {
            self.menu.update(&self.window)
        };
        // The fade follows the menu's open state, including the frame it
        // closes, so the pause screen can fade out before it is popped.
        self.menu.advance_fade(dt);
        if self.menu.take_dirty() {
            self.settings.audio.master_volume = self.menu.master_volume;
            self.settings.audio.muted = self.menu.muted;
            self.settings.input.mouse_sensitivity = self.menu.sensitivity;
            self.settings.input.invert_y = self.menu.invert_y;
            self.settings.input.bindings = self.menu.binding_overrides().into_iter().collect();
            self.settings.video.taa = self.menu.taa;
            self.renderer.set_taa_enabled(self.menu.taa);
            self.input.set_invert_y(self.menu.invert_y);
            self.persist_settings();
        }
        let master = self.menu.effective_volume();
        self.audio.set_master_volume(master);
        let sensitivity = self.menu.sensitivity;
        self.input.set_sensitivity(0.0022 * sensitivity);
        match menu_action {
            MenuAction::Quit => {
                self.exit_requested = true;
                return;
            }
            MenuAction::RestartCheckpoint => {
                let events = self.mission.restart_from_checkpoint(&mut self.level);
                self.apply_events(events);
                self.camera.set_mode(CameraMode::ThirdPerson);
            }
            MenuAction::Resume | MenuAction::None => {}
        }

        if !self.menu.open {
            // --- Meta input (mission screens) ---
            if self.mission.is_failed() && input.reload {
                let events = self.mission.restart_from_checkpoint(&mut self.level);
                self.apply_events(events);
                self.camera.set_mode(CameraMode::ThirdPerson);
            }
            if self.mission.is_finished() && input.enter_exit {
                self.exit_requested = true;
            }

            // --- Simulation ---
            let mut events: Vec<MissionEvent> = Vec::new();
            if !self.mission.is_failed() {
                self.mission
                    .update(dt, input, &mut self.level, &mut self.camera, &mut events);
            }
            self.mission.tick_script(dt, &mut events);
            self.apply_events(events);

            let focus = self.camera.pivot;
            self.fx.update(dt, focus);
            self.update_audio();
        }

        // --- Frame assembly ---
        self.renderer.begin_frame();
        self.build_dynamic_geometry();

        let view = self.camera.view();
        let (right, up) = camera_basis(&view);
        {
            let snow = self.fx.snow.packed();
            self.renderer.build_snow(snow, right, up);
        }
        self.fx.build(&mut self.renderer.dyn_particles, right, up);

        let env = self.mission.env_for_player();
        let bank_tex = self.assets.texture("bank").map(|t| t.gl_id).unwrap_or(0);
        let snow_tex = self.assets.texture("snow").map(|t| t.gl_id).unwrap_or(0);
        let realbank_tex = self
            .assets
            .texture("realbank")
            .map(|t| t.gl_id)
            .unwrap_or(bank_tex);
        self.renderer
            .render(&view, env, bank_tex, snow_tex, realbank_tex);

        // --- Overlays ---
        let (w, h) = self.window.client_size();
        self.draw_overlays(w, h);
        let viewport = Vec2::new(w as f32, h as f32);
        // Pointer first so a hovered row is rebuilt into the screen this frame.
        self.update_menu_pointer(viewport, input);
        self.sync_pause_screen(viewport);
        if let Some(screen) = self.ui.current() {
            let alpha = if screen.name == "pause" {
                self.menu.fade_alpha()
            } else {
                1.0
            };
            let commands = screen.tree.layout_with_opacity(viewport, alpha);
            unsafe {
                ui::draw_commands(&commands, viewport);
            }
        }

        // Screenshots must be read before the buffer swap.
        let requested = match self.pending_shot.take() {
            Some(p) => Some(p),
            None => self
                .smoke
                .as_mut()
                .and_then(|s| s.wants_screenshot(&self.mission))
                .map(PathBuf::from),
        };
        if let Some(path) = requested {
            self.capture(&path, w, h);
        }

        // Periodic observation captures for playing/debugging the mission.
        if let (Some(prefix), Some(every)) = (&self.shot_prefix, self.shot_every) {
            if every > 0 && self.frames.is_multiple_of(every) {
                let stem = prefix.file_stem().and_then(|s| s.to_str()).unwrap_or("frame");
                let ext = prefix.extension().and_then(|s| s.to_str()).unwrap_or("bmp");
                let path = prefix.with_file_name(format!("{stem}_{:05}.{ext}", self.frames));
                self.capture(&path, w, h);
            }
        }

        self.window.swap_buffers();

        let elapsed = frame_start.elapsed().as_secs_f64();
        self.frame_time_sum += elapsed;
        self.last_frame = frame_start;

        if self.print_fps && self.frames.is_multiple_of(120) {
            self.window.set_title(&format!(
                "Ferge - Prologue | {:.0} FPS | {:?}",
                1.0 / elapsed.max(1e-6),
                self.mission.stage
            ));
        }
    }

    // -- Frame pieces ------------------------------------------------------

    /// Samples the window and resolves the rebindable digital actions
    /// through the menu's live binding map.
    ///
    /// Look and mouse fields still come from [`InputState`]; the binding map
    /// replaces the fixed key table for movement and combat so a rebind takes
    /// effect on the next frame.
    fn sample_player_input(&mut self) -> PlayerInput {
        let mut input = self.input.sample(&self.window);
        let resolved = self.menu.resolve_input(|key| {
            key_vkey(key).is_some_and(|vkey| self.window.is_key_down(vkey))
        });
        input.forward = resolved.forward;
        input.right = resolved.right;
        input.sprint = resolved.sprint;
        input.jump = resolved.jump;
        input.interact = resolved.interact;
        input.reload = resolved.reload;
        input.shoot = resolved.attack;
        input.aim = resolved.aim;
        input
    }

    /// Keeps the retained pause screen in sync with the pause menu.
    ///
    /// The menu opens and closes inside `PauseMenu::update`, so the stack is
    /// reconciled from the current state each frame. The screen is rebuilt
    /// whenever the menu model or viewport changes, and popped once the menu
    /// is closed and its fade-out has finished (Resume/Escape, restart or
    /// quit).
    fn sync_pause_screen(&mut self, viewport: Vec2) {
        if !self.menu.open && self.menu.fade_done() {
            if self.ui.current().is_some_and(|screen| screen.name == "pause") {
                self.ui.pop();
            }
            self.pause_key = None;
            return;
        }
        let restart_enabled = self.mission.stage.is_playing() || self.mission.is_failed();
        let fingerprint = self.menu.fingerprint(restart_enabled);
        if self.pause_key == Some((fingerprint, viewport)) {
            return;
        }
        let model = self.menu.model(restart_enabled);
        let screen = ui::pause_menu_screen(model, viewport);
        if self.ui.current().is_some_and(|current| current.name == "pause") {
            self.ui.pop();
        }
        self.ui.push(screen);
        self.pause_key = Some((fingerprint, viewport));
    }

    /// Drives a virtual menu cursor from the mouse and focuses the hovered row.
    ///
    /// The physical cursor is captured and re-centred during play, so there is
    /// no absolute position to read; the per-frame delta already sampled into
    /// [`PlayerInput`] moves a virtual cursor instead. Hovering focuses a row
    /// and a left click selects it; activation stays on the keyboard.
    fn update_menu_pointer(&mut self, viewport: Vec2, input: &PlayerInput) {
        if !self.menu.open || self.smoke.is_some() {
            self.menu_cursor = None;
            self.menu_click_held = false;
            return;
        }

        let cursor = self
            .menu_cursor
            .get_or_insert(Vec2::new(viewport.x * 0.5, viewport.y * 0.5));
        cursor.x = (cursor.x + input.mouse_dx).clamp(0.0, viewport.x);
        cursor.y = (cursor.y + input.mouse_dy).clamp(0.0, viewport.y);
        let cursor = *cursor;

        let Some(screen) = self.ui.current().filter(|screen| screen.name == "pause") else {
            return;
        };
        let mut focus = ui::FocusState::new(screen.tree.interactive_rects(viewport));
        if focus.focus_at(cursor) {
            self.menu.set_selected(focus.index);
        }

        let held = self.window.is_left_mouse_down();
        if held && !self.menu_click_held {
            if let Some(index) = focus.hit_index(cursor) {
                self.menu.set_selected(index);
            }
        }
        self.menu_click_held = held;
    }

    fn build_dynamic_geometry(&mut self) {
        self.mission.build_actors(
            &mut self.renderer.dyn_actors,
            &mut self.renderer.dyn_textured,
            Some(&mut self.assets),
            self.camera.pos,
            4,
        );
        let assets = &self.assets;
        self.mission
            .car
            .build(&mut self.renderer.dyn_actors, Some(assets));
        for c in &self.mission.police_cars {
            c.build(&mut self.renderer.dyn_actors, Some(assets));
        }
        for p in &self.mission.pursuits {
            p.build(&mut self.renderer.dyn_actors, Some(assets));
        }
        if matches!(self.mission.stage, Stage::TrainCrossing | Stage::Passed) {
            self.mission.train.build(&mut self.renderer.dyn_actors);
        }
        if self.mission.c4_planted && !self.mission.vault_open {
            let p = self.mission.c4_pos;
            let mut m = MeshBuf::new();
            m.aabb(
                p,
                Vec3::new(0.16, 0.11, 0.06),
                Vec4::new(0.14, 0.15, 0.16, 1.0),
                1.0,
            );
            m.aabb(
                p + Vec3::new(0.0, 0.10, 0.0),
                Vec3::new(0.03, 0.02, 0.03),
                Vec4::new(0.95, 0.16, 0.12, 1.0),
                1.0,
            );
            self.renderer
                .dyn_actors
                .append_transformed(&m, &Mat4::IDENTITY, Vec4::ONE);
        }
    }

    fn draw_overlays(&mut self, w: u32, h: u32) {
        unsafe {
            if self.fx.damage_flash > 0.01 {
                self.renderer
                    .draw_screen_flash(self.fx.damage_flash * 0.45, [0.55, 0.02, 0.02, 1.0]);
            }
            if self.fx.flash > 0.01 {
                self.renderer
                    .draw_screen_flash(self.fx.flash * 0.8, [1.0, 0.92, 0.78, 1.0]);
            }

            if self.camera.mode == CameraMode::Cutscene {
                hud::draw_letterbox(w as f32, h as f32, 0.16, [0.0, 0.0, 0.0, 1.0]);
            }

            {
                let state = self.hud_state(w as f32, h as f32);
                hud::draw(&state);
            }

            match self.mission.stage {
                Stage::Passed => hud::draw_mission_passed(
                    w as f32,
                    h as f32,
                    self.mission.total_time,
                    self.mission.cash,
                    self.mission.cops_killed,
                    self.mission.accuracy(),
                ),
                Stage::Failed => hud::draw_mission_failed(
                    w as f32,
                    h as f32,
                    &self.mission.failed_reason,
                    self.mission.last_checkpoint_name,
                ),
                _ => {}
            }

            if self.mission.fade > 0.002 {
                hud::draw_fade(w as f32, h as f32, self.mission.fade);
            }
        }
    }

    fn hud_state(&self, w: f32, h: f32) -> HudState<'_> {
        let in_vehicle = self.mission.in_vehicle;
        let yaw = if in_vehicle {
            self.mission.car.yaw
        } else {
            self.mission.player.actor.yaw
        };
        let crosshair = if self.mission.player.actor.state == ActorState::Aim {
            0.32
        } else {
            0.78
        };

        HudState {
            win_w: w,
            win_h: h,
            objective: &self.mission.objective,
            objective_sub: None,
            subtitle: if self.mission.subtitle.is_empty() {
                None
            } else {
                Some(self.mission.subtitle.as_str())
            },
            money: self.mission.cash,
            money_required: CASH_REQUIRED,
            health: self.mission.player.health,
            max_health: self.mission.player.max_health,
            ammo: self.mission.weapon.reserve,
            magazine: self.mission.weapon.in_magazine,
            weapon: self.mission.hud_weapon(),
            cops_remaining: self.mission.cops_remaining(),
            // The scripted beat owns the wanted level; end screens show none.
            wanted: hud::wanted_stars(self.mission.stage.is_playing(), self.mission.wanted),
            speed_kmh: self.mission.car.speed_kmh(),
            in_vehicle,
            fps: if self.frames > 0 {
                (self.frames as f64 / self.frame_time_sum.max(1e-6)) as f32
            } else {
                0.0
            },
            elapsed: self.mission.total_time,
            crosshair_spread: crosshair,
            show_crosshair: self.camera.mode != CameraMode::Cutscene,
            interact_prompt: self.mission.interact_prompt(),
            heading_deg: (-yaw).to_degrees().rem_euclid(360.0),
            player_yaw: yaw,
            blips: &[],
        }
    }

    fn apply_events(&mut self, events: Vec<MissionEvent>) {
        for e in events {
            match e {
                MissionEvent::Sound(s) => {
                    let position = self.sound_position(s);
                    self.audio.play_at(s, position);
                }
                MissionEvent::Loop(s) => {
                    let position = self.sound_position(s);
                    self.audio.play_loop_at(s, position);
                }
                MissionEvent::StopLoop(s) => self.audio.stop_loop(s),
                MissionEvent::Explosion(pos) => {
                    self.fx.explosion(pos);
                    self.camera.add_shake(0.9);
                }
                MissionEvent::CashBurst(pos) => self.fx.cash_burst(pos),
                MissionEvent::MuzzleFlash(origin, dir) => self.fx.muzzle_smoke(origin, dir),
                MissionEvent::Blood(pos, dir) => self.fx.blood(pos, dir),
                MissionEvent::Impact(pos, n) => self.fx.impact_sparks(pos, n),
                MissionEvent::Shake(a) => self.camera.add_shake(a),
                MissionEvent::Flash(f) => self.fx.flash = (self.fx.flash + f).min(1.0),
                MissionEvent::LevelDirty => self.renderer.upload_level(&self.level),
            }
        }
    }

    /// Writes the settings file, reporting a failure instead of dropping it.
    fn persist_settings(&self) {
        if let Err(err) = self.settings.save(&self.settings_path) {
            eprintln!(
                "[SETTINGS] failed to save {}: {err}",
                self.settings_path.display()
            );
        }
    }

    /// Keeps the mixer's listener on the camera and moving loops on their
    /// emitters.
    fn update_audio(&mut self) {
        let forward = (self.camera.look - self.camera.pos).normalize();
        self.audio.set_listener(self.camera.pos, forward);
        self.audio.update_occlusion(&self.level);

        if let Some(p) = self.nearest_pursuit() {
            self.audio.set_loop_position(Sound::Siren, p);
        }
        if self.mission.c4_planted {
            self.audio.set_loop_position(Sound::Alarm, self.mission.c4_pos);
        }
    }

    fn nearest_pursuit(&self) -> Option<Vec3> {
        let listener = self.camera.pos;
        self.mission
            .pursuits
            .iter()
            .map(|p| p.car.pos())
            .min_by(|a, b| {
                (*a - listener)
                    .length_squared()
                    .partial_cmp(&(*b - listener).length_squared())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    }

    /// World position for a one-shot sound, so gunfire, explosions and the
    /// train are heard from where they happen instead of from the player.
    fn sound_position(&self, s: Sound) -> Option<Vec3> {
        match s {
            // Ambient wind is a non-positional bed.
            Sound::Wind => None,
            Sound::Siren => self
                .nearest_pursuit()
                .or_else(|| Some(self.mission.car.pos())),
            Sound::Alarm => Some(self.mission.c4_pos),
            Sound::Explosion => Some(if self.mission.c4_planted {
                self.mission.c4_pos
            } else {
                self.mission.car.pos()
            }),
            Sound::Impact => Some(if self.mission.in_vehicle {
                self.mission.car.pos()
            } else {
                self.mission.player.position()
            }),
            Sound::Cash => Some(self.mission.player.position()),
            Sound::TrainHorn | Sound::TrainCrash => Some(self.mission.train.pos),
            Sound::Pistol | Sound::Rifle => Some(self.mission.player.eye()),
        }
    }

    fn capture(&self, path: &Path, w: u32, h: u32) {
        unsafe {
            let rgba = hud::read_framebuffer_rgba(w as i32, h as i32);
            match hud::save_rgba_bmp(path, w as i32, h as i32, &rgba) {
                Ok(()) => println!("[SHOT] saved {} ({}x{})", path.display(), w, h),
                Err(e) => eprintln!("[SHOT] failed to write {}: {}", path.display(), e),
            }
        }
    }

    fn pace_frame(&self) {
        let target = Duration::from_secs_f64(1.0 / 60.0);
        let spent = self.last_frame.elapsed();
        if spent < target {
            std::thread::sleep(target - spent);
        }
    }

    pub fn mission(&self) -> &Mission {
        &self.mission
    }

    pub fn level(&self) -> &Level {
        &self.level
    }
}

/// Asset base directory (the parent of `local/`), used for `level.json` + audio.
fn assets_base(assets: &AssetLibrary) -> PathBuf {
    assets
        .roots
        .local
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("prologue/assets"))
}

/// Camera right/up vectors used to billboard particles and snow.
fn camera_basis(view: &CameraView) -> (Vec3, Vec3) {
    let fwd = (view.look - view.pos).normalize();
    let mut right = fwd.cross(Vec3::UP);
    if right.length_squared() < 1e-5 {
        right = Vec3::RIGHT;
    }
    right = right.normalize();
    let up = right.cross(fwd).normalize();
    (right, up)
}

/// Entry point used by `main.rs`.
pub fn run(opts: Options) -> i32 {
    let mut app = match App::new(&opts) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[FATAL] {}", e);
            return 2;
        }
    };
    app.run(&opts)
}
