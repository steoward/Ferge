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
            ambient_color_tint: self.ambient_color_tint * (1.0 - t)
                + other.ambient_color_tint * t,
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
            self.current_weather = self.target_weather;
            self.blend_from = self.target_weather.profile();
        }
        self.transition_progress = self.transition_progress.clamp(0.0, 1.0);

        if self.transition_progress < 1.0 {
            let step = if self.transition_duration.is_finite() && self.transition_duration > 0.0 {
                dt / self.transition_duration
            } else {
                // Degenerate duration: complete on the next update.
                1.0
            };
            let next = self.transition_progress + step;
            self.transition_progress = if next.is_finite() {
                next.clamp(0.0, 1.0)
            } else {
                1.0
            };
            if self.transition_progress >= 1.0 {
                self.transition_progress = 1.0;
                self.current_weather = self.target_weather;
                self.blend_from = self.target_weather.profile();
            }
        }

        // Wetness accumulates in rain and dries under direct sun
        let rain_rate = self.blended_profile().rain_rate;

        if rain_rate > 0.05 {
            self.surface_wetness = (self.surface_wetness + rain_rate * 0.1 * dt).min(1.0);
        } else {
            // Evaporation drying rate
            let drying_rate = if self.time.is_daytime() { 0.03 } else { 0.01 };
            self.surface_wetness = (self.surface_wetness - drying_rate * dt).max(0.0);
        }
        self.surface_wetness = self.surface_wetness.clamp(0.0, 1.0);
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
}
