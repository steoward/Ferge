use ow_math::Vec3;

/// Number of seconds in a full astronomical day.
const SECONDS_PER_DAY: f32 = 86_400.0;

/// 24-hour astronomical clock driving the daylight cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeOfDay {
    pub hours: f32,
    pub minutes: f32,
    pub seconds: f32,
    /// Rate at which in-game time passes relative to real time (e.g. 30.0 = 48 minutes per 24h day).
    pub time_scale: f32,
}

impl Default for TimeOfDay {
    fn default() -> Self {
        Self {
            hours: 12.0, // Start at noon
            minutes: 0.0,
            seconds: 0.0,
            time_scale: 30.0,
        }
    }
}

impl TimeOfDay {
    pub fn new(hours: f32, minutes: f32, seconds: f32) -> Self {
        Self {
            hours,
            minutes,
            seconds,
            time_scale: 30.0,
        }
    }

    /// Advances the in-game clock by real delta time in seconds.
    ///
    /// The update is wrapped in a single step, so any finite `dt` is O(1)
    /// (the old carry loop iterated `dt / 60` times and never terminated for
    /// `dt = inf`). Non-finite `dt` or `time_scale` is ignored instead of
    /// poisoning the clock, and backwards steps wrap through midnight.
    pub fn advance(&mut self, dt: f32) {
        if !dt.is_finite() || !self.time_scale.is_finite() {
            return;
        }

        let scaled = f64::from(dt) * f64::from(self.time_scale);
        if !scaled.is_finite() {
            return;
        }

        let base = f64::from(self.hours) * 3600.0
            + f64::from(self.minutes) * 60.0
            + f64::from(self.seconds);
        let base = if base.is_finite() { base } else { 0.0 };

        let total = (base + scaled).rem_euclid(f64::from(SECONDS_PER_DAY));
        let hours = (total / 3600.0).floor();
        let minutes = ((total - hours * 3600.0) / 60.0).floor();
        let seconds = total - hours * 3600.0 - minutes * 60.0;

        let mut hours = hours as f32;
        let mut minutes = minutes as f32;
        let mut seconds = seconds as f32;
        // The f32 cast can round a value just below 60 up to exactly 60;
        // carry it so the clock fields always stay in range.
        if seconds >= 60.0 {
            seconds = 0.0;
            minutes += 1.0;
        }
        if minutes >= 60.0 {
            minutes = 0.0;
            hours += 1.0;
        }
        if hours >= 24.0 {
            hours = 0.0;
        }

        self.hours = hours;
        self.minutes = minutes;
        self.seconds = seconds;
    }

    /// Total clock time in seconds.
    ///
    /// Accumulated in f64 and saturated to the f32 range so hostile field
    /// values (near `f32::MAX`) cannot overflow to infinity; a NaN clock
    /// reports zero.
    pub fn total_seconds(&self) -> f32 {
        let total = f64::from(self.hours) * 3600.0
            + f64::from(self.minutes) * 60.0
            + f64::from(self.seconds);
        if total.is_nan() {
            return 0.0;
        }
        total.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }

    /// Normalized progress through the day in the range [0.0, 1.0).
    /// 0.0 = 00:00 (Midnight), 0.25 = 06:00 (Sunrise), 0.50 = 12:00 (Noon), 0.75 = 18:00 (Sunset).
    pub fn normalized(&self) -> f32 {
        // Accumulate in f64: the f32 sum overflows for times near f32::MAX.
        let total = f64::from(self.hours) * 3600.0
            + f64::from(self.minutes) * 60.0
            + f64::from(self.seconds);
        if !total.is_finite() {
            return 0.0;
        }
        // `fract` returned a negative fraction for times before midnight;
        // `rem_euclid` keeps the documented [0, 1) range for any finite input.
        let normalized =
            (total.rem_euclid(f64::from(SECONDS_PER_DAY)) / f64::from(SECONDS_PER_DAY)) as f32;
        if normalized < 1.0 {
            normalized
        } else {
            0.0
        }
    }

    pub fn is_daytime(&self) -> bool {
        let norm = self.normalized();
        (0.23..=0.77).contains(&norm)
    }

    pub fn is_nighttime(&self) -> bool {
        !self.is_daytime()
    }

    /// Computes normalized directional vectors for the sun and moon.
    pub fn compute_celestial_vectors(&self) -> (Vec3, Vec3) {
        let norm = self.normalized();
        // Offset so 0.25 (6:00) is sunrise, 0.5 (12:00) is zenith overhead
        let angle = (norm - 0.25) * std::f32::consts::TAU;

        let inclination = 0.35f32; // Axial tilt
        let sun_dir = Vec3::new(-angle.cos(), angle.sin(), angle.cos() * inclination).normalize();

        // Moon orbits directly opposite to the sun
        let moon_dir = (-sun_dir).normalize();

        (sun_dir, moon_dir)
    }
}

/// Weather types reflecting open-world atmospheric states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeatherPreset {
    ExtraSunny,
    Clear,
    Clouds,
    Overcast,
    Rain,
    Thunderstorm,
    Foggy,
    Smog,
}

/// Dynamic atmospheric lighting and post-process parameters calculated per frame.
#[derive(Debug, Clone)]
pub struct AtmosphereState {
    pub sun_direction: Vec3,
    pub moon_direction: Vec3,
    pub sun_color: Vec3,
    pub sun_intensity: f32,
    pub ambient_color: Vec3,
    pub sky_zenith_color: Vec3,
    pub sky_horizon_color: Vec3,
    pub fog_color: Vec3,
    pub fog_density: f32,
    pub fog_start: f32,
    pub fog_end: f32,
    pub rain_intensity: f32,
    pub wind_direction: Vec3,
    pub wind_speed: f32,
    pub surface_wetness: f32,
}

/// Profile values for a specific weather condition.
#[derive(Debug, Clone)]
struct WeatherProfile {
    sun_intensity_mult: f32,
    sun_color_tint: Vec3,
    ambient_color_tint: Vec3,
    fog_density: f32,
    fog_start: f32,
    fog_end: f32,
    rain_rate: f32,
    wind_speed: f32,
}

impl WeatherProfile {
    /// Linear blend between two profiles: `t = 0` is `self`, `t = 1` is `other`.
    fn lerp(&self, other: &WeatherProfile, t: f32) -> WeatherProfile {
        let t = t.clamp(0.0, 1.0);
        WeatherProfile {
            sun_intensity_mult: self.sun_intensity_mult * (1.0 - t) + other.sun_intensity_mult * t,
            sun_color_tint: self.sun_color_tint * (1.0 - t) + other.sun_color_tint * t,
            ambient_color_tint: self.ambient_color_tint * (1.0 - t) + other.ambient_color_tint * t,
            fog_density: self.fog_density * (1.0 - t) + other.fog_density * t,
            fog_start: self.fog_start * (1.0 - t) + other.fog_start * t,
            fog_end: self.fog_end * (1.0 - t) + other.fog_end * t,
            rain_rate: self.rain_rate * (1.0 - t) + other.rain_rate * t,
            wind_speed: self.wind_speed * (1.0 - t) + other.wind_speed * t,
        }
    }
}

impl WeatherPreset {
    fn profile(&self) -> WeatherProfile {
        match self {
            WeatherPreset::ExtraSunny => WeatherProfile {
                sun_intensity_mult: 1.3,
                sun_color_tint: Vec3::new(1.0, 0.98, 0.92),
                ambient_color_tint: Vec3::new(0.35, 0.40, 0.50),
                fog_density: 0.001,
                fog_start: 300.0,
                fog_end: 2500.0,
                rain_rate: 0.0,
                wind_speed: 2.0,
            },
            WeatherPreset::Clear => WeatherProfile {
                sun_intensity_mult: 1.0,
                sun_color_tint: Vec3::new(1.0, 0.95, 0.88),
                ambient_color_tint: Vec3::new(0.30, 0.35, 0.45),
                fog_density: 0.002,
                fog_start: 200.0,
                fog_end: 2000.0,
                rain_rate: 0.0,
                wind_speed: 5.0,
            },
            WeatherPreset::Clouds => WeatherProfile {
                sun_intensity_mult: 0.85,
                sun_color_tint: Vec3::new(0.95, 0.95, 0.95),
                ambient_color_tint: Vec3::new(0.35, 0.38, 0.42),
                fog_density: 0.004,
                fog_start: 150.0,
                fog_end: 1600.0,
                rain_rate: 0.0,
                wind_speed: 8.0,
            },
            WeatherPreset::Overcast => WeatherProfile {
                sun_intensity_mult: 0.50,
                sun_color_tint: Vec3::new(0.80, 0.82, 0.85),
                ambient_color_tint: Vec3::new(0.28, 0.30, 0.32),
                fog_density: 0.008,
                fog_start: 100.0,
                fog_end: 1200.0,
                rain_rate: 0.0,
                wind_speed: 12.0,
            },
            WeatherPreset::Rain => WeatherProfile {
                sun_intensity_mult: 0.35,
                sun_color_tint: Vec3::new(0.70, 0.72, 0.78),
                ambient_color_tint: Vec3::new(0.22, 0.24, 0.28),
                fog_density: 0.015,
                fog_start: 50.0,
                fog_end: 800.0,
                rain_rate: 0.8,
                wind_speed: 18.0,
            },
            WeatherPreset::Thunderstorm => WeatherProfile {
                sun_intensity_mult: 0.20,
                sun_color_tint: Vec3::new(0.55, 0.60, 0.70),
                ambient_color_tint: Vec3::new(0.18, 0.20, 0.25),
                fog_density: 0.025,
                fog_start: 30.0,
                fog_end: 500.0,
                rain_rate: 1.0,
                wind_speed: 30.0,
            },
            WeatherPreset::Foggy => WeatherProfile {
                sun_intensity_mult: 0.40,
                sun_color_tint: Vec3::new(0.85, 0.85, 0.85),
                ambient_color_tint: Vec3::new(0.40, 0.40, 0.40),
                fog_density: 0.040,
                fog_start: 10.0,
                fog_end: 250.0,
                rain_rate: 0.0,
                wind_speed: 1.5,
            },
            WeatherPreset::Smog => WeatherProfile {
                sun_intensity_mult: 0.60,
                sun_color_tint: Vec3::new(0.90, 0.80, 0.65),
                ambient_color_tint: Vec3::new(0.35, 0.32, 0.28),
                fog_density: 0.012,
                fog_start: 80.0,
                fog_end: 900.0,
                rain_rate: 0.0,
                wind_speed: 3.0,
            },
        }
    }
}

/// Tunables of the weather step. [`WeatherRules::CONTRACT`] is what the
/// engine ships; the model-check mutation harness drives the same step with
/// one field changed to prove the reference model does not share these
/// numbers with the implementation.
#[derive(Clone, Copy)]
struct WeatherRules {
    /// Rain rate above which the surface wets instead of drying.
    rain_threshold: f32,
    /// Wetness gained per second per unit rain rate.
    accumulation: f32,
    /// Wetness lost per second in daylight.
    drying_day: f32,
    /// Wetness lost per second at night.
    drying_night: f32,
    /// Multiplier on the transition clock (one = documented speed).
    progress_rate: f32,
    /// Upper bound of the transition clock.
    progress_ceiling: f32,
    /// Bounds of the wetness fraction.
    wetness_floor: f32,
    wetness_ceiling: f32,
}

impl WeatherRules {
    const CONTRACT: Self = Self {
        rain_threshold: 0.05,
        accumulation: 0.1,
        drying_day: 0.03,
        drying_night: 0.01,
        progress_rate: 1.0,
        progress_ceiling: 1.0,
        wetness_floor: 0.0,
        wetness_ceiling: 1.0,
    };
}

/// Complete environment management system simulating day/night and dynamic weather.
pub struct EnvironmentSystem {
    pub time: TimeOfDay,
    pub current_weather: WeatherPreset,
    pub target_weather: WeatherPreset,
    pub transition_duration: f32,
    pub transition_progress: f32,
    pub surface_wetness: f32,
    pub wind_direction: Vec3,
    /// Effective profile at the start of the current transition. It equals
    /// `current_weather.profile()` between transitions and the blended profile
    /// when a transition is retargeted mid-way, so a weather change never
    /// snaps the atmosphere.
    blend_from: WeatherProfile,
    /// Weather-step tunables: [`WeatherRules::CONTRACT`] in production.
    rules: WeatherRules,
}

impl Default for EnvironmentSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvironmentSystem {
    pub fn new() -> Self {
        Self {
            time: TimeOfDay::default(),
            current_weather: WeatherPreset::Clear,
            target_weather: WeatherPreset::Clear,
            transition_duration: 15.0,
            transition_progress: 1.0,
            surface_wetness: 0.0,
            wind_direction: Vec3::new(1.0, 0.0, 0.2).normalize(),
            blend_from: WeatherPreset::Clear.profile(),
            rules: WeatherRules::CONTRACT,
        }
    }

    /// Triggers a smooth weather transition to a new preset over the given duration in seconds.
    ///
    /// Retargeting mid-transition continues from the currently blended profile
    /// instead of snapping to a preset: the blend stays continuous, and only
    /// the transition clock restarts so the new duration is measured from the
    /// moment of the change.
    pub fn set_weather(&mut self, target: WeatherPreset, duration_secs: f32) {
        if self.target_weather == target {
            return;
        }
        // Capture what is actually on screen right now (a blend when a
        // transition is in progress) as the new starting point.
        self.blend_from = self.blended_profile();
        self.target_weather = target;
        // A non-finite duration can never elapse, which used to leave the
        // system transitioning forever. Fall back to the minimum instead.
        self.transition_duration = if duration_secs.is_finite() {
            duration_secs.max(0.1)
        } else {
            0.1
        };
        self.transition_progress = 0.0;
    }

    /// The profile currently displayed: the captured start profile blended
    /// toward `target_weather` by `transition_progress`.
    fn blended_profile(&self) -> WeatherProfile {
        // A hostile `transition_progress` assignment must not turn every
        // colour in the atmosphere into NaN.
        let t = if self.transition_progress.is_finite() {
            self.transition_progress.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.blend_from.lerp(&self.target_weather.profile(), t)
    }

    /// Advances simulation time, weather interpolation, and surface puddle physics.
    pub fn update(&mut self, dt: f32) {
        // Sanitize once: NaN used to stick in `transition_progress` forever
        // (every comparison with NaN is false) and negative steps rewound it.
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.time.advance(dt);

        if !self.surface_wetness.is_finite() {
            self.surface_wetness = 0.0;
        }

        if !self.transition_progress.is_finite() {
            self.transition_progress = 1.0;
        }
        self.transition_progress = self.transition_progress.clamp(0.0, 1.0);

        if self.transition_progress < 1.0 {
            let step = if self.transition_duration.is_finite() && self.transition_duration > 0.0 {
                dt / self.transition_duration * self.rules.progress_rate
            } else {
                // Degenerate duration: complete on the next update.
                1.0
            };
            let next = self.transition_progress + step;
            self.transition_progress = if next.is_finite() {
                next.clamp(0.0, self.rules.progress_ceiling)
            } else {
                1.0
            };
        }

        // A completed transition displays the target exactly, whether it
        // completed by stepping or was forced to 1 through the public field:
        // keep the bookkeeping in sync with what is displayed. The old code
        // only synced inside the stepping branch, so a hostile progress write
        // left `current_weather` naming the previous preset forever.
        if self.transition_progress >= 1.0 {
            self.transition_progress = 1.0;
            self.current_weather = self.target_weather;
            self.blend_from = self.target_weather.profile();
        }

        // Wetness accumulates in rain and dries under direct sun
        let rain_rate = self.blended_profile().rain_rate;

        if rain_rate > self.rules.rain_threshold {
            self.surface_wetness =
                (self.surface_wetness + rain_rate * self.rules.accumulation * dt).min(1.0);
        } else {
            // Evaporation drying rate
            let drying_rate = if self.time.is_daytime() {
                self.rules.drying_day
            } else {
                self.rules.drying_night
            };
            self.surface_wetness = (self.surface_wetness - drying_rate * dt).max(0.0);
        }
        self.surface_wetness = self
            .surface_wetness
            .clamp(self.rules.wetness_floor, self.rules.wetness_ceiling);
    }

    /// Computes the complete evaluated atmosphere state for the current frame.
    pub fn evaluate_atmosphere(&self) -> AtmosphereState {
        let (sun_dir, moon_dir) = self.time.compute_celestial_vectors();

        let profile = self.blended_profile();

        // Interpolate weather factors
        let sun_mult = profile.sun_intensity_mult;
        let sun_tint = profile.sun_color_tint;
        let ambient_tint = profile.ambient_color_tint;
        let fog_density = profile.fog_density;
        let fog_start = profile.fog_start;
        let fog_end = profile.fog_end;
        let rain_intensity = profile.rain_rate;
        let wind_speed = profile.wind_speed;

        // Base sun elevation factor: 0.0 below horizon, 1.0 at zenith
        let sun_elevation = sun_dir.y.max(0.0);
        let sun_intensity = sun_elevation * 1.5 * sun_mult;

        // Golden hour / sunset reddening calculation
        let sunset_factor = (1.0 - (sun_elevation - 0.1).abs() * 5.0).clamp(0.0, 1.0);
        let sunset_tint = Vec3::new(1.0, 0.45, 0.2) * sunset_factor;
        let final_sun_color = (sun_tint + sunset_tint).normalize();

        // Night ambient vs daytime ambient
        let day_ambient = ambient_tint * (0.3 + sun_elevation * 0.7);
        let night_ambient = Vec3::new(0.04, 0.06, 0.12);
        let ambient_color = day_ambient * sun_elevation + night_ambient * (1.0 - sun_elevation);

        // Sky colors
        let sky_zenith = if sun_elevation > 0.05 {
            Vec3::new(0.18, 0.42, 0.85) * (0.4 + sun_elevation * 0.6)
        } else {
            Vec3::new(0.01, 0.02, 0.05)
        };

        let sky_horizon = if sun_elevation > 0.05 {
            Vec3::new(0.65, 0.75, 0.90) * (0.3 + sun_elevation * 0.7) + sunset_tint * 0.6
        } else {
            Vec3::new(0.02, 0.03, 0.07)
        };

        let wind_direction = if self.wind_direction.x.is_finite()
            && self.wind_direction.y.is_finite()
            && self.wind_direction.z.is_finite()
        {
            self.wind_direction
        } else {
            Vec3::ZERO
        };

        let surface_wetness = if self.surface_wetness.is_finite() {
            self.surface_wetness.clamp(0.0, 1.0)
        } else {
            0.0
        };

        AtmosphereState {
            sun_direction: sun_dir,
            moon_direction: moon_dir,
            sun_color: final_sun_color,
            sun_intensity,
            ambient_color,
            sky_zenith_color: sky_zenith,
            sky_horizon_color: sky_horizon,
            fog_color: ambient_color * 1.2,
            fog_density,
            fog_start,
            fog_end,
            rain_intensity,
            wind_direction,
            wind_speed,
            surface_wetness,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_finite_clock(t: &TimeOfDay) {
        assert!(
            t.hours.is_finite(),
            "hours must stay finite, got {}",
            t.hours
        );
        assert!(
            t.minutes.is_finite(),
            "minutes must stay finite, got {}",
            t.minutes
        );
        assert!(
            t.seconds.is_finite(),
            "seconds must stay finite, got {}",
            t.seconds
        );
        assert!(
            (0.0..24.0).contains(&t.hours),
            "hours out of range: {}",
            t.hours
        );
        assert!(
            (0.0..60.0).contains(&t.minutes),
            "minutes out of range: {}",
            t.minutes
        );
        assert!(
            (0.0..60.0).contains(&t.seconds),
            "seconds out of range: {}",
            t.seconds
        );
    }

    fn assert_vec_finite(v: Vec3, what: &str) {
        assert!(
            v.x.is_finite() && v.y.is_finite() && v.z.is_finite(),
            "{what} must stay finite, got {v:?}"
        );
    }

    #[test]
    fn advance_wraps_huge_and_infinite_steps_without_hanging() {
        let mut t = TimeOfDay::new(0.0, 0.0, 0.0);
        t.advance(86_400.0); // exactly one day
        assert!(t.normalized() < 1e-4, "one day must wrap to midnight");

        // The old carry loop iterated dt / 60 times: f32::MAX never returned
        // and inf looped forever.
        t.advance(f32::MAX);
        assert_finite_clock(&t);

        let before = (t.hours, t.minutes, t.seconds);
        t.advance(f32::INFINITY);
        t.advance(f32::NAN);
        assert_eq!(before, (t.hours, t.minutes, t.seconds));
    }

    #[test]
    fn advance_wraps_backwards_and_normalizes_fields() {
        let mut t = TimeOfDay::new(0.0, 10.0, 0.0);
        t.time_scale = 1.0;
        t.advance(-20.0 * 60.0); // 20 minutes before midnight
        assert!((t.hours - 23.0).abs() < 1e-3, "hours = {}", t.hours);
        assert!((t.minutes - 50.0).abs() < 1e-3, "minutes = {}", t.minutes);

        // Out-of-range pub fields are normalized by any step, including zero.
        t.hours = 25.0;
        t.minutes = 61.0;
        t.seconds = 61.0;
        t.advance(0.0);
        assert_finite_clock(&t);
    }

    #[test]
    fn advance_carries_seconds_that_round_up_to_sixty() {
        // 59.999999 s rounds to 60.0 when cast to f32; the clock must carry it
        // instead of exposing an out-of-range seconds field.
        let mut t = TimeOfDay::new(0.0, 59.0, 59.999_999);
        t.advance(0.0);
        assert_finite_clock(&t);

        let mut t = TimeOfDay::new(23.0, 59.0, 59.999_999);
        t.advance(0.0);
        assert_finite_clock(&t);
        assert_eq!(t.hours, 0.0);
        assert_eq!(t.minutes, 0.0);
        assert_eq!(t.seconds, 0.0);
    }

    #[test]
    fn total_seconds_saturates_instead_of_overflowing() {
        let t = TimeOfDay::new(1.0, 2.0, 3.0);
        assert!((t.total_seconds() - 3723.0).abs() < 1e-3);

        let mut t = TimeOfDay::new(f32::MAX, 0.0, 0.0);
        assert_eq!(t.total_seconds(), f32::MAX);
        t.hours = f32::MIN;
        assert_eq!(t.total_seconds(), f32::MIN);
        t.hours = f32::NAN;
        assert_eq!(t.total_seconds(), 0.0);
    }

    #[test]
    fn normalized_is_always_in_unit_range() {
        let mut t = TimeOfDay::new(-1.0, 0.0, 0.0);
        let n = t.normalized();
        assert!((0.0..1.0).contains(&n), "negative time normalized to {n}");

        t.hours = 1e30;
        let n = t.normalized();
        assert!(
            n.is_finite() && (0.0..1.0).contains(&n),
            "huge time normalized to {n}"
        );

        t.hours = f32::MAX;
        let n = t.normalized();
        assert!(
            n.is_finite() && (0.0..1.0).contains(&n),
            "max time normalized to {n}"
        );

        t.hours = f32::NAN;
        assert_eq!(t.normalized(), 0.0);
    }

    #[test]
    fn celestial_vectors_stay_finite_for_hostile_times() {
        let mut t = TimeOfDay::new(f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        let (sun, moon) = t.compute_celestial_vectors();
        assert_vec_finite(sun, "sun direction");
        assert_vec_finite(moon, "moon direction");
        assert!(
            (sun.length() - 1.0).abs() < 1e-3,
            "sun not unit: {}",
            sun.length()
        );

        t.hours = 1e30;
        t.minutes = 0.0;
        t.seconds = 0.0;
        let (sun, moon) = t.compute_celestial_vectors();
        assert_vec_finite(sun, "sun direction at huge time");
        assert_vec_finite(moon, "moon direction at huge time");
    }

    #[test]
    fn non_finite_frame_time_cannot_poison_the_weather_transition() {
        let mut env = EnvironmentSystem::new();
        env.set_weather(WeatherPreset::Rain, 1.0);

        env.update(f32::NAN);
        assert!(env.transition_progress.is_finite());
        assert_eq!(env.transition_progress, 0.0);

        env.update(-5.0); // must not rewind the blend
        assert_eq!(env.transition_progress, 0.0);

        env.update(1.0);
        assert_eq!(env.transition_progress, 1.0);
        assert_eq!(env.current_weather, WeatherPreset::Rain);
    }

    #[test]
    fn non_finite_transition_duration_still_completes() {
        let mut env = EnvironmentSystem::new();
        env.set_weather(WeatherPreset::Foggy, f32::INFINITY);
        assert!(env.transition_duration.is_finite());

        env.update(0.1);
        assert_eq!(env.transition_progress, 1.0);
        assert_eq!(env.current_weather, WeatherPreset::Foggy);
    }

    fn assert_atmosphere_continuous(before: &AtmosphereState, after: &AtmosphereState) {
        assert!(
            (before.sun_intensity - after.sun_intensity).abs() < 1e-4,
            "sun intensity jumped: {} -> {}",
            before.sun_intensity,
            after.sun_intensity
        );
        assert!(
            (before.sun_color - after.sun_color).length() < 1e-5,
            "sun color jumped: {:?} -> {:?}",
            before.sun_color,
            after.sun_color
        );
        assert!(
            (before.ambient_color - after.ambient_color).length() < 1e-5,
            "ambient color jumped: {:?} -> {:?}",
            before.ambient_color,
            after.ambient_color
        );
        assert!(
            (before.fog_density - after.fog_density).abs() < 1e-6,
            "fog density jumped: {} -> {}",
            before.fog_density,
            after.fog_density
        );
        assert!(
            (before.fog_start - after.fog_start).abs() < 1e-3,
            "fog start jumped: {} -> {}",
            before.fog_start,
            after.fog_start
        );
        assert!(
            (before.fog_end - after.fog_end).abs() < 1e-1,
            "fog end jumped: {} -> {}",
            before.fog_end,
            after.fog_end
        );
        assert!(
            (before.rain_intensity - after.rain_intensity).abs() < 1e-6,
            "rain intensity jumped: {} -> {}",
            before.rain_intensity,
            after.rain_intensity
        );
        assert!(
            (before.wind_speed - after.wind_speed).abs() < 1e-4,
            "wind speed jumped: {} -> {}",
            before.wind_speed,
            after.wind_speed
        );
    }

    #[test]
    fn mid_transition_weather_change_keeps_the_blend_continuous() {
        let mut env = EnvironmentSystem::new();
        env.time.hours = 12.0;
        env.set_weather(WeatherPreset::Thunderstorm, 1.0);

        // Retarget on the near side of the halfway point: the old code snapped
        // back to the starting preset here.
        for _ in 0..20 {
            env.update(1.0 / 60.0);
        }
        assert!(env.transition_progress > 0.25 && env.transition_progress < 0.45);
        let before = env.evaluate_atmosphere();
        env.set_weather(WeatherPreset::ExtraSunny, 1.0);
        assert_atmosphere_continuous(&before, &env.evaluate_atmosphere());

        // ... and on the far side, where the old code snapped forward to the
        // previous target.
        for _ in 0..40 {
            env.update(1.0 / 60.0);
        }
        assert!(env.transition_progress > 0.55 && env.transition_progress < 0.80);
        let before = env.evaluate_atmosphere();
        env.set_weather(WeatherPreset::Foggy, 1.0);
        assert_atmosphere_continuous(&before, &env.evaluate_atmosphere());

        // The retargeted transition still reaches the requested preset exactly.
        for _ in 0..120 {
            env.update(1.0 / 60.0);
        }
        assert_eq!(env.transition_progress, 1.0);
        assert_eq!(env.current_weather, WeatherPreset::Foggy);
        let done = env.evaluate_atmosphere();
        let foggy = WeatherPreset::Foggy.profile();
        assert!((done.fog_density - foggy.fog_density).abs() < 1e-6);
        assert!((done.fog_start - foggy.fog_start).abs() < 1e-3);
        assert!((done.fog_end - foggy.fog_end).abs() < 1e-1);
        assert!((done.rain_intensity - foggy.rain_rate).abs() < 1e-6);
        assert!((done.wind_speed - foggy.wind_speed).abs() < 1e-4);
    }

    #[test]
    fn wetness_stays_bounded_under_extreme_frame_times() {
        let mut env = EnvironmentSystem::new();
        env.set_weather(WeatherPreset::Thunderstorm, 0.1);
        env.update(f32::MAX);
        assert!((0.0..=1.0).contains(&env.surface_wetness));

        env.surface_wetness = f32::NAN;
        env.update(f32::NAN);
        assert!(env.surface_wetness.is_finite());
        assert!((0.0..=1.0).contains(&env.surface_wetness));
    }

    #[test]
    fn atmosphere_stays_finite_under_hostile_state() {
        let mut env = EnvironmentSystem::new();
        env.transition_progress = f32::NAN;
        env.surface_wetness = f32::NAN;
        env.wind_direction = Vec3::new(f32::NAN, 0.0, 0.0);
        env.time.hours = f32::NAN;

        let a = env.evaluate_atmosphere();
        assert_vec_finite(a.sun_direction, "sun direction");
        assert_vec_finite(a.moon_direction, "moon direction");
        assert_vec_finite(a.sun_color, "sun color");
        assert_vec_finite(a.ambient_color, "ambient color");
        assert_vec_finite(a.sky_zenith_color, "sky zenith");
        assert_vec_finite(a.sky_horizon_color, "sky horizon");
        assert_vec_finite(a.fog_color, "fog color");
        assert_vec_finite(a.wind_direction, "wind direction");
        assert!(a.sun_intensity.is_finite());
        assert!(a.fog_density.is_finite());
        assert!(a.fog_start.is_finite());
        assert!(a.fog_end.is_finite());
        assert!(a.rain_intensity.is_finite());
        assert!(a.wind_speed.is_finite());
        assert!((0.0..=1.0).contains(&a.surface_wetness));
    }

    // ------------------------------------------------------------------
    // env-fuzz: deterministic model check of the day/night clock and the
    // weather/wetness state machine.
    //
    // A fixed-seed LCG drives a bounded operation sequence (update, raw
    // clock advance, direct field mutation, weather retarget) against an
    // independent reference model: the clock as exact day-seconds in f64,
    // the weather blend as weights over the eight presets, and the puddle
    // wetness as a scalar. After every step the public readouts
    // (`normalized`, `total_seconds`, `evaluate_atmosphere`,
    // `surface_wetness`) are cross-checked against the model. The corpus
    // is a pure function of the seed, so a failure reproduces exactly.
    // ------------------------------------------------------------------

    const PRESETS: [WeatherPreset; 8] = [
        WeatherPreset::ExtraSunny,
        WeatherPreset::Clear,
        WeatherPreset::Clouds,
        WeatherPreset::Overcast,
        WeatherPreset::Rain,
        WeatherPreset::Thunderstorm,
        WeatherPreset::Foggy,
        WeatherPreset::Smog,
    ];

    /// Rain rate and wind speed per preset, written out independently of
    /// `WeatherPreset::profile` so the blend check does not share the table
    /// under test for the values the wetness model depends on.
    const MODEL_RAIN: [f64; 8] = [0.0, 0.0, 0.0, 0.0, 0.8, 1.0, 0.0, 0.0];
    const MODEL_WIND: [f64; 8] = [2.0, 5.0, 8.0, 12.0, 18.0, 30.0, 1.5, 3.0];

    fn preset_index(preset: WeatherPreset) -> usize {
        PRESETS
            .iter()
            .position(|&candidate| candidate == preset)
            .expect("every preset is in PRESETS")
    }

    fn dot_weights(weights: &[f64; 8], values: &[f64; 8]) -> f64 {
        weights.iter().zip(values).map(|(w, v)| w * v).sum()
    }

    /// Fixed-seed LCG: no dependency, identical corpus on every run.
    struct EnvRng(u64);

    impl EnvRng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u32() as usize) % n
        }

        fn unit(&mut self) -> f32 {
            self.next_u32() as f32 / u32::MAX as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.unit()
        }
    }

    /// A scalar from the hostile end of what a public f32 field can hold.
    fn hostile_scalar(rng: &mut EnvRng) -> f32 {
        match rng.below(10) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => f32::MAX,
            4 => f32::MIN,
            5 => f32::MIN_POSITIVE,
            6 => -f32::MIN_POSITIVE,
            7 => 1.0e30,
            8 => -1.0e30,
            _ => rng.range(-100.0, 100.0),
        }
    }

    fn random_dt(rng: &mut EnvRng) -> f32 {
        match rng.below(12) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => f32::MAX,
            4 => -f32::MAX,
            5 => rng.range(-1.0e6, 1.0e6),
            6 => rng.range(-100.0, 0.0),
            7 => 0.0,
            8 => -0.0,
            9 => 1.0 / 60.0,
            10 => rng.range(0.0, 10.0),
            _ => rng.range(-2.0, 2.0),
        }
    }

    fn random_time_scale(rng: &mut EnvRng) -> f32 {
        match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => 0.0,
            3 => -1.0,
            4 => 1.0,
            5 => 30.0,
            6 => 1.0e10,
            _ => rng.range(-100.0, 100.0),
        }
    }

    fn random_duration(rng: &mut EnvRng) -> f32 {
        match rng.below(8) {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => -1.0,
            3 => 0.0,
            4 => 0.05,
            5 => 1.0e9,
            _ => rng.range(0.1, 30.0),
        }
    }

    fn rng_time_field(rng: &mut EnvRng) -> f32 {
        if rng.below(4) == 0 {
            hostile_scalar(rng)
        } else {
            rng.range(-30.0, 30.0)
        }
    }

    /// Reference clock: the exact f64 seconds the public `TimeOfDay` fields
    /// represent. `advance` mirrors the documented contract (a finite step
    /// adds `dt * time_scale` and wraps once; non-finite inputs are
    /// ignored); the stored fields are f32, so the comparison tolerates the
    /// documented representation error instead of demanding bit equality.
    struct ClockModel {
        /// Unwrapped field sum; may be hostile (huge/NaN) after a direct
        /// mutation and is re-wrapped by the next advance.
        raw: f64,
    }

    impl ClockModel {
        fn from_fields(time: &TimeOfDay) -> Self {
            Self {
                raw: f64::from(time.hours) * 3600.0
                    + f64::from(time.minutes) * 60.0
                    + f64::from(time.seconds),
            }
        }

        fn advance(&mut self, dt: f32, time_scale: f32) {
            if !dt.is_finite() || !time_scale.is_finite() {
                return;
            }
            let scaled = f64::from(dt) * f64::from(time_scale);
            let base = if self.raw.is_finite() { self.raw } else { 0.0 };
            self.raw = (base + scaled).rem_euclid(f64::from(SECONDS_PER_DAY));
        }

        /// Wrapped day-seconds; a non-finite field sum reads as zero,
        /// exactly like `TimeOfDay::normalized`.
        fn day(&self) -> f64 {
            if self.raw.is_finite() {
                self.raw.rem_euclid(f64::from(SECONDS_PER_DAY))
            } else {
                0.0
            }
        }
    }

    /// Shortest distance between two points (or two deltas) on the 24h
    /// circle, in seconds.
    fn circular_seconds(a: f64, b: f64) -> f64 {
        let day = f64::from(SECONDS_PER_DAY);
        let diff = (a - b).rem_euclid(day);
        diff.min(day - diff)
    }

    /// Tolerances derived from the f32 clock fields: one advance quantizes
    /// hours (ulp 2^-19 at 24h -> 6.9 ms), minutes (0.23 ms) and seconds
    /// (3.8 us), so the exact f64 model can drift by at most ~7.2 ms per
    /// step since the last exact sync.
    fn clock_tolerance(steps_since_sync: u32) -> f64 {
        0.02 + f64::from(steps_since_sync) * 0.0075
    }

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        if a.is_nan() || b.is_nan() {
            return a.is_nan() && b.is_nan();
        }
        // `a == b` also covers matching infinities, where `a - b` is NaN.
        a == b || (a - b).abs() <= tolerance
    }

    // The weather reference is written from the documented contract, not
    // from the implementation's code.
    //
    // The module docs promise a smooth blend from the displayed weather to
    // the target over `duration` seconds, the target displayed exactly at
    // the end, and puddle wetness that accumulates in rain and evaporates
    // when it is dry - faster in daylight ("dries under direct sun"). Those
    // sentences fix the shape but not the tuning, so the reference states
    // the tuning as a specification in its own units: seconds to soak the
    // road, seconds to dry it. The implementation expresses the same
    // behaviour as per-second rates, so a wrong rate on either side is a
    // diff between two different expressions instead of the same literal
    // edited twice.
    const SOAK_SECONDS: f64 = 10.0;
    const DAY_DRY_SECONDS: f64 = 100.0 / 3.0;
    const NIGHT_DRY_SECONDS: f64 = 100.0;
    /// Rain below this is a trace, not rain: a tenth of the lightest real
    /// shower (the Rain preset's 0.8).
    const TRACE_RAIN: f64 = 0.05;
    /// Minimum transition length installed by `set_weather`.
    const MIN_TRANSITION_SECONDS: f64 = 0.1;

    /// Reference weather state: blend weights over `PRESETS`, transition
    /// progress and surface wetness. `completed` is the last preset a
    /// finished transition displayed - the projection `current_weather`
    /// must equal.
    struct WeatherModel {
        from: [f64; 8],
        target: usize,
        progress: f64,
        duration: f64,
        completed: usize,
        wetness: f64,
    }

    impl WeatherModel {
        fn new() -> Self {
            let mut from = [0.0; 8];
            from[preset_index(WeatherPreset::Clear)] = 1.0;
            Self {
                from,
                target: preset_index(WeatherPreset::Clear),
                progress: 1.0,
                duration: 15.0,
                completed: preset_index(WeatherPreset::Clear),
                wetness: 0.0,
            }
        }

        fn one_hot(index: usize) -> [f64; 8] {
            let mut weights = [0.0; 8];
            weights[index] = 1.0;
            weights
        }

        /// Effective blend weights displayed this frame: linear in progress,
        /// with a hostile progress read as complete.
        fn displayed(&self) -> [f64; 8] {
            let t = if self.progress.is_finite() {
                self.progress.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let target = Self::one_hot(self.target);
            let mut weights = [0.0; 8];
            for (index, weight) in weights.iter_mut().enumerate() {
                *weight = self.from[index] * (1.0 - t) + target[index] * t;
            }
            weights
        }

        /// A weather change re-bases the blend on what is displayed and
        /// restarts the transition clock with the requested duration.
        fn set_weather(&mut self, target: WeatherPreset, duration: f32) {
            let target = preset_index(target);
            if self.target == target {
                return;
            }
            self.from = self.displayed();
            self.target = target;
            self.duration = if duration.is_finite() {
                f64::from(duration).max(MIN_TRANSITION_SECONDS)
            } else {
                MIN_TRANSITION_SECONDS
            };
            self.progress = 0.0;
        }

        /// Advance one frame of `dt` seconds; `daytime` is the clock's
        /// verdict, which only selects the evaporation rate.
        fn update(&mut self, dt: f32, daytime: bool) {
            // A frame is its finite non-negative part: hostile frame times
            // are no-ops, never rewinds or poison.
            let dt = if dt.is_finite() {
                f64::from(dt.max(0.0))
            } else {
                0.0
            };

            // Public fields are repaired to the state they represent: an
            // unusable progress is a transition that cannot continue, and
            // an unusable wetness reads as dry.
            self.progress = if self.progress.is_finite() {
                self.progress.clamp(0.0, 1.0)
            } else {
                1.0
            };
            if !self.wetness.is_finite() {
                self.wetness = 0.0;
            }

            // The transition is a clock: it advances by dt/duration and
            // stops at 1, where the target is displayed exactly.
            if self.progress < 1.0 {
                let rate = if self.duration.is_finite() && self.duration > 0.0 {
                    1.0 / self.duration
                } else {
                    // Degenerate duration: finish on this frame.
                    f64::INFINITY
                };
                self.progress = (self.progress + dt * rate).min(1.0);
            }
            if self.progress >= 1.0 {
                self.progress = 1.0;
                self.completed = self.target;
                self.from = Self::one_hot(self.target);
            }

            // Puddle: a downpour soaks the surface in SOAK_SECONDS; sun and
            // night evaporate it at their own time constants.
            let rain = dot_weights(&self.displayed(), &MODEL_RAIN);
            if rain > TRACE_RAIN {
                self.wetness = (self.wetness + dt * rain / SOAK_SECONDS).min(1.0);
            } else {
                let drying = if daytime {
                    1.0 / DAY_DRY_SECONDS
                } else {
                    1.0 / NIGHT_DRY_SECONDS
                };
                self.wetness = (self.wetness - dt * drying).max(0.0);
            }
            self.wetness = self.wetness.clamp(0.0, 1.0);
        }
    }

    #[derive(Default)]
    struct EnvCounts {
        steps: usize,
        updates: usize,
        raw_advances: usize,
        clock_steps: usize,
        set_times: usize,
        time_scale_mutations: usize,
        set_weathers: usize,
        mid_transition_retargets: usize,
        completions: usize,
        progress_mutations: usize,
        duration_mutations: usize,
        wetness_mutations: usize,
        hostile_mutations: usize,
        rain_steps: usize,
        dry_steps: usize,
        threshold_skips: usize,
        max_clock_drift: f64,
    }

    fn assert_weights(weights: &[f64; 8]) {
        for (index, &weight) in weights.iter().enumerate() {
            assert!(
                weight.is_finite() && (-1.0e-6..=1.0 + 1.0e-6).contains(&weight),
                "blend weight {index} out of range: {weight}"
            );
        }
        let sum: f64 = weights.iter().sum();
        assert!((sum - 1.0).abs() < 1.0e-5, "blend weights sum to {sum}");
    }

    /// `set_weather` only re-bases the blend; it must not move a single
    /// displayed value (the captured start equals what was on screen).
    fn assert_atmosphere_identical(before: &AtmosphereState, after: &AtmosphereState) {
        assert_eq!(before.sun_direction, after.sun_direction, "sun direction");
        assert_eq!(
            before.moon_direction, after.moon_direction,
            "moon direction"
        );
        assert_eq!(before.sun_color, after.sun_color, "sun color");
        assert_eq!(before.sun_intensity, after.sun_intensity, "sun intensity");
        assert_eq!(before.ambient_color, after.ambient_color, "ambient color");
        assert_eq!(
            before.sky_zenith_color, after.sky_zenith_color,
            "sky zenith"
        );
        assert_eq!(
            before.sky_horizon_color, after.sky_horizon_color,
            "sky horizon"
        );
        assert_eq!(before.fog_color, after.fog_color, "fog color");
        assert_eq!(before.fog_density, after.fog_density, "fog density");
        assert_eq!(before.fog_start, after.fog_start, "fog start");
        assert_eq!(before.fog_end, after.fog_end, "fog end");
        assert_eq!(
            before.rain_intensity, after.rain_intensity,
            "rain intensity"
        );
        assert_eq!(
            before.wind_direction, after.wind_direction,
            "wind direction"
        );
        assert_eq!(before.wind_speed, after.wind_speed, "wind speed");
        assert_eq!(
            before.surface_wetness, after.surface_wetness,
            "surface wetness"
        );
    }

    /// At `transition_progress == 1` the blend must be exactly the target
    /// preset, not merely close to it.
    fn assert_final_preset(env: &EnvironmentSystem) {
        let atmosphere = env.evaluate_atmosphere();
        let profile = env.target_weather.profile();
        assert_eq!(atmosphere.rain_intensity, profile.rain_rate);
        assert_eq!(atmosphere.wind_speed, profile.wind_speed);
        assert_eq!(atmosphere.fog_density, profile.fog_density);
        assert_eq!(atmosphere.fog_start, profile.fog_start);
        assert_eq!(atmosphere.fog_end, profile.fog_end);
        let sun_elevation = atmosphere.sun_direction.y.max(0.0);
        assert_eq!(
            atmosphere.sun_intensity,
            sun_elevation * 1.5 * profile.sun_intensity_mult
        );
    }

    /// First disagreement between the implementation's transition
    /// bookkeeping and the model, if any.
    fn progress_disagreement(env: &EnvironmentSystem, model: &WeatherModel) -> Option<String> {
        if !close(f64::from(env.transition_progress), model.progress, 1.0e-4) {
            return Some(format!(
                "progress {} != model {}",
                env.transition_progress, model.progress
            ));
        }
        // At the end of a transition the f32 clock and the f64 model may
        // complete one frame apart (ten f32 0.1 steps sum to exactly 1,
        // while the f64 sum is one ulp below); both orders are legal, so
        // the bookkeeping is only compared while both sides agree on
        // whether the transition is done.
        let env_done = env.transition_progress >= 1.0;
        let model_done = model.progress >= 1.0;
        if env_done == model_done && env.current_weather != PRESETS[model.completed] {
            return Some(format!(
                "current weather {:?} != model {:?}",
                env.current_weather, PRESETS[model.completed]
            ));
        }
        None
    }

    /// First disagreement between the implementation's wetness and the
    /// model, if any. `sanitized` is true when the state came out of
    /// `update`, which promises a bounded wetness; after a direct field
    /// write only the atmosphere readout contract is checked.
    fn wetness_disagreement(
        env: &EnvironmentSystem,
        model: &WeatherModel,
        sanitized: bool,
    ) -> Option<String> {
        // Readout contract: the atmosphere reports the raw field clamped to
        // [0, 1], and a non-finite field as dry.
        let atmosphere = env.evaluate_atmosphere();
        let expected_atmosphere = if env.surface_wetness.is_finite() {
            env.surface_wetness.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if atmosphere.surface_wetness != expected_atmosphere {
            return Some(format!(
                "atmosphere wetness {} != clamped field {}",
                atmosphere.surface_wetness, expected_atmosphere
            ));
        }
        if !sanitized {
            return None;
        }
        if !(env.surface_wetness.is_finite() && (0.0..=1.0).contains(&env.surface_wetness)) {
            return Some(format!(
                "wetness out of range after update: {}",
                env.surface_wetness
            ));
        }
        let rain = dot_weights(&model.displayed(), &MODEL_RAIN);
        // Exactly at the trace threshold f32 and f64 arithmetic may
        // legally pick different branches; everywhere else they must agree.
        if (rain - TRACE_RAIN).abs() <= 1.0e-5 {
            return None;
        }
        if (f64::from(env.surface_wetness) - model.wetness).abs() >= 2.0e-4 {
            return Some(format!(
                "wetness {} != model {} (rain {rain})",
                env.surface_wetness, model.wetness
            ));
        }
        None
    }

    /// Cross-check the public readouts against the model after every step.
    /// `wetness_sanitized` is true when the step ran `update`, which is the
    /// operation that promises a bounded wetness; a direct field write may
    /// leave anything in the raw public field.
    fn check_environment(
        env: &EnvironmentSystem,
        clock: &ClockModel,
        weather: &WeatherModel,
        steps_since_sync: u32,
        wetness_sanitized: bool,
        counts: &mut EnvCounts,
    ) {
        // Clock: always finite and in range, matching the exact model up to
        // the f32 field representation.
        let normalized = env.time.normalized();
        assert!(
            normalized.is_finite() && (0.0..1.0).contains(&normalized),
            "normalized out of [0, 1): {normalized}"
        );
        let actual_day = f64::from(normalized) * f64::from(SECONDS_PER_DAY);
        let drift = circular_seconds(actual_day, clock.day());
        assert!(
            drift <= clock_tolerance(steps_since_sync),
            "clock drifted {drift} s from the model ({steps_since_sync} steps since sync)"
        );
        counts.max_clock_drift = counts.max_clock_drift.max(drift);

        // total_seconds is the unwrapped field sum saturated to f32; its
        // wrapped value must agree with the model.
        let total = env.time.total_seconds();
        assert!(
            total.is_finite(),
            "total_seconds must stay finite, got {total}"
        );
        let expected_total = if clock.raw.is_nan() {
            0.0
        } else {
            clock.raw.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
        };
        let total_drift = circular_seconds(f64::from(total), f64::from(expected_total));
        assert!(
            total_drift <= clock_tolerance(steps_since_sync),
            "total_seconds {total} disagrees with the model {expected_total}"
        );

        // Day/night classification follows the model away from the exact
        // boundaries.
        let model_norm = clock.day() / f64::from(SECONDS_PER_DAY);
        if (model_norm - 0.23).abs() > 1.0e-4 && (model_norm - 0.77).abs() > 1.0e-4 {
            assert_eq!(
                env.time.is_daytime(),
                (0.23..=0.77).contains(&model_norm),
                "day/night classification at {model_norm}"
            );
        }
        assert_ne!(env.time.is_daytime(), env.time.is_nighttime());

        // Atmosphere: every output finite and the blend weights agree with
        // the model.
        let atmosphere = env.evaluate_atmosphere();
        assert_vec_finite(atmosphere.sun_direction, "sun direction");
        assert_vec_finite(atmosphere.moon_direction, "moon direction");
        assert_vec_finite(atmosphere.sun_color, "sun color");
        assert_vec_finite(atmosphere.ambient_color, "ambient color");
        assert_vec_finite(atmosphere.sky_zenith_color, "sky zenith");
        assert_vec_finite(atmosphere.sky_horizon_color, "sky horizon");
        assert_vec_finite(atmosphere.fog_color, "fog color");
        assert_vec_finite(atmosphere.wind_direction, "wind direction");
        assert!(atmosphere.sun_intensity.is_finite());
        assert!(atmosphere.fog_density.is_finite());
        assert!(atmosphere.fog_start.is_finite());
        assert!(atmosphere.fog_end.is_finite());
        assert!(atmosphere.rain_intensity.is_finite());
        assert!(atmosphere.wind_speed.is_finite());
        let sun_length = atmosphere.sun_direction.length();
        assert!(
            (sun_length - 1.0).abs() < 1.0e-4,
            "sun direction not unit: {sun_length}"
        );
        let moon_error = (atmosphere.moon_direction + atmosphere.sun_direction).length();
        assert!(
            moon_error < 1.0e-5,
            "moon must oppose the sun: {moon_error}"
        );

        let weights = weather.displayed();
        assert_weights(&weights);
        let expected_rain = dot_weights(&weights, &MODEL_RAIN);
        assert!(
            (f64::from(atmosphere.rain_intensity) - expected_rain).abs() < 1.0e-5,
            "rain {} != model {expected_rain}",
            atmosphere.rain_intensity
        );
        let expected_wind = dot_weights(&weights, &MODEL_WIND);
        assert!(
            (f64::from(atmosphere.wind_speed) - expected_wind).abs() < 1.0e-4,
            "wind {} != model {expected_wind}",
            atmosphere.wind_speed
        );
        let mut expected_fog = 0.0;
        let mut expected_fog_start = 0.0;
        let mut expected_fog_end = 0.0;
        for (index, &weight) in weights.iter().enumerate() {
            let profile = PRESETS[index].profile();
            expected_fog += weight * f64::from(profile.fog_density);
            expected_fog_start += weight * f64::from(profile.fog_start);
            expected_fog_end += weight * f64::from(profile.fog_end);
        }
        assert!(
            (f64::from(atmosphere.fog_density) - expected_fog).abs() < 1.0e-6,
            "fog density {} != model {expected_fog}",
            atmosphere.fog_density
        );
        assert!(
            (f64::from(atmosphere.fog_start) - expected_fog_start).abs() < 1.0e-2,
            "fog start {} != model {expected_fog_start}",
            atmosphere.fog_start
        );
        assert!(
            (f64::from(atmosphere.fog_end) - expected_fog_end).abs() < 1.0e-1,
            "fog end {} != model {expected_fog_end}",
            atmosphere.fog_end
        );

        if let Some(disagreement) = wetness_disagreement(env, weather, wetness_sanitized) {
            panic!("{disagreement}");
        }
        if wetness_sanitized && (expected_rain - TRACE_RAIN).abs() <= 1.0e-5 {
            counts.threshold_skips += 1;
        }

        // Transition bookkeeping is a projection of the model state.
        if let Some(disagreement) = progress_disagreement(env, weather) {
            panic!("{disagreement}");
        }
    }

    /// One clock-moving operation: the exact model advances and the wrapped
    /// delta must equal `dt * time_scale` (checked only while the starting
    /// fields are a normal clock and the f64 sum is precise enough).
    fn check_clock_step(
        raw_before: f64,
        day_before: f64,
        dt: f32,
        time_scale: f32,
        env: &EnvironmentSystem,
        counts: &mut EnvCounts,
    ) {
        if !(raw_before.is_finite() && (0.0..f64::from(SECONDS_PER_DAY)).contains(&raw_before)) {
            return;
        }
        if !dt.is_finite() || !time_scale.is_finite() {
            return;
        }
        let scaled = f64::from(dt) * f64::from(time_scale);
        // Above this the f64 sum itself cannot represent a sub-second step;
        // the absolute phase check still covers the wrap.
        if !scaled.is_finite() || scaled.abs() > 1.0e13 {
            return;
        }
        let expected = scaled.rem_euclid(f64::from(SECONDS_PER_DAY));
        let day_after = f64::from(env.time.normalized()) * f64::from(SECONDS_PER_DAY);
        let actual = (day_after - day_before).rem_euclid(f64::from(SECONDS_PER_DAY));
        let error = circular_seconds(actual, expected);
        assert!(
            error <= 0.05,
            "a {dt} step at scale {time_scale} moved the clock by {actual} s, model says {expected} s"
        );
        counts.clock_steps += 1;
    }

    /// Invariants of one `EnvironmentSystem::update` call.
    fn check_update_invariants(
        env: &EnvironmentSystem,
        wet_before: f32,
        progress_before: f64,
        counts: &mut EnvCounts,
    ) {
        if env.transition_progress >= 1.0 {
            assert_eq!(env.transition_progress, 1.0);
            assert_eq!(
                env.current_weather, env.target_weather,
                "a completed transition must be recorded as current"
            );
            assert_final_preset(env);
            if progress_before < 1.0 {
                counts.completions += 1;
            }
        }

        // Monotonic wetness response, using the rain rate the system itself
        // branched on (post-update, like the implementation).
        let rain = env.evaluate_atmosphere().rain_intensity;
        if wet_before.is_finite() && (0.0..=1.0).contains(&wet_before) {
            if rain > TRACE_RAIN as f32 {
                assert!(
                    env.surface_wetness >= wet_before,
                    "rain dried the surface: {wet_before} -> {}",
                    env.surface_wetness
                );
                counts.rain_steps += 1;
            } else {
                assert!(
                    env.surface_wetness <= wet_before,
                    "dry weather wetted the surface: {wet_before} -> {}",
                    env.surface_wetness
                );
                counts.dry_steps += 1;
            }
        }
    }

    #[test]
    fn environment_matches_reference_model() {
        const STEPS: usize = 500;

        let mut rng = EnvRng::new(0xE7F0_1D2C_3B4A_5968);
        let mut env = EnvironmentSystem::new();
        let mut clock = ClockModel::from_fields(&env.time);
        let mut weather = WeatherModel::new();
        let mut counts = EnvCounts::default();
        let mut steps_since_sync = 0u32;

        check_environment(&env, &clock, &weather, steps_since_sync, true, &mut counts);

        for _ in 0..STEPS {
            counts.steps += 1;
            let raw_before = clock.raw;
            let day_before = f64::from(env.time.normalized()) * f64::from(SECONDS_PER_DAY);
            let mut sanitized = false;

            match rng.below(100) {
                0..=39 => {
                    let dt = random_dt(&mut rng);
                    let scale = env.time.time_scale;
                    let step = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
                    let wet_before = env.surface_wetness;
                    let progress_before = weather.progress;
                    env.update(dt);
                    clock.advance(step, scale);
                    weather.update(dt, env.time.is_daytime());
                    counts.updates += 1;
                    steps_since_sync += 1;
                    sanitized = true;
                    check_clock_step(raw_before, day_before, step, scale, &env, &mut counts);
                    check_update_invariants(&env, wet_before, progress_before, &mut counts);
                }
                40..=54 => {
                    let dt = random_dt(&mut rng);
                    let scale = env.time.time_scale;
                    env.time.advance(dt);
                    clock.advance(dt, scale);
                    counts.raw_advances += 1;
                    steps_since_sync += 1;
                    check_clock_step(raw_before, day_before, dt, scale, &env, &mut counts);
                }
                55..=62 => {
                    env.time.hours = rng_time_field(&mut rng);
                    env.time.minutes = rng_time_field(&mut rng);
                    env.time.seconds = rng_time_field(&mut rng);
                    clock = ClockModel::from_fields(&env.time);
                    steps_since_sync = 0;
                    counts.set_times += 1;
                    if !(env.time.hours.is_finite()
                        && env.time.minutes.is_finite()
                        && env.time.seconds.is_finite())
                    {
                        counts.hostile_mutations += 1;
                    }
                }
                63..=69 => {
                    env.time.time_scale = random_time_scale(&mut rng);
                    counts.time_scale_mutations += 1;
                }
                70..=84 => {
                    let before = env.evaluate_atmosphere();
                    let mid_transition = env.transition_progress > 0.0
                        && env.transition_progress < 1.0
                        && env.current_weather != env.target_weather;
                    let mut preset = PRESETS[rng.below(PRESETS.len())];
                    if mid_transition && preset == env.target_weather {
                        // Force a real retarget so the continuity check is
                        // not a no-op.
                        preset = PRESETS[(preset_index(preset) + 1) % PRESETS.len()];
                    }
                    let duration = random_duration(&mut rng);
                    env.set_weather(preset, duration);
                    weather.set_weather(preset, duration);
                    let after = env.evaluate_atmosphere();
                    assert_atmosphere_identical(&before, &after);
                    if mid_transition {
                        counts.mid_transition_retargets += 1;
                    }
                    counts.set_weathers += 1;
                }
                85..=89 => {
                    let value = match rng.below(6) {
                        0 => f32::NAN,
                        1 => f32::INFINITY,
                        2 => -1.0,
                        3 => 2.0,
                        4 => rng.range(0.0, 1.0),
                        _ => 1.0,
                    };
                    env.transition_progress = value;
                    weather.progress = f64::from(value);
                    counts.progress_mutations += 1;
                    if !value.is_finite() {
                        counts.hostile_mutations += 1;
                    }
                }
                90..=93 => {
                    let value = match rng.below(5) {
                        0 => f32::NAN,
                        1 => f32::INFINITY,
                        2 => -1.0,
                        3 => 0.0,
                        _ => rng.range(0.1, 60.0),
                    };
                    env.transition_duration = value;
                    weather.duration = f64::from(value);
                    counts.duration_mutations += 1;
                    if !value.is_finite() {
                        counts.hostile_mutations += 1;
                    }
                }
                94..=97 => {
                    let value = match rng.below(6) {
                        0 => f32::NAN,
                        1 => f32::INFINITY,
                        2 => -1.0,
                        3 => 0.5,
                        4 => 1.5,
                        _ => rng.range(0.0, 1.0),
                    };
                    env.surface_wetness = value;
                    weather.wetness = f64::from(value);
                    counts.wetness_mutations += 1;
                    if !value.is_finite() {
                        counts.hostile_mutations += 1;
                    }
                }
                _ => {
                    env.wind_direction = Vec3::new(
                        hostile_scalar(&mut rng),
                        hostile_scalar(&mut rng),
                        hostile_scalar(&mut rng),
                    );
                    counts.hostile_mutations += 1;
                }
            }

            check_environment(
                &env,
                &clock,
                &weather,
                steps_since_sync,
                sanitized,
                &mut counts,
            );
        }

        assert_eq!(counts.steps, STEPS);
        assert!(counts.updates > 100, "corpus: {} updates", counts.updates);
        assert!(
            counts.raw_advances > 30,
            "corpus: {} raw advances",
            counts.raw_advances
        );
        assert!(
            counts.clock_steps > 50,
            "corpus: {} checked clock steps",
            counts.clock_steps
        );
        assert!(
            counts.set_times > 15,
            "corpus: {} time writes",
            counts.set_times
        );
        assert!(
            counts.time_scale_mutations > 15,
            "corpus: {} time-scale writes",
            counts.time_scale_mutations
        );
        assert!(
            counts.set_weathers > 30,
            "corpus: {} weather writes",
            counts.set_weathers
        );
        assert!(
            counts.mid_transition_retargets >= 5,
            "corpus: {} mid-transition retargets",
            counts.mid_transition_retargets
        );
        assert!(
            counts.completions > 10,
            "corpus: {} completed transitions",
            counts.completions
        );
        assert!(
            counts.progress_mutations > 10,
            "corpus: {} progress writes",
            counts.progress_mutations
        );
        assert!(
            counts.duration_mutations > 10,
            "corpus: {} duration writes",
            counts.duration_mutations
        );
        assert!(
            counts.wetness_mutations > 10,
            "corpus: {} wetness writes",
            counts.wetness_mutations
        );
        assert!(
            counts.hostile_mutations > 15,
            "corpus: {} hostile writes",
            counts.hostile_mutations
        );
        assert!(
            counts.rain_steps > 20,
            "corpus: {} rain steps",
            counts.rain_steps
        );
        assert!(
            counts.dry_steps > 20,
            "corpus: {} dry steps",
            counts.dry_steps
        );

        println!(
            "environment model check: {} steps, {} updates, {} raw advances ({} clock steps), {} time writes, {} scale writes, {} weather writes ({} mid-transition retargets, {} completions), {} progress / {} duration / {} wetness / {} hostile writes, {} rain / {} dry steps ({} threshold skips), max clock drift {:.6} s",
            STEPS,
            counts.updates,
            counts.raw_advances,
            counts.clock_steps,
            counts.set_times,
            counts.time_scale_mutations,
            counts.set_weathers,
            counts.mid_transition_retargets,
            counts.completions,
            counts.progress_mutations,
            counts.duration_mutations,
            counts.wetness_mutations,
            counts.hostile_mutations,
            counts.rain_steps,
            counts.dry_steps,
            counts.threshold_skips,
            counts.max_clock_drift,
        );
    }

    // ------------------------------------------------------------------
    // weather-rule mutation harness
    //
    // The model above is only worth its lines if it disagrees with the
    // implementation when the implementation is wrong. Each case below
    // installs the production weather step with exactly one shipped rule
    // changed (`EnvironmentSystem::rules`), runs a scenario that exercises
    // that rule, and requires the independent model to reject the result.
    // A surviving mutant means the model still shares that number with the
    // implementation. The shipped rules are never modified: every case
    // starts from a fresh system, so there is nothing to restore.
    // ------------------------------------------------------------------

    /// Every mutant rule the model must reject: one shipped value changed.
    fn weather_rule_mutants() -> Vec<(&'static str, WeatherRules)> {
        let contract = WeatherRules::CONTRACT;
        vec![
            (
                "rain threshold 0.05 -> 0.06",
                WeatherRules {
                    rain_threshold: 0.06,
                    ..contract
                },
            ),
            (
                "accumulation 0.1 -> 0.2",
                WeatherRules {
                    accumulation: 0.2,
                    ..contract
                },
            ),
            (
                "day drying 0.03 -> 0.02",
                WeatherRules {
                    drying_day: 0.02,
                    ..contract
                },
            ),
            (
                "night drying 0.01 -> 0.02",
                WeatherRules {
                    drying_night: 0.02,
                    ..contract
                },
            ),
            (
                "drying rates swapped",
                WeatherRules {
                    drying_day: 0.01,
                    drying_night: 0.03,
                    ..contract
                },
            ),
            (
                "transition rate x1.5",
                WeatherRules {
                    progress_rate: 1.5,
                    ..contract
                },
            ),
            (
                "transition ceiling 1.0 -> 0.9",
                WeatherRules {
                    progress_ceiling: 0.9,
                    ..contract
                },
            ),
            (
                "wetness ceiling 1.0 -> 0.5",
                WeatherRules {
                    wetness_ceiling: 0.5,
                    ..contract
                },
            ),
            (
                "wetness floor 0.0 -> 0.1",
                WeatherRules {
                    wetness_floor: 0.1,
                    ..contract
                },
            ),
        ]
    }

    /// One frame of the implementation (with `env.rules` installed) mirrored
    /// into the model; returns the first disagreement.
    fn mutant_frame(
        env: &mut EnvironmentSystem,
        model: &mut WeatherModel,
        dt: f32,
    ) -> Option<String> {
        env.update(dt);
        model.update(dt, env.time.is_daytime());
        if let Some(disagreement) = progress_disagreement(env, model) {
            return Some(disagreement);
        }
        wetness_disagreement(env, model, true)
    }

    /// Runs the six scenarios that between them exercise every mutant rule
    /// and returns evidence for the first disagreement, or None when the
    /// model accepted the mutant.
    fn mutation_evidence(rules: WeatherRules) -> Option<String> {
        // A live 10 s transition: progress rate and ceiling.
        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 12.0;
        env.set_weather(WeatherPreset::Rain, 10.0);
        let mut model = WeatherModel::new();
        model.set_weather(WeatherPreset::Rain, 10.0);
        for _ in 0..20 {
            if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
                return Some(format!("live transition: {disagreement}"));
            }
        }

        // Rain at 0.8 * 0.07 = 0.056: just above the trace threshold, which
        // catches the threshold and the accumulation rate.
        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 12.0;
        env.set_weather(WeatherPreset::Rain, 100.0);
        env.transition_progress = 0.06;
        env.surface_wetness = 0.5;
        let mut model = WeatherModel::new();
        model.set_weather(WeatherPreset::Rain, 100.0);
        model.progress = 0.06;
        model.wetness = 0.5;
        if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
            return Some(format!("trace rain: {disagreement}"));
        }

        // Day drying and night drying: the only scenarios that see each
        // evaporation rate on a half-wet surface.
        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 12.0;
        env.surface_wetness = 0.5;
        let mut model = WeatherModel::new();
        model.wetness = 0.5;
        if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
            return Some(format!("day drying: {disagreement}"));
        }

        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 0.0;
        env.surface_wetness = 0.5;
        let mut model = WeatherModel::new();
        model.wetness = 0.5;
        if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
            return Some(format!("night drying: {disagreement}"));
        }

        // A soaked surface in a downpour: the wetness ceiling.
        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 12.0;
        env.set_weather(WeatherPreset::Thunderstorm, 0.1);
        env.transition_progress = 1.0;
        env.surface_wetness = 0.95;
        let mut model = WeatherModel::new();
        model.set_weather(WeatherPreset::Thunderstorm, 0.1);
        model.progress = 1.0;
        model.wetness = 0.95;
        if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
            return Some(format!("wetness ceiling: {disagreement}"));
        }

        // An almost dry road at noon: the wetness floor.
        let mut env = EnvironmentSystem::new();
        env.rules = rules;
        env.time.hours = 12.0;
        env.surface_wetness = 0.005;
        let mut model = WeatherModel::new();
        model.wetness = 0.005;
        if let Some(disagreement) = mutant_frame(&mut env, &mut model, 1.0) {
            return Some(format!("wetness floor: {disagreement}"));
        }

        None
    }

    #[test]
    fn the_reference_model_rejects_every_mutated_weather_rule() {
        let mut survivors = Vec::new();
        for (label, rules) in weather_rule_mutants() {
            match mutation_evidence(rules) {
                Some(evidence) => println!("mutation caught: {label} ({evidence})"),
                None => survivors.push(label),
            }
        }
        assert!(
            survivors.is_empty(),
            "the model accepted mutated implementation rules: {survivors:?}"
        );
    }
}
