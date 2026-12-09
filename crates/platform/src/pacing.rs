//! Native frame pacing and fixed-timestep simulation clock.
//!
//! A browser port is bound to `requestAnimationFrame` and its compositor: the
//! simulation inherits whatever cadence the browser decides to hand out, and a
//! "frame cap" is only a soft request. A native Win32 loop owns the scheduler,
//! so Ferge decouples the simulation rate from the presentation rate here:
//!
//! * the simulation always advances in whole `1 / simulation_hz` steps, which
//!   keeps vehicle handling, drivetrain shifts and script timing deterministic
//!   at 60 Hz, 120 Hz, 144 Hz or uncapped,
//! * presentation is limited by a real sleep + spin deadline on the multimedia
//!   timer, not by a browser callback,
//! * the leftover fraction of a step is exposed as `alpha` so a renderer can
//!   interpolate instead of juddering,
//! * frame statistics include the 1% low, which is what actually makes a game
//!   feel smooth.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Default simulation rate. Matches the authored tick rate of the gameplay
/// systems (vehicle handling, script fibers, mission logic).
pub const DEFAULT_SIMULATION_HZ: u32 = 60;

/// Selectable presentation frame rate caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameCap {
    Fps24,
    Fps30,
    Fps60,
    Fps120,
    Fps144,
    Fps240,
    #[default]
    Unlimited,
}

impl FrameCap {
    pub const ALL: [FrameCap; 7] = [
        FrameCap::Fps24,
        FrameCap::Fps30,
        FrameCap::Fps60,
        FrameCap::Fps120,
        FrameCap::Fps144,
        FrameCap::Fps240,
        FrameCap::Unlimited,
    ];

    /// Cap in frames per second; `0` means uncapped.
    pub fn fps(self) -> u32 {
        match self {
            FrameCap::Fps24 => 24,
            FrameCap::Fps30 => 30,
            FrameCap::Fps60 => 60,
            FrameCap::Fps120 => 120,
            FrameCap::Fps144 => 144,
            FrameCap::Fps240 => 240,
            FrameCap::Unlimited => 0,
        }
    }

    /// Maps an arbitrary FPS value onto the nearest supported cap.
    pub fn from_fps(fps: u32) -> Self {
        match fps {
            0 => FrameCap::Unlimited,
            1..=26 => FrameCap::Fps24,
            27..=44 => FrameCap::Fps30,
            45..=89 => FrameCap::Fps60,
            90..=131 => FrameCap::Fps120,
            132..=191 => FrameCap::Fps144,
            192..=479 => FrameCap::Fps240,
            _ => FrameCap::Unlimited,
        }
    }

    /// Parses `24`, `60fps`, `120`, `unlimited` or `0`.
    pub fn parse(text: &str) -> Option<Self> {
        let trimmed = text.trim().trim_end_matches("fps").trim_end();
        if trimmed.eq_ignore_ascii_case("unlimited") || trimmed.eq_ignore_ascii_case("off") {
            return Some(FrameCap::Unlimited);
        }
        let fps: u32 = trimmed.parse().ok()?;
        Some(FrameCap::from_fps(fps))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FrameCap::Fps24 => "24",
            FrameCap::Fps30 => "30",
            FrameCap::Fps60 => "60",
            FrameCap::Fps120 => "120",
            FrameCap::Fps144 => "144",
            FrameCap::Fps240 => "240",
            FrameCap::Unlimited => "unlimited",
        }
    }

    /// Frame budget, or `None` when uncapped.
    pub fn duration(self) -> Option<Duration> {
        let fps = self.fps();
        if fps == 0 {
            None
        } else {
            Some(Duration::from_secs_f64(1.0 / fps as f64))
        }
    }

    /// Next cap in the list, used by the in-game toggle key.
    pub fn next(self) -> Self {
        let index = FrameCap::ALL.iter().position(|&c| c == self).unwrap_or(0);
        FrameCap::ALL[(index + 1) % FrameCap::ALL.len()]
    }
}

impl std::fmt::Display for FrameCap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameCap::Unlimited => write!(f, "Unlimited"),
            other => write!(f, "{} FPS", other.fps()),
        }
    }
}

/// Tunables for [`FramePacer`].
#[derive(Debug, Clone)]
pub struct PacerConfig {
    /// Presentation cap.
    pub cap: FrameCap,
    /// Simulation rate in Hz. Values below 10 or above 480 are clamped.
    pub simulation_hz: u32,
    /// Upper bound on simulation steps per presented frame; protects against
    /// the "spiral of death" after a debugger break or a disk stall.
    pub max_steps_per_frame: u32,
    /// When a frame deadline is closer than this, spin instead of sleeping.
    pub spin_margin: Duration,
    /// Rolling window used for average / 1% low statistics.
    pub stats_window: usize,
}

impl Default for PacerConfig {
    fn default() -> Self {
        Self {
            cap: FrameCap::Unlimited,
            simulation_hz: DEFAULT_SIMULATION_HZ,
            max_steps_per_frame: 5,
            spin_margin: Duration::from_micros(1200),
            stats_window: 240,
        }
    }
}

/// Result of one [`FramePacer::begin_frame`] call.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameTiming {
    /// Wall-clock time since the previous frame, in seconds (clamped).
    pub real_dt: f32,
    /// Length of a single simulation step, in seconds.
    pub fixed_dt: f32,
    /// How many fixed simulation steps should be executed this frame.
    pub steps: u32,
    /// Fraction of a step already accumulated, in `0.0..1.0`.
    pub alpha: f32,
    /// Backlog discarded this frame because the step budget was exceeded.
    pub dropped_time: f32,
    /// Render-only delta: `fixed_dt * steps + remainder`, safe for cameras.
    pub render_dt: f32,
}

/// Aggregated pacing statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PacerStats {
    pub frames: u64,
    pub simulation_steps: u64,
    pub average_fps: f32,
    pub average_frame_ms: f32,
    /// Second-worst percentile frame rate: the harsh smoothness metric.
    pub one_percent_low_fps: f32,
    pub worst_frame_ms: f32,
    /// Frames that overran the configured cap by more than 50%.
    pub late_frames: u64,
}

struct Deadline {
    next: Instant,
}

/// Fixed-timestep clock plus cap-accurate presentation limiter.
pub struct FramePacer {
    config: PacerConfig,
    fixed_dt: Duration,
    accumulator: Duration,
    last_tick: Instant,
    deadline: Deadline,
    frame_times_ms: VecDeque<f32>,
    frames: u64,
    simulation_steps: u64,
    late_frames: u64,
    worst_frame_ms: f32,
}

impl FramePacer {
    pub fn new(cap: FrameCap) -> Self {
        Self::with_config(PacerConfig {
            cap,
            ..Default::default()
        })
    }

    pub fn with_config(config: PacerConfig) -> Self {
        let hz = config.simulation_hz.clamp(10, 480);
        let config = PacerConfig {
            simulation_hz: hz,
            ..config
        };
        Self {
            fixed_dt: Duration::from_secs_f64(1.0 / hz as f64),
            accumulator: Duration::ZERO,
            last_tick: Instant::now(),
            deadline: Deadline {
                next: Instant::now(),
            },
            frame_times_ms: VecDeque::with_capacity(config.stats_window.max(8)),
            frames: 0,
            simulation_steps: 0,
            late_frames: 0,
            worst_frame_ms: 0.0,
            config,
        }
    }

    pub fn cap(&self) -> FrameCap {
        self.config.cap
    }

    pub fn set_cap(&mut self, cap: FrameCap) {
        self.config.cap = cap;
        self.deadline.next = Instant::now();
    }

    /// Simulation step length in seconds.
    pub fn fixed_dt(&self) -> f32 {
        self.fixed_dt.as_secs_f32()
    }

    pub fn simulation_hz(&self) -> u32 {
        self.config.simulation_hz
    }

    /// Sets the simulation rate and clears the accumulator.
    pub fn set_simulation_hz(&mut self, hz: u32) {
        let hz = hz.clamp(10, 480);
        self.config.simulation_hz = hz;
        self.fixed_dt = Duration::from_secs_f64(1.0 / hz as f64);
        self.accumulator = Duration::ZERO;
    }

    /// Measures the elapsed wall-clock time, then splits it into fixed steps.
    pub fn begin_frame(&mut self) -> FrameTiming {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        self.advance(elapsed.min(Duration::from_millis(250)))
    }

    /// Deterministic step split used by [`Self::begin_frame`] and by tests.
    pub fn advance(&mut self, elapsed: Duration) -> FrameTiming {
        self.accumulator += elapsed;

        let mut steps = 0u32;
        while self.accumulator >= self.fixed_dt && steps < self.config.max_steps_per_frame {
            self.accumulator -= self.fixed_dt;
            steps += 1;
        }

        let mut dropped_time = 0.0;
        if self.accumulator >= self.fixed_dt {
            // Still behind after the step budget: drop the backlog instead of
            // letting it compound into a permanent slow-motion state.
            dropped_time = self.accumulator.as_secs_f32();
            self.accumulator = Duration::ZERO;
        }

        let alpha = if self.fixed_dt.is_zero() {
            0.0
        } else {
            (self.accumulator.as_secs_f64() / self.fixed_dt.as_secs_f64()) as f32
        };

        let real_dt = elapsed.as_secs_f32();
        self.frames += 1;
        self.simulation_steps += steps as u64;
        self.record_frame_time(real_dt * 1000.0);

        FrameTiming {
            real_dt,
            fixed_dt: self.fixed_dt(),
            steps,
            alpha,
            dropped_time,
            render_dt: self.fixed_dt() * steps as f32 + alpha * self.fixed_dt(),
        }
    }

    fn record_frame_time(&mut self, ms: f32) {
        if ms > self.worst_frame_ms {
            self.worst_frame_ms = ms;
        }
        if let Some(target) = self.config.cap.duration() {
            if ms > target.as_secs_f32() * 1500.0 {
                self.late_frames += 1;
            }
        }
        let window = self.config.stats_window.max(8);
        if self.frame_times_ms.len() == window {
            self.frame_times_ms.pop_front();
        }
        self.frame_times_ms.push_back(ms);
    }

    /// Sleeps (or spins) until the next presentation deadline.
    ///
    /// Call once per presented frame, after the swap. Uncapped pacing is a
    /// no-op. The deadline advances by the exact frame budget, so the average
    /// rate stays locked instead of drifting by the cost of the sleep call.
    pub fn end_frame(&mut self) {
        let now = Instant::now();
        // Re-anchor if the loop fell far behind (window drag, breakpoint, ...).
        if now.saturating_duration_since(self.deadline.next) > Duration::from_millis(250) {
            self.deadline.next = now;
        }

        let target = match self.config.cap.duration() {
            Some(target) => target,
            None => {
                self.deadline.next = now;
                return;
            }
        };

        self.deadline.next += target;
        let wake_at = self.deadline.next;

        if wake_at > now {
            let remaining = wake_at - now;
            if remaining > self.config.spin_margin {
                std::thread::sleep(remaining - self.config.spin_margin);
            }
            while Instant::now() < wake_at {
                std::hint::spin_loop();
            }
        }
    }

    /// Clears the accumulator, deadlines and rolling statistics.
    pub fn reset(&mut self) {
        self.accumulator = Duration::ZERO;
        self.last_tick = Instant::now();
        self.deadline.next = Instant::now();
        self.frame_times_ms.clear();
        self.frames = 0;
        self.simulation_steps = 0;
        self.late_frames = 0;
        self.worst_frame_ms = 0.0;
    }

    /// Derived statistics; sorting happens here, not in the hot path.
    pub fn stats(&self) -> PacerStats {
        let count = self.frame_times_ms.len();
        if count == 0 {
            return PacerStats::default();
        }

        let mut samples: Vec<f32> = self.frame_times_ms.iter().copied().collect();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let total: f32 = samples.iter().sum();
        let average_ms = total / count as f32;
        let worst = samples[count - 1];
        let p99_index = ((count as f32 * 0.99).ceil() as usize).saturating_sub(1).min(count - 1);
        let p99_ms = samples[p99_index].max(0.001);

        PacerStats {
            frames: self.frames,
            simulation_steps: self.simulation_steps,
            average_fps: if average_ms > 0.0 { 1000.0 / average_ms } else { 0.0 },
            average_frame_ms: average_ms,
            one_percent_low_fps: 1000.0 / p99_ms,
            worst_frame_ms: worst,
            late_frames: self.late_frames,
        }
    }
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new(FrameCap::Unlimited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_cap_round_trips_through_parse_and_str() {
        for cap in FrameCap::ALL {
            assert_eq!(FrameCap::parse(cap.as_str()), Some(cap), "{cap:?}");
        }
        assert_eq!(FrameCap::parse("60fps"), Some(FrameCap::Fps60));
        assert_eq!(FrameCap::parse(" off "), Some(FrameCap::Unlimited));
        assert_eq!(FrameCap::parse("bogus"), None);
        assert_eq!(FrameCap::parse(""), None);
    }

    #[test]
    fn frame_cap_next_cycles_through_all_values() {
        let mut cap = FrameCap::Fps24;
        for _ in 0..FrameCap::ALL.len() {
            cap = cap.next();
        }
        assert_eq!(cap, FrameCap::Fps24);
    }

    #[test]
    fn frame_cap_durations_and_fps() {
        let budget = FrameCap::Fps60.duration().unwrap();
        assert!((budget.as_secs_f64() - 1.0 / 60.0).abs() < 1e-9);
        assert_eq!(FrameCap::Unlimited.duration(), None);
        assert_eq!(FrameCap::Fps144.fps(), 144);
        assert_eq!(FrameCap::Unlimited.fps(), 0);
    }

    #[test]
    fn advance_splits_time_into_fixed_steps() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        let dt = Duration::from_secs_f64(1.0 / 60.0);

        let first = pacer.advance(dt);
        assert_eq!(first.steps, 1);
        assert!(first.alpha.abs() < 1e-4);
        assert_eq!(first.dropped_time, 0.0);
        assert!((first.fixed_dt - 1.0 / 60.0).abs() < 1e-6);

        let half = dt / 2;
        let first_half = pacer.advance(half);
        assert_eq!(first_half.steps, 0);
        assert!((first_half.alpha - 0.5).abs() < 1e-3);

        // The two halves add up to exactly one step (no Duration truncation).
        let completed = pacer.advance(dt - half);
        assert_eq!(completed.steps, 1);
        assert!(completed.alpha.abs() < 1e-4);
    }

    #[test]
    fn advance_drops_backlog_beyond_the_step_budget() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            max_steps_per_frame: 5,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        let dt = Duration::from_secs_f64(1.0 / 60.0);
        let timing = pacer.advance(dt * 7);
        assert_eq!(timing.steps, 5);
        // Seven steps arrived, five ran, the remaining two are dropped.
        assert!((timing.dropped_time - 2.0 * dt.as_secs_f32()).abs() < 1e-4);
        // The accumulator is empty afterwards, so the next frame is normal.
        let next = pacer.advance(dt);
        assert_eq!(next.steps, 1);
        assert_eq!(next.dropped_time, 0.0);
    }

    #[test]
    fn simulation_hz_is_clamped() {
        let low = FramePacer::with_config(PacerConfig {
            simulation_hz: 1,
            ..Default::default()
        });
        assert_eq!(low.simulation_hz(), 10);

        let high = FramePacer::with_config(PacerConfig {
            simulation_hz: 10_000,
            ..Default::default()
        });
        assert_eq!(high.simulation_hz(), 480);

        let mut pacer = FramePacer::new(FrameCap::Fps60);
        pacer.set_simulation_hz(120);
        assert_eq!(pacer.simulation_hz(), 120);
        assert!((pacer.fixed_dt() - 1.0 / 120.0).abs() < 1e-6);
    }

    #[test]
    fn stats_track_frames_and_steps() {
        let mut pacer = FramePacer::new(FrameCap::Unlimited);
        let dt = Duration::from_secs_f64(1.0 / 60.0);
        pacer.advance(dt);
        pacer.advance(dt);

        let stats = pacer.stats();
        assert_eq!(stats.frames, 2);
        assert_eq!(stats.simulation_steps, 2);
        assert!(stats.average_frame_ms > 0.0);
        assert!(stats.one_percent_low_fps > 0.0);
        assert_eq!(stats.worst_frame_ms, stats.average_frame_ms);
        assert_eq!(stats.late_frames, 0);

        pacer.reset();
        assert_eq!(pacer.stats(), PacerStats::default());
    }

    #[test]
    fn late_frames_count_only_with_a_cap() {
        let mut capped = FramePacer::new(FrameCap::Fps60);
        capped.advance(Duration::from_millis(100));
        assert_eq!(capped.stats().late_frames, 1);

        let mut uncapped = FramePacer::new(FrameCap::Unlimited);
        uncapped.advance(Duration::from_millis(100));
        assert_eq!(uncapped.stats().late_frames, 0);
    }
}
