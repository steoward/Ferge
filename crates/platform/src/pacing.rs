//! Native frame pacing and fixed-timestep simulation clock.
//!
//! The Win32 loop decouples the simulation rate from the presentation rate.
//!
//! * the simulation always advances in whole `1 / simulation_hz` steps, which
//!   keeps vehicle handling, drivetrain shifts and script timing deterministic
//!   at 60 Hz, 120 Hz, 144 Hz or uncapped,
//! * presentation is limited by a real sleep + spin deadline on the multimedia
//!   timer,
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
        // The whole token is case-insensitive, like the "unlimited"/"off"
        // words: `60FPS` from a hand-edited file must parse too.
        let normalized = text.trim().to_ascii_lowercase();
        let trimmed = normalized.trim_end_matches("fps").trim_end();
        if trimmed == "unlimited" || trimmed == "off" {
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

/// Smallest rolling statistics window the pacer uses, even when the config
/// asks for fewer samples.
pub const MIN_STATS_WINDOW: usize = 8;

/// Hard upper bound on the rolling statistics window.
///
/// [`PacerConfig::stats_window`] is caller-controlled and may be
/// `usize::MAX`. The window backs a `VecDeque` that [`FramePacer::stats`]
/// sorts on every call, so [`FramePacer::with_config`] clamps it to this value:
/// memory and `stats()` cost stay bounded no matter what the config says.
pub const MAX_STATS_WINDOW: usize = 4096;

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
    ///
    /// Clamped to [`MIN_STATS_WINDOW`]..=[`MAX_STATS_WINDOW`] by
    /// [`FramePacer::with_config`], which stores the effective value; an
    /// absurd request cannot grow the sample deque without bound.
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
    /// Average frame rate over the slowest 1% of the rolling window: the
    /// harsh smoothness metric.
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
        // The window is the only bound on the sample deque and on the sort in
        // `stats()`; store the capped value so every later use is bounded.
        let stats_window = config
            .stats_window
            .clamp(MIN_STATS_WINDOW, MAX_STATS_WINDOW);
        let config = PacerConfig {
            simulation_hz: hz,
            // A zero budget would freeze the simulation and silently drop
            // every frame; treat it as the smallest useful budget.
            max_steps_per_frame: config.max_steps_per_frame.max(1),
            stats_window,
            ..config
        };
        Self {
            fixed_dt: Duration::from_secs_f64(1.0 / hz as f64),
            accumulator: Duration::ZERO,
            last_tick: Instant::now(),
            deadline: Deadline {
                next: Instant::now(),
            },
            frame_times_ms: VecDeque::with_capacity(config.stats_window),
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
        // `Duration + Duration` panics on overflow, and a debugger break or a
        // suspended process can hand the pacer an elapsed time close to
        // `Duration::MAX`, so saturate instead.
        self.accumulator = self.accumulator.saturating_add(elapsed);

        // Exact integer split in nanoseconds, in O(1). A subtraction loop
        // would spin up to `max_steps_per_frame` times for an absurd budget.
        let step_nanos = self.fixed_dt.as_nanos();
        let whole_steps = self
            .accumulator
            .as_nanos()
            .checked_div(step_nanos)
            .unwrap_or(0)
            .min(u32::MAX as u128) as u32;
        let steps = whole_steps.min(self.config.max_steps_per_frame);
        self.accumulator -= self.fixed_dt * steps;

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
        let window = self.config.stats_window;
        if self.frame_times_ms.len() >= window {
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
        // `record_frame_time` never lets the deque exceed the capped window;
        // apply the same bound here so the sort stays bounded even if that
        // invariant is ever broken.
        let len = self.frame_times_ms.len();
        let count = len.min(self.config.stats_window);
        if count == 0 {
            return PacerStats::default();
        }

        let mut samples: Vec<f32> = self
            .frame_times_ms
            .iter()
            .skip(len - count)
            .copied()
            .collect();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let total: f32 = samples.iter().sum();
        let average_ms = total / count as f32;
        let worst = samples[count - 1];

        // 1% low: average the slowest 1% of frames (at least one). Sampling a
        // single nearest-rank percentile can skip the worst frame (101 frames:
        // rank 99 is the second-worst) and then report a 1% low above the
        // average FPS.
        let tail = (((count as f64) * 0.01).ceil() as usize).clamp(1, count);
        let slowest_ms = samples[count - tail..].iter().sum::<f32>() / tail as f32;

        PacerStats {
            frames: self.frames,
            simulation_steps: self.simulation_steps,
            average_fps: if average_ms > 0.0 { 1000.0 / average_ms } else { 0.0 },
            average_frame_ms: average_ms,
            one_percent_low_fps: if slowest_ms > 0.0 { 1000.0 / slowest_ms } else { 0.0 },
            // The rolling window forgets old frames; the all-time worst is
            // tracked separately and must not be discarded by the window.
            worst_frame_ms: worst.max(self.worst_frame_ms),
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
        // The suffix is not a magic lowercase token: a hand-edited file with
        // "60FPS" must not silently keep the default cap.
        assert_eq!(FrameCap::parse("60FPS"), Some(FrameCap::Fps60));
        assert_eq!(FrameCap::parse(" 144 FpS "), Some(FrameCap::Fps144));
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

    #[test]
    fn advance_saturates_instead_of_panicking_on_absurd_elapsed() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        // Leave a partial step in the accumulator, then hand the pacer more
        // time than a `Duration` can hold: the addition must saturate.
        pacer.advance(Duration::from_millis(5));
        let timing = pacer.advance(Duration::MAX);
        assert_eq!(timing.steps, 5);
        assert!(timing.dropped_time > 0.0);
    }

    #[test]
    fn an_absurd_stats_window_does_not_abort_at_construction() {
        // `stats_window` is public config. Pre-allocating the requested
        // length turned a large value into a "capacity overflow" panic (or
        // an allocation abort) before a single frame was measured.
        let mut pacer = FramePacer::with_config(PacerConfig {
            stats_window: usize::MAX,
            ..Default::default()
        });
        pacer.advance(Duration::from_millis(1));
        let stats = pacer.stats();
        assert!(stats.average_frame_ms.is_finite());
        assert!(stats.average_frame_ms > 0.0);
    }

    #[test]
    fn stats_window_is_clamped_to_the_supported_range() {
        for (requested, expected) in [
            (0, MIN_STATS_WINDOW),
            (1, MIN_STATS_WINDOW),
            (240, 240),
            (MAX_STATS_WINDOW, MAX_STATS_WINDOW),
            (MAX_STATS_WINDOW + 1, MAX_STATS_WINDOW),
            (usize::MAX, MAX_STATS_WINDOW),
        ] {
            let pacer = FramePacer::with_config(PacerConfig {
                stats_window: requested,
                ..Default::default()
            });
            assert_eq!(
                pacer.config.stats_window, expected,
                "requested {requested}"
            );
        }
    }

    #[test]
    fn an_absurd_stats_window_stays_capped_through_a_long_run() {
        // The single-frame pin above cannot see the deque grow: run far past
        // the cap and inspect the deque and the derived statistics.
        let mut pacer = FramePacer::with_config(PacerConfig {
            stats_window: usize::MAX,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        assert_eq!(pacer.config.stats_window, MAX_STATS_WINDOW);

        let frames = 100_000usize;
        for i in 0..frames {
            // Alternate 10 ms / 20 ms so the expected window stats are exact.
            let ms = if i % 2 == 0 { 10 } else { 20 };
            pacer.advance(Duration::from_millis(ms));
        }

        assert_eq!(pacer.frame_times_ms.len(), MAX_STATS_WINDOW);
        let stats = pacer.stats();
        assert_eq!(stats.frames, frames as u64);
        // The window holds the last MAX_STATS_WINDOW (even) frames: half
        // 10 ms, half 20 ms. The average is 15 ms and the slowest 1% are all
        // 20 ms frames.
        assert!((stats.average_frame_ms - 15.0).abs() < 1e-3);
        assert!((stats.one_percent_low_fps - 50.0).abs() < 1e-3);
        assert!((stats.worst_frame_ms - 20.0).abs() < 1e-3);
        assert_eq!(stats.late_frames, 0);
    }

    #[test]
    fn zero_step_budget_is_clamped_to_one_step() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            max_steps_per_frame: 0,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        let dt = Duration::from_secs_f64(1.0 / 60.0);
        let timing = pacer.advance(dt);
        // A zero budget would freeze the simulation and drop every frame.
        assert_eq!(timing.steps, 1);
        assert_eq!(timing.dropped_time, 0.0);
    }

    #[test]
    fn advance_splits_a_large_elapsed_exactly() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            max_steps_per_frame: u32::MAX,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        let step = pacer.fixed_dt;
        let timing = pacer.advance(step * 60_000);
        assert_eq!(timing.steps, 60_000);
        assert_eq!(timing.dropped_time, 0.0);
        assert!(timing.alpha.abs() < 1e-6);
    }

    #[test]
    fn one_percent_low_includes_the_worst_frames_and_never_beats_average() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            simulation_hz: 60,
            cap: FrameCap::Unlimited,
            ..Default::default()
        });
        // 100 smooth frames plus one long hitch: the 1% low must be dominated
        // by the hitch instead of sampling a smooth frame next to it.
        for _ in 0..100 {
            pacer.advance(Duration::from_millis(10));
        }
        pacer.advance(Duration::from_millis(1000));

        let stats = pacer.stats();
        assert!(
            stats.one_percent_low_fps < stats.average_fps,
            "1% low {} must not exceed average {}",
            stats.one_percent_low_fps,
            stats.average_fps
        );
        assert!(
            stats.one_percent_low_fps < 5.0,
            "1% low {} must reflect the 1s hitch",
            stats.one_percent_low_fps
        );
    }

    #[test]
    fn worst_frame_ms_survives_the_rolling_window() {
        let mut pacer = FramePacer::with_config(PacerConfig {
            cap: FrameCap::Unlimited,
            stats_window: 8,
            ..Default::default()
        });
        pacer.advance(Duration::from_millis(100));
        for _ in 0..9 {
            pacer.advance(Duration::from_millis(1));
        }
        let stats = pacer.stats();
        // The 100 ms spike has rolled out of the 8-sample window but is still
        // the worst frame the pacer has seen.
        assert!(stats.worst_frame_ms >= 100.0, "worst {}", stats.worst_frame_ms);
    }
}
