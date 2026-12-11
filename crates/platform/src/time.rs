use std::time::{Duration, Instant};

pub struct Timer {
    start: Instant,
    last_frame: Instant,
    delta_time: Duration,
    elapsed: Duration,
    frame_count: u64,
}

impl Timer {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last_frame: now,
            delta_time: Duration::ZERO,
            elapsed: Duration::ZERO,
            frame_count: 0,
        }
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.delta_time = now - self.last_frame;
        self.elapsed = now - self.start;
        self.last_frame = now;
        self.frame_count += 1;
    }

    pub fn delta_time(&self) -> f32 {
        self.delta_time.as_secs_f32()
    }

    pub fn elapsed(&self) -> f32 {
        self.elapsed.as_secs_f32()
    }

    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    pub fn fps(&self) -> f32 {
        if self.elapsed.as_secs_f32() > 0.0 {
            self.frame_count as f32 / self.elapsed.as_secs_f32()
        } else {
            0.0
        }
    }
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}

/// A monotonic stopwatch that can be paused and resumed.
///
/// Unlike [`Timer`], which measures frames for the main loop, a stopwatch is a
/// plain reusable measurement tool: profiling a subsystem, timing an asset
/// load, or accumulating time across several runs.
#[derive(Debug, Default, Clone)]
pub struct Stopwatch {
    started_at: Option<Instant>,
    accumulated: Duration,
}

impl Stopwatch {
    /// Creates a stopped stopwatch at zero.
    pub const fn new() -> Self {
        Self {
            started_at: None,
            accumulated: Duration::ZERO,
        }
    }

    /// Creates a stopwatch that is already running.
    pub fn started() -> Self {
        let mut stopwatch = Self::new();
        stopwatch.start();
        stopwatch
    }

    /// Starts (or resumes) counting. Starting a running stopwatch is a no-op.
    pub fn start(&mut self) {
        if self.started_at.is_none() {
            self.started_at = Some(Instant::now());
        }
    }

    /// Stops counting and banks the elapsed time. Safe to call when stopped.
    pub fn stop(&mut self) {
        if let Some(started_at) = self.started_at.take() {
            self.accumulated += started_at.elapsed();
        }
    }

    /// Stops counting and clears the accumulated time.
    pub fn reset(&mut self) {
        self.started_at = None;
        self.accumulated = Duration::ZERO;
    }

    /// Resets and immediately starts again.
    pub fn restart(&mut self) {
        self.reset();
        self.start();
    }

    pub fn is_running(&self) -> bool {
        self.started_at.is_some()
    }

    /// Total measured time, including the current run if still running.
    pub fn elapsed(&self) -> Duration {
        self.accumulated.saturating_add(
            self.started_at
                .map(|started_at| started_at.elapsed())
                .unwrap_or_default(),
        )
    }

    pub fn elapsed_secs_f32(&self) -> f32 {
        self.elapsed().as_secs_f32()
    }

    pub fn elapsed_secs_f64(&self) -> f64 {
        self.elapsed().as_secs_f64()
    }

    /// Returns the time since the previous lap/reset and starts a new lap.
    ///
    /// While running, the interval and the new lap boundary come from the same
    /// clock reading, so consecutive laps do not lose time. On a stopped
    /// stopwatch this is a pure read: the banked time is returned and kept. A
    /// stopped `lap()` does not start a new lap, so do not sum it together with
    /// laps taken after a later `start()`.
    pub fn lap(&mut self) -> Duration {
        match self.started_at {
            Some(started_at) => {
                let now = Instant::now();
                let lap = self.accumulated.saturating_add(now.duration_since(started_at));
                self.accumulated = Duration::ZERO;
                self.started_at = Some(now);
                lap
            }
            None => self.accumulated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;

    #[test]
    fn stopwatch_accumulates_across_start_and_stop() {
        let mut stopwatch = Stopwatch::new();
        assert!(!stopwatch.is_running());
        assert_eq!(stopwatch.elapsed(), Duration::ZERO);

        stopwatch.start();
        assert!(stopwatch.is_running());
        sleep(Duration::from_millis(2));
        stopwatch.stop();
        assert!(!stopwatch.is_running());
        let first = stopwatch.elapsed();
        assert!(first >= Duration::from_millis(1), "measured {first:?}");

        // Stopped time does not grow.
        sleep(Duration::from_millis(2));
        assert_eq!(stopwatch.elapsed(), first);

        // Resuming accumulates on top of the banked time.
        stopwatch.start();
        sleep(Duration::from_millis(2));
        stopwatch.stop();
        assert!(stopwatch.elapsed() > first);
    }

    #[test]
    fn stopwatch_start_is_idempotent_and_reset_clears() {
        let mut stopwatch = Stopwatch::new();
        stopwatch.start();
        let before = stopwatch.elapsed();
        stopwatch.start();
        assert!(stopwatch.elapsed() >= before);

        stopwatch.reset();
        assert!(!stopwatch.is_running());
        assert_eq!(stopwatch.elapsed(), Duration::ZERO);

        stopwatch.restart();
        assert!(stopwatch.is_running());
        assert!(stopwatch.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn started_constructor_runs_immediately() {
        let stopwatch = Stopwatch::started();
        assert!(stopwatch.is_running());
        sleep(Duration::from_millis(1));
        assert!(stopwatch.elapsed() >= Duration::from_millis(1));
        assert!(stopwatch.elapsed_secs_f64() > 0.0);
        assert!(stopwatch.elapsed_secs_f32() > 0.0);
    }

    #[test]
    fn lap_returns_the_interval_and_keeps_running() {
        let mut stopwatch = Stopwatch::started();
        sleep(Duration::from_millis(2));
        let first = stopwatch.lap();
        assert!(first >= Duration::from_millis(1));
        assert!(stopwatch.is_running());
        assert!(stopwatch.elapsed() < first);
    }

    #[test]
    fn laps_account_for_all_wall_time() {
        let mut stopwatch = Stopwatch::started();
        let wall_start = Instant::now();
        let mut laps = Duration::ZERO;
        for _ in 0..200_000 {
            laps += stopwatch.lap();
        }
        let wall = wall_start.elapsed();
        // The old two-clock-read lap lost ~43 ns per lap (~8.6 ms here).
        assert!(
            wall.saturating_sub(laps) < Duration::from_millis(5),
            "{:?} of {wall:?} lost across laps",
            wall - laps
        );
    }

    #[test]
    fn lap_on_a_stopped_stopwatch_is_a_pure_read() {
        let mut stopwatch = Stopwatch::started();
        sleep(Duration::from_millis(2));
        stopwatch.stop();
        let banked = stopwatch.elapsed();
        assert!(banked >= Duration::from_millis(1));
        assert_eq!(stopwatch.lap(), banked);
        assert_eq!(stopwatch.elapsed(), banked);
        assert_eq!(stopwatch.lap(), banked);
    }

    #[test]
    fn zero_length_intervals_are_non_negative() {
        let mut timer = Timer::new();
        timer.tick();
        timer.tick();
        assert!(timer.delta_time() >= 0.0);
        assert!(timer.fps().is_finite());

        // A never-started stopwatch has nothing banked: a stopped lap is
        // zero and remains a pure read.
        let mut stopwatch = Stopwatch::new();
        assert_eq!(stopwatch.lap(), Duration::ZERO);
        assert_eq!(stopwatch.lap(), Duration::ZERO);
        assert_eq!(stopwatch.elapsed(), Duration::ZERO);
    }

    #[test]
    fn elapsed_and_lap_saturate_instead_of_panicking_on_overflow() {
        // No public path reaches this state quickly (it needs ~5.8e11 years
        // of measured time), but reading the clock must never turn into an
        // overflow panic if it ever does.
        let mut stopwatch = Stopwatch {
            started_at: Some(Instant::now()),
            accumulated: Duration::MAX,
        };
        sleep(Duration::from_millis(1));
        assert_eq!(stopwatch.elapsed(), Duration::MAX);
        assert_eq!(stopwatch.lap(), Duration::MAX);
        assert!(stopwatch.is_running());
    }

    #[test]
    fn timer_counts_frames_and_monotonic_time() {
        let mut timer = Timer::new();
        assert_eq!(timer.frame_count(), 0);
        sleep(Duration::from_millis(2));
        timer.tick();
        assert_eq!(timer.frame_count(), 1);
        assert!(timer.delta_time() >= 0.001);
        let elapsed = timer.elapsed();
        assert!(elapsed > 0.0);
        assert!(timer.fps().is_finite());
        sleep(Duration::from_millis(2));
        timer.tick();
        assert_eq!(timer.frame_count(), 2);
        assert!(timer.elapsed() >= elapsed);
    }
}
