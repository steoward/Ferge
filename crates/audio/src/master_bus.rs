//! Master-bus DSP: a three-band biquad EQ, a feed-forward compressor and a
//! soft limiter.
//!
//! Design notes:
//!
//! - Coefficients are designed, validated and evaluated in `f64`; filter and
//!   envelope state is `f64` too, and only the I/O is `f32`. At low
//!   `frequency / sample_rate` ratios the normalised coefficients are
//!   differences of near-equal values, and `f32` rounding used to swamp the
//!   response (a 10 Hz shelf at 192 kHz could be 10x off).
//! - Every section is bypassed by default. A bypassed section returns its
//!   input untouched, but it keeps advancing its internal state and fades
//!   between dry and filtered over a few milliseconds, so toggling cannot
//!   click. The mixer's final hard clamp stays as the last guard.

/// Sample rate assumed when a caller supplies an unusable one.
const FALLBACK_SAMPLE_RATE: f32 = 48_000.0;
/// Rates below this cannot carry a 10 Hz band under Nyquist, so they are
/// raised to it; absurdly high rates are capped like the reverb's.
const MIN_SAMPLE_RATE: f32 = 22.05;
const MAX_SAMPLE_RATE: f32 = 768_000.0;
/// Lowest centre frequency an EQ band accepts.
const MIN_FREQUENCY_HZ: f32 = 10.0;
/// Largest EQ boost or cut, in dB.
const MAX_GAIN_DB: f32 = 24.0;
/// Q range accepted by the EQ. Shelves interpret Q as the shelf slope, which
/// is only meaningful up to [`MAX_SHELF_Q`].
const MIN_Q: f32 = 0.1;
const MAX_Q: f32 = 20.0;
const MAX_SHELF_Q: f32 = 2.0;
/// Length of the dry/wet fade applied when a band is enabled or disabled.
const FADE_SAMPLES: f32 = 64.0;
/// The limiter's default soft-knee threshold.
const DEFAULT_LIMITER_THRESHOLD: f32 = 0.8;
/// The soft knee is capped strictly below the final guard so it never
/// degenerates into the hard clamp.
const LIMITER_CEILING: f64 = 1.0 - 1.0e-6;

fn sanitize_sample_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate.clamp(MIN_SAMPLE_RATE, MAX_SAMPLE_RATE)
    } else {
        FALLBACK_SAMPLE_RATE
    }
}

fn sanitize_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

/// `value` clamped into `min..=max`; non-finite values become `fallback`.
fn sanitize_range(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Keeps a sample finite: NaN becomes silence, infinities saturate to the
/// largest magnitude instead of dropping out.
fn saturate(sample: f32) -> f32 {
    if sample.is_nan() {
        0.0
    } else {
        sample.clamp(-f32::MAX, f32::MAX)
    }
}

/// Casts a wide accumulator back to `f32` without ever producing a non-finite
/// value.
fn saturate_f64(sample: f64) -> f32 {
    if sample.is_nan() {
        0.0
    } else {
        sample.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
    }
}

/// The three EQ sections, processed in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EqBand {
    LowShelf,
    Peak,
    HighShelf,
}

impl EqBand {
    /// Every band in processing order.
    pub const ALL: [EqBand; 3] = [EqBand::LowShelf, EqBand::Peak, EqBand::HighShelf];

    /// Index into a per-band array.
    pub const fn index(self) -> usize {
        match self {
            EqBand::LowShelf => 0,
            EqBand::Peak => 1,
            EqBand::HighShelf => 2,
        }
    }

    fn default_frequency_hz(self) -> f32 {
        match self {
            EqBand::LowShelf => 200.0,
            EqBand::Peak => 1_000.0,
            EqBand::HighShelf => 4_000.0,
        }
    }
}

/// Normalised biquad coefficients (`a0` has already been divided out),
/// evaluated at `f64` precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoefficients {
    /// Pass-through coefficients.
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Magnitude of the frequency response at `frequency_hz`.
    ///
    /// Evaluated in `f64` from the same coefficients the filter processes
    /// with, so it agrees with the measured time-domain response.
    pub fn magnitude_at(&self, frequency_hz: f32, sample_rate: f32) -> f32 {
        let sample_rate = sanitize_sample_rate(sample_rate);
        let frequency = sanitize_range(frequency_hz, 0.0, sample_rate * 0.5, 0.0) as f64;
        let sample_rate = sample_rate as f64;
        let w = std::f64::consts::TAU * frequency / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
        let numerator_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let numerator_im = -(self.b1 * sin_w + self.b2 * sin_2w);
        let denominator_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let denominator_im = -(self.a1 * sin_w + self.a2 * sin_2w);
        let numerator = numerator_re.hypot(numerator_im);
        let denominator = denominator_re.hypot(denominator_im);
        if denominator > 1.0e-12 {
            (numerator / denominator) as f32
        } else {
            0.0
        }
    }

    /// Radius of the furthest pole of `z^2 + a1*z + a2`.
    fn pole_radius(&self) -> f64 {
        let discriminant = self.a1 * self.a1 - 4.0 * self.a2;
        if discriminant >= 0.0 {
            let root = discriminant.sqrt();
            let first = (-self.a1 + root) * 0.5;
            let second = (-self.a1 - root) * 0.5;
            first.abs().max(second.abs())
        } else {
            // Complex pair: both poles share the radius sqrt(a2).
            self.a2.abs().sqrt()
        }
    }

    /// Keeps a design usable instead of silently discarding the band.
    ///
    /// Non-finite coefficients are the only unrecoverable case and fall back
    /// to identity. Poles outside the unit circle are scaled radially into
    /// the disk (a ~1e-6 margin), which barely changes an otherwise valid
    /// near-unit design.
    fn stabilized(self) -> Self {
        let finite = [self.b0, self.b1, self.b2, self.a1, self.a2]
            .iter()
            .all(|coefficient| coefficient.is_finite());
        if !finite {
            return Self::IDENTITY;
        }
        let radius = self.pole_radius();
        if radius >= 1.0 {
            let scale = (1.0 - 1.0e-6) / radius;
            return Self {
                b0: self.b0,
                b1: self.b1,
                b2: self.b2,
                a1: self.a1 * scale,
                a2: self.a2 * scale * scale,
            };
        }
        self
    }
}

/// One EQ section: RBJ cookbook coefficients, per-channel state and a bypass.
///
/// The filter state always tracks the input and the dry/wet mix ramps over
/// [`FADE_SAMPLES`] when the section is toggled, following the mixer
/// [`crate::mixer::LowPass`] house pattern of never freezing on bypass.
#[derive(Debug, Clone)]
pub struct Biquad {
    band: EqBand,
    sample_rate: f32,
    coefficients: BiquadCoefficients,
    /// Transposed direct form II state, one `(z1, z2)` pair per channel.
    state: [[f64; 2]; 2],
    /// Dry/wet blend: `0` returns the input, `1` the filtered signal.
    mix: f32,
    enabled: bool,
    frequency_hz: f32,
    gain_db: f32,
    q: f32,
}

impl Biquad {
    /// A bypassed section with flat settings.
    pub fn new(band: EqBand, sample_rate: f32) -> Self {
        let mut biquad = Self {
            band,
            sample_rate: sanitize_sample_rate(sample_rate),
            coefficients: BiquadCoefficients::IDENTITY,
            state: [[0.0; 2]; 2],
            mix: 0.0,
            enabled: false,
            frequency_hz: band.default_frequency_hz(),
            gain_db: 0.0,
            q: std::f32::consts::FRAC_1_SQRT_2,
        };
        let (frequency, gain, q) = (biquad.frequency_hz, biquad.gain_db, biquad.q);
        biquad.configure(frequency, gain, q);
        biquad
    }

    pub fn band(&self) -> EqBand {
        self.band
    }

    /// Sampling rate in Hz, clamped to a usable range (see
    /// [`Self::new`]'s documentation of the module constants).
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn frequency_hz(&self) -> f32 {
        self.frequency_hz
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn q(&self) -> f32 {
        self.q
    }

    /// The designed coefficients. [`BiquadCoefficients::IDENTITY`] means the
    /// band is inert; that only happens for a non-finite design, which the
    /// clamped public configuration path cannot produce.
    pub fn coefficients(&self) -> BiquadCoefficients {
        self.coefficients
    }

    /// Turns the section on or off. The dry/wet blend ramps in
    /// [`Self::process_stereo`] / [`Self::process_mono`], so toggling while
    /// playing cannot click.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Configures frequency (Hz), gain (dB) and Q.
    ///
    /// Hostile values are clamped into usable ranges: the frequency into
    /// `10 Hz..=0.45 * sample_rate` (non-finite values fall back to the band
    /// default, itself clamped), the gain into `-24..=24 dB` and Q into
    /// `0.1..=20` for the peak band or `0.1..=2` for the shelves, where Q is
    /// the shelf slope.
    pub fn configure(&mut self, frequency_hz: f32, gain_db: f32, q: f32) {
        let max_frequency = (self.sample_rate * 0.45).max(MIN_FREQUENCY_HZ);
        let fallback = self
            .band
            .default_frequency_hz()
            .clamp(MIN_FREQUENCY_HZ, max_frequency);
        self.frequency_hz =
            sanitize_range(frequency_hz, MIN_FREQUENCY_HZ, max_frequency, fallback);
        self.gain_db = sanitize_range(gain_db, -MAX_GAIN_DB, MAX_GAIN_DB, 0.0);
        let max_q = match self.band {
            EqBand::Peak => MAX_Q,
            EqBand::LowShelf | EqBand::HighShelf => MAX_SHELF_Q,
        };
        self.q = sanitize_range(q, MIN_Q, max_q, std::f32::consts::FRAC_1_SQRT_2);
        self.coefficients = self.design();
    }

    /// Magnitude response at `frequency_hz`, using this section's rate.
    pub fn magnitude_at(&self, frequency_hz: f32) -> f32 {
        self.coefficients
            .magnitude_at(frequency_hz, self.sample_rate)
    }

    /// Clears the filter memory and restarts the fade from dry.
    pub fn reset(&mut self) {
        self.state = [[0.0; 2]; 2];
        self.mix = 0.0;
    }

    /// Processes one stereo frame. The state always advances; the output is
    /// the input when the section is fully bypassed.
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let filtered_left = self.process_channel(0, left);
        let filtered_right = self.process_channel(1, right);
        let mix = self.advance_mix();
        if mix <= 0.0 {
            return (left, right);
        }
        let dry_left = sanitize_sample(left);
        let dry_right = sanitize_sample(right);
        if mix >= 1.0 {
            return (filtered_left, filtered_right);
        }
        (
            saturate(dry_left + (filtered_left - dry_left) * mix),
            saturate(dry_right + (filtered_right - dry_right) * mix),
        )
    }

    /// Processes one mono sample using channel 0's state (channel 1 is left
    /// untouched, as documented for mixed mono/stereo use).
    pub fn process_mono(&mut self, sample: f32) -> f32 {
        let filtered = self.process_channel(0, sample);
        let mix = self.advance_mix();
        if mix <= 0.0 {
            return sample;
        }
        let dry = sanitize_sample(sample);
        if mix >= 1.0 {
            return filtered;
        }
        saturate(dry + (filtered - dry) * mix)
    }

    fn advance_mix(&mut self) -> f32 {
        // 1/64 is a power of two, so the ramp lands exactly on 0 and 1.
        let step = 1.0 / FADE_SAMPLES;
        let target = if self.enabled { 1.0 } else { 0.0 };
        if self.mix < target {
            self.mix = (self.mix + step).min(target);
        } else if self.mix > target {
            self.mix = (self.mix - step).max(target);
        }
        self.mix
    }

    fn process_channel(&mut self, channel: usize, sample: f32) -> f32 {
        let input = sanitize_sample(sample) as f64;
        let coefficients = self.coefficients;
        let state = &mut self.state[channel];
        let output = coefficients.b0 * input + state[0];
        state[0] = coefficients.b1 * input - coefficients.a1 * output + state[1];
        state[1] = coefficients.b2 * input - coefficients.a2 * output;
        if !state[0].is_finite() || !state[1].is_finite() {
            *state = [0.0; 2];
        }
        saturate_f64(output)
    }

    /// RBJ cookbook design for the configured band, in `f64`.
    fn design(&self) -> BiquadCoefficients {
        let sample_rate = sanitize_sample_rate(self.sample_rate) as f64;
        let a = 10f64.powf(self.gain_db as f64 / 40.0);
        let w0 = std::f64::consts::TAU * self.frequency_hz as f64 / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let q = self.q as f64;
        let (b0, b1, b2, a0, a1, a2) = match self.band {
            EqBand::Peak => {
                let alpha = sin_w0 / (2.0 * q);
                (
                    1.0 + alpha * a,
                    -2.0 * cos_w0,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos_w0,
                    1.0 - alpha / a,
                )
            }
            EqBand::LowShelf => {
                let alpha = shelf_alpha(sin_w0, a, q);
                let beta = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + beta),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - beta),
                    (a + 1.0) + (a - 1.0) * cos_w0 + beta,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - beta,
                )
            }
            EqBand::HighShelf => {
                let alpha = shelf_alpha(sin_w0, a, q);
                let beta = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + beta),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - beta),
                    (a + 1.0) - (a - 1.0) * cos_w0 + beta,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - beta,
                )
            }
        };
        if !a0.is_finite() || a0.abs() < 1.0e-12 {
            return BiquadCoefficients::IDENTITY;
        }
        BiquadCoefficients {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
        .stabilized()
    }
}

/// RBJ shelf `alpha`. Q acts as the shelf slope; the radicand is floored so a
/// hostile combination can never produce a NaN.
fn shelf_alpha(sin_w0: f64, a: f64, q: f64) -> f64 {
    let slope = q.clamp(0.1, MAX_SHELF_Q as f64);
    let radicand = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(1.0e-8);
    sin_w0 * 0.5 * radicand.sqrt()
}

/// Feed-forward compressor settings. Values are sanitised when applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompressorSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_seconds: f32,
    pub release_seconds: f32,
    pub knee_db: f32,
    pub makeup_db: f32,
}

impl Default for CompressorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_seconds: 0.005,
            release_seconds: 0.1,
            knee_db: 6.0,
            makeup_db: 0.0,
        }
    }
}

impl CompressorSettings {
    /// The same settings with every value forced into a usable range.
    pub fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            threshold_db: sanitize_range(self.threshold_db, -96.0, 24.0, -18.0),
            ratio: sanitize_range(self.ratio, 1.0, 20.0, 4.0),
            attack_seconds: sanitize_range(self.attack_seconds, 1.0e-4, 2.0, 0.005),
            release_seconds: sanitize_range(self.release_seconds, 1.0e-3, 10.0, 0.1),
            knee_db: sanitize_range(self.knee_db, 0.0, 24.0, 6.0),
            makeup_db: sanitize_range(self.makeup_db, -24.0, 24.0, 0.0),
        }
    }
}

/// Stereo-linked feed-forward compressor with a soft knee and a
/// gain-reduction meter.
///
/// While bypassed the envelope keeps tracking the input (so re-enabling never
/// resumes from a stale duck) but no gain is applied and the meter reads
/// zero.
#[derive(Debug, Clone)]
pub struct Compressor {
    settings: CompressorSettings,
    sample_rate: f32,
    /// Smoothed linear gain in `0..=1`.
    envelope: f32,
    gain_reduction_db: f32,
    attack_coefficient: f32,
    release_coefficient: f32,
}

impl Compressor {
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sanitize_sample_rate(sample_rate);
        let mut compressor = Self {
            settings: CompressorSettings::default(),
            sample_rate,
            envelope: 1.0,
            gain_reduction_db: 0.0,
            attack_coefficient: 0.0,
            release_coefficient: 0.0,
        };
        compressor.recompute_coefficients();
        compressor
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn settings(&self) -> CompressorSettings {
        self.settings
    }

    /// Current gain reduction in dB, always `>= 0` and `+0.0` when there is
    /// none. It is measured on the pre-makeup envelope (the conventional GR
    /// meter behaviour, so makeup gain never hides reduction) and reads zero
    /// while the compressor is bypassed.
    pub fn gain_reduction_db(&self) -> f32 {
        self.gain_reduction_db
    }

    /// Current smoothed linear gain, before makeup. While bypassed this is
    /// the envelope the compressor would apply if enabled.
    pub fn current_gain(&self) -> f32 {
        self.envelope
    }

    /// Replaces the settings; hostile values are sanitised first.
    pub fn set_settings(&mut self, settings: CompressorSettings) {
        self.settings = settings.sanitized();
        self.recompute_coefficients();
    }

    /// Clears the envelope and the meter.
    pub fn reset(&mut self) {
        self.envelope = 1.0;
        self.gain_reduction_db = 0.0;
    }

    /// Processes one stereo frame. Both channels share one gain so the stereo
    /// image does not move. The state always advances; the output is the
    /// input when the compressor is bypassed.
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let safe_left = sanitize_sample(left);
        let safe_right = sanitize_sample(right);
        let detector = safe_left.abs().max(safe_right.abs()).max(1.0e-9);
        let level_db = 20.0 * detector.log10();
        let target = 10f32.powf(self.target_gain_db(level_db) / 20.0).clamp(0.0, 1.0);
        let coefficient = if target < self.envelope {
            self.attack_coefficient
        } else {
            self.release_coefficient
        };
        self.envelope = coefficient * self.envelope + (1.0 - coefficient) * target;
        if !self.envelope.is_finite() {
            self.envelope = 1.0;
        }
        self.envelope = self.envelope.clamp(1.0e-6, 1.0);

        if !self.settings.enabled {
            self.gain_reduction_db = 0.0;
            return (left, right);
        }

        let reduction_db = -20.0 * self.envelope.log10();
        // `max(0.0)` would keep -0.0; compare so the meter is +0.0.
        self.gain_reduction_db = if reduction_db > 0.0 {
            reduction_db
        } else {
            0.0
        };
        let makeup = 10f32.powf(self.settings.makeup_db / 20.0);
        let gain = self.envelope * makeup;
        (
            saturate(safe_left * gain),
            saturate(safe_right * gain),
        )
    }

    /// Gain change in dB (always `<= 0`) for a detector level in dB.
    fn target_gain_db(&self, level_db: f32) -> f32 {
        let over_db = level_db - self.settings.threshold_db;
        let slope = 1.0 / self.settings.ratio - 1.0;
        let knee = self.settings.knee_db;
        if knee > 0.0 && over_db > -knee * 0.5 && over_db < knee * 0.5 {
            slope * (over_db + knee * 0.5).powi(2) / (2.0 * knee)
        } else if over_db >= knee * 0.5 {
            slope * over_db
        } else {
            0.0
        }
    }

    fn recompute_coefficients(&mut self) {
        self.attack_coefficient =
            smoothing_coefficient(self.settings.attack_seconds, self.sample_rate);
        self.release_coefficient =
            smoothing_coefficient(self.settings.release_seconds, self.sample_rate);
    }
}

/// One-pole smoothing coefficient for a time constant in seconds.
fn smoothing_coefficient(seconds: f32, sample_rate: f32) -> f32 {
    let samples = (seconds * sample_rate).max(1.0);
    (-1.0 / samples).exp().clamp(0.0, 0.999_999)
}

/// Soft-knee peak limiter.
///
/// Below the threshold it is transparent; above it a `tanh` knee bends the
/// signal towards a ceiling strictly below unity (the mixer's final clamp
/// stays as the last guard). Channels are shaped independently so the stereo
/// image is not pulled around by a peak on one side. Non-finite inputs are
/// not dropped: NaN becomes silence and infinities saturate to the ceiling.
#[derive(Debug, Clone, Copy)]
pub struct Limiter {
    enabled: bool,
    threshold: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            enabled: false,
            threshold: DEFAULT_LIMITER_THRESHOLD,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    /// Sets the knee threshold, clamped to `0.05..=0.99`; non-finite values
    /// restore the default.
    pub fn set_threshold(&mut self, threshold: f32) {
        self.threshold = sanitize_range(threshold, 0.05, 0.99, DEFAULT_LIMITER_THRESHOLD);
    }

    /// Shapes one sample; bypassed, it is returned exactly.
    pub fn process(&mut self, sample: f32) -> f32 {
        if !self.enabled {
            return sample;
        }
        let sample = if sample.is_nan() { 0.0 } else { sample };
        let magnitude = sample.abs();
        if magnitude <= self.threshold {
            return sample;
        }
        let headroom = (1.0 - self.threshold).max(1.0e-6) as f64;
        let excess = ((magnitude - self.threshold) as f64 / headroom).tanh();
        let shaped = (self.threshold as f64 + headroom * excess).min(LIMITER_CEILING) as f32;
        shaped.copysign(sample)
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

/// The master bus: EQ -> compressor -> limiter.
///
/// All sections start bypassed. [`Self::process_frame`] always advances the
/// internal state (so a bypassed section keeps tracking the signal and its
/// fades complete), while a fully bypassed chain returns its input
/// bit-exactly.
///
/// The chain is stereo: `AudioSystem` feeds it channels 0/1 and mirrors the
/// centre `(L + R) / 2` into any further output channels, so multichannel
/// layouts never end up silent but do not get per-channel DSP either.
#[derive(Debug, Clone)]
pub struct MasterBus {
    sample_rate: f32,
    eq: [Biquad; 3],
    compressor: Compressor,
    limiter: Limiter,
}

impl MasterBus {
    /// Builds a fully bypassed bus for `sample_rate` (Hz).
    pub fn new(sample_rate: f32) -> Self {
        let sample_rate = sanitize_sample_rate(sample_rate);
        Self {
            sample_rate,
            eq: [
                Biquad::new(EqBand::LowShelf, sample_rate),
                Biquad::new(EqBand::Peak, sample_rate),
                Biquad::new(EqBand::HighShelf, sample_rate),
            ],
            compressor: Compressor::new(sample_rate),
            limiter: Limiter::new(),
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn eq(&self, band: EqBand) -> &Biquad {
        &self.eq[band.index()]
    }

    pub fn eq_mut(&mut self, band: EqBand) -> &mut Biquad {
        &mut self.eq[band.index()]
    }

    pub fn compressor(&self) -> &Compressor {
        &self.compressor
    }

    pub fn compressor_mut(&mut self) -> &mut Compressor {
        &mut self.compressor
    }

    pub fn limiter(&self) -> &Limiter {
        &self.limiter
    }

    pub fn limiter_mut(&mut self) -> &mut Limiter {
        &mut self.limiter
    }

    /// Whether any section is enabled. This is informational: processing
    /// continues while bypassed so state stays warm and fades complete, but
    /// the output is bit-identical to the input until a section is enabled.
    pub fn is_active(&self) -> bool {
        self.eq.iter().any(Biquad::enabled)
            || self.compressor.settings().enabled
            || self.limiter.enabled()
    }

    /// Clears every filter, fade and envelope state without changing
    /// settings.
    pub fn reset(&mut self) {
        for band in &mut self.eq {
            band.reset();
        }
        self.compressor.reset();
    }

    /// Processes one stereo frame through the whole chain.
    pub fn process_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        let mut left = left;
        let mut right = right;
        for band in &mut self.eq {
            (left, right) = band.process_stereo(left, right);
        }
        (left, right) = self.compressor.process_stereo(left, right);
        (self.limiter.process(left), self.limiter.process(right))
    }
}

impl Default for MasterBus {
    fn default() -> Self {
        Self::new(FALLBACK_SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATE: f32 = 48_000.0;

    fn db_to_linear(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    /// Probe waveform for a measurement frequency: DC is constant, Nyquist
    /// alternates (a sine there is identically zero), everything else is a
    /// sine.
    fn probe(frequency: f32, sample_rate: f32, index: usize) -> f32 {
        if frequency <= 1.0e-3 {
            0.25
        } else if frequency >= sample_rate * 0.5 - 1.0 {
            if index.is_multiple_of(2) {
                0.25
            } else {
                -0.25
            }
        } else {
            (index as f32 / sample_rate * TAU * frequency).sin() * 0.25
        }
    }

    /// Measures the steady-state RMS gain of an enabled band at
    /// `probe_frequency`, settling for `settle_seconds` first.
    fn measured_gain_with(
        band: EqBand,
        sample_rate: f32,
        centre: f32,
        gain_db: f32,
        q: f32,
        probe_frequency: f32,
        settle_seconds: f32,
    ) -> f32 {
        let mut filter = Biquad::new(band, sample_rate);
        filter.configure(centre, gain_db, q);
        filter.set_enabled(true);
        let settle = (sample_rate * settle_seconds) as usize;
        let measure = (sample_rate * 0.5) as usize;
        let mut input_energy = 0.0f64;
        let mut output_energy = 0.0f64;
        for index in 0..settle + measure {
            let input = probe(probe_frequency, sample_rate, index);
            let output = filter.process_mono(input);
            if index >= settle {
                input_energy += (input as f64) * (input as f64);
                output_energy += (output as f64) * (output as f64);
            }
        }
        (output_energy / input_energy).sqrt() as f32
    }

    fn measured_gain(band: EqBand, centre: f32, gain_db: f32, probe_frequency: f32) -> f32 {
        measured_gain_with(
            band,
            RATE,
            centre,
            gain_db,
            std::f32::consts::FRAC_1_SQRT_2,
            probe_frequency,
            1.0,
        )
    }

    /// Runs `frames` of `signal` through the compressor.
    fn run_compressor(compressor: &mut Compressor, frames: usize, signal: impl Fn(usize) -> f32) {
        for index in 0..frames {
            let sample = signal(index);
            compressor.process_stereo(sample, sample);
        }
    }

    // -- Biquad EQ ---------------------------------------------------------

    #[test]
    fn eq_band_gains_at_dc_centre_and_nyquist() {
        // Low shelf: full boost at DC, half at the corner, untouched at
        // Nyquist.
        let dc = measured_gain(EqBand::LowShelf, 200.0, 12.0, 0.0);
        let centre = measured_gain(EqBand::LowShelf, 200.0, 12.0, 200.0);
        let nyquist = measured_gain(EqBand::LowShelf, 200.0, 12.0, RATE * 0.5);
        assert!((dc - db_to_linear(12.0)).abs() < 0.15, "low shelf DC {dc}");
        assert!(
            (centre - db_to_linear(6.0)).abs() < 0.15,
            "low shelf centre {centre}"
        );
        assert!((nyquist - 1.0).abs() < 0.02, "low shelf Nyquist {nyquist}");

        // Peaking: flat at both ends, the full boost at the centre.
        let dc = measured_gain(EqBand::Peak, 1_000.0, 12.0, 0.0);
        let centre = measured_gain(EqBand::Peak, 1_000.0, 12.0, 1_000.0);
        let nyquist = measured_gain(EqBand::Peak, 1_000.0, 12.0, RATE * 0.5);
        assert!((dc - 1.0).abs() < 0.02, "peak DC {dc}");
        assert!(
            (centre - db_to_linear(12.0)).abs() < 0.1,
            "peak centre {centre}"
        );
        assert!((nyquist - 1.0).abs() < 0.02, "peak Nyquist {nyquist}");

        // High shelf: untouched at DC, half at the corner, full at Nyquist.
        let dc = measured_gain(EqBand::HighShelf, 4_000.0, 12.0, 0.0);
        let centre = measured_gain(EqBand::HighShelf, 4_000.0, 12.0, 4_000.0);
        let nyquist = measured_gain(EqBand::HighShelf, 4_000.0, 12.0, RATE * 0.5);
        assert!((dc - 1.0).abs() < 0.02, "high shelf DC {dc}");
        assert!(
            (centre - db_to_linear(6.0)).abs() < 0.15,
            "high shelf centre {centre}"
        );
        assert!(
            (nyquist - db_to_linear(12.0)).abs() < 0.15,
            "high shelf Nyquist {nyquist}"
        );
    }

    #[test]
    fn eq_cut_is_the_mirror_of_the_boost() {
        let boost = measured_gain(EqBand::Peak, 1_000.0, 12.0, 1_000.0);
        let cut = measured_gain(EqBand::Peak, 1_000.0, -12.0, 1_000.0);
        assert!((boost * cut - 1.0).abs() < 0.01, "boost {boost} cut {cut}");
    }

    #[test]
    fn low_frequency_corners_keep_their_gain_at_high_sample_rates() {
        // F1 regression: at a 10 Hz corner the normalised coefficients are
        // differences of near-equal values; in f32 they collapsed at high
        // sample rates (a 192 kHz low shelf measured 10x off).
        for (rate, settle, band, gain, probe_frequency) in [
            (48_000.0f32, 2.0f32, EqBand::LowShelf, 24.0f32, 0.0),
            (48_000.0, 2.0, EqBand::LowShelf, -24.0, 0.0),
            (192_000.0, 10.0, EqBand::LowShelf, 24.0, 0.0),
            (192_000.0, 10.0, EqBand::HighShelf, -24.0, 192_000.0 * 0.5),
        ] {
            let measured = measured_gain_with(
                band,
                rate,
                10.0,
                gain,
                0.707,
                probe_frequency,
                settle,
            );
            let expected = db_to_linear(gain);
            assert!(
                (measured - expected).abs() <= expected * 0.1,
                "rate {rate} band {band:?} gain {gain}: measured {measured}, expected {expected}"
            );
            let mut filter = Biquad::new(band, rate);
            filter.configure(10.0, gain, 0.707);
            let predicted = filter.magnitude_at(probe_frequency);
            assert!(
                (predicted - measured).abs() <= measured * 0.1,
                "rate {rate} band {band:?} gain {gain}: magnitude_at {predicted} vs measured {measured}"
            );
        }
    }

    #[test]
    fn valid_band_configurations_never_fall_back_to_identity() {
        // F2 regression: the f32 Jury check used to discard 168 valid bands.
        for rate in [8_000.0f32, 44_100.0, 48_000.0, 96_000.0, 192_000.0, 384_000.0] {
            for band in EqBand::ALL {
                let mut filter = Biquad::new(band, rate);
                for frequency in [10.0f32, 20.0, 100.0, 200.0] {
                    for gain in [-24.0f32, -6.0, 6.0, 24.0] {
                        for q in [MIN_Q, 0.707, 2.0, 5.0, MAX_Q] {
                            filter.configure(frequency, gain, q);
                            assert_ne!(
                                filter.coefficients(),
                                BiquadCoefficients::IDENTITY,
                                "rate {rate} band {band:?} f {frequency} gain {gain} q {q}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn eq_state_is_per_channel() {
        let mut filter = Biquad::new(EqBand::Peak, RATE);
        filter.configure(1_000.0, 12.0, 0.707);
        filter.set_enabled(true);
        for index in 0..4_800 {
            let sample = (index as f32 / RATE * TAU * 1_000.0).sin() * 0.5;
            let (_, right) = filter.process_stereo(sample, 0.0);
            assert_eq!(right, 0.0, "the silent channel must stay silent");
        }
    }

    #[test]
    fn bypassed_biquad_is_bit_identical() {
        let mut filter = Biquad::new(EqBand::Peak, RATE);
        filter.configure(1_000.0, 12.0, 1.0);
        for sample in [0.0f32, -0.0, 0.5, -0.25, 1.0e-30, 3.0e38] {
            let (left, right) = filter.process_stereo(sample, -sample);
            assert_eq!(left.to_bits(), sample.to_bits());
            assert_eq!(right.to_bits(), (-sample).to_bits());
            assert_eq!(filter.process_mono(sample).to_bits(), sample.to_bits());
        }
    }

    #[test]
    fn toggling_an_eq_band_while_playing_does_not_click() {
        // F3 regression: bypass used to freeze the filter state, so the first
        // enabled frame jumped by ~1.5.
        let mut filter = Biquad::new(EqBand::LowShelf, RATE);
        filter.configure(200.0, 12.0, 0.707);
        filter.set_enabled(true);
        let tone = |index: usize| (index as f32 / RATE * TAU * 200.0).sin() * 0.5;
        for index in 0..RATE as usize {
            filter.process_mono(tone(index));
        }
        filter.set_enabled(false);
        let mut last = 0.0;
        for index in RATE as usize..2 * RATE as usize {
            last = filter.process_mono(tone(index));
        }
        filter.set_enabled(true);
        let first = filter.process_mono(tone(2 * RATE as usize));
        let jump = (first - last).abs();
        assert!(
            jump < 0.1,
            "first enabled sample jumped {jump} (last {last}, first {first})"
        );
    }

    #[test]
    fn a_disabled_band_fades_back_to_exact_bypass() {
        let mut filter = Biquad::new(EqBand::Peak, RATE);
        filter.configure(1_000.0, 12.0, 1.0);
        filter.set_enabled(true);
        for _ in 0..1_000 {
            filter.process_mono(0.25);
        }
        filter.set_enabled(false);
        for _ in 0..FADE_SAMPLES as usize {
            filter.process_mono(0.25);
        }
        assert_eq!(filter.process_mono(0.123).to_bits(), 0.123f32.to_bits());
    }

    #[test]
    fn hostile_eq_parameters_stay_finite_and_stable() {
        let hostile = [
            (f32::NAN, f32::INFINITY, f32::NAN),
            (-1.0e9, 1.0e9, 0.0),
            (0.0, -1.0e9, f32::INFINITY),
            (f32::INFINITY, f32::NEG_INFINITY, -1.0),
        ];
        for band in EqBand::ALL {
            let mut filter = Biquad::new(band, RATE);
            filter.set_enabled(true);
            for (frequency, gain, q) in hostile {
                filter.configure(frequency, gain, q);
                assert!(filter.frequency_hz() >= MIN_FREQUENCY_HZ);
                assert!(filter.frequency_hz() <= RATE * 0.45 + 1.0e-3);
                assert!(filter.gain_db().abs() <= MAX_GAIN_DB);
                assert!(filter.q() >= MIN_Q && filter.q() <= MAX_Q);
                let mut peak = 0.0f32;
                for index in 0..4_800usize {
                    let input = if index.is_multiple_of(2) { 0.9 } else { -0.9 };
                    let (left, right) = filter.process_stereo(input, input);
                    assert!(left.is_finite() && right.is_finite());
                    peak = peak.max(left.abs()).max(right.abs());
                }
                assert!(peak < 1_000.0, "band {band:?} exploded: {peak}");
            }
        }
    }

    #[test]
    fn absurd_sample_rates_do_not_break_the_eq() {
        for rate in [0.0f32, -48_000.0, 1.0, 8.0, f32::NAN] {
            let mut filter = Biquad::new(EqBand::HighShelf, rate);
            filter.configure(1_000.0, 12.0, 1.0);
            filter.set_enabled(true);
            for _ in 0..256 {
                let (left, right) = filter.process_stereo(1.0, -1.0);
                assert!(left.is_finite() && right.is_finite(), "rate {rate}");
            }
        }
    }

    #[test]
    fn non_finite_frequency_is_stored_inside_the_clamp() {
        // F8 regression: the band default used to be stored unclamped.
        for rate in [1.0f32, 8.0, 100.0, 48_000.0] {
            for band in EqBand::ALL {
                let mut filter = Biquad::new(band, rate);
                filter.configure(f32::NAN, 6.0, 1.0);
                let max = (filter.sample_rate() * 0.45).max(MIN_FREQUENCY_HZ);
                assert!(
                    filter.frequency_hz() >= MIN_FREQUENCY_HZ,
                    "rate {rate} band {band:?}"
                );
                assert!(
                    filter.frequency_hz() <= max,
                    "rate {rate} band {band:?}: {} > {max}",
                    filter.frequency_hz()
                );
            }
        }
    }

    #[test]
    fn shelf_q_is_stored_within_its_usable_range() {
        // F9 regression: the shelf silently capped the slope at 2 while
        // reporting the requested Q.
        let mut filter = Biquad::new(EqBand::LowShelf, RATE);
        filter.configure(200.0, 12.0, 20.0);
        assert_eq!(filter.q(), MAX_SHELF_Q);
        let capped = filter.coefficients();
        filter.configure(200.0, 12.0, MAX_SHELF_Q);
        assert_eq!(filter.coefficients(), capped);

        // The high shelf caps too, and the cap is what the design uses.
        let mut high = Biquad::new(EqBand::HighShelf, RATE);
        high.configure(4_000.0, 12.0, 20.0);
        assert_eq!(high.q(), MAX_SHELF_Q);
        let capped = high.coefficients();
        high.configure(4_000.0, 12.0, MAX_SHELF_Q);
        assert_eq!(high.coefficients(), capped);

        // The peaking band still uses the full range.
        let mut peak = Biquad::new(EqBand::Peak, RATE);
        peak.configure(1_000.0, 12.0, 20.0);
        assert_eq!(peak.q(), MAX_Q);
    }

    #[test]
    fn coefficient_magnitude_matches_measured_gain() {
        let mut filter = Biquad::new(EqBand::Peak, RATE);
        filter.configure(1_000.0, 9.0, 2.0);
        filter.set_enabled(true);
        let predicted = filter.magnitude_at(1_000.0);
        let measured = measured_gain(EqBand::Peak, 1_000.0, 9.0, 1_000.0);
        assert!(
            (predicted - measured).abs() < 0.05,
            "predicted {predicted} measured {measured}"
        );
    }

    // -- Compressor --------------------------------------------------------

    fn loud_compressor() -> Compressor {
        let mut compressor = Compressor::new(RATE);
        compressor.set_settings(CompressorSettings {
            enabled: true,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_seconds: 0.002,
            release_seconds: 0.05,
            knee_db: 0.0,
            makeup_db: 0.0,
        });
        compressor
    }

    #[test]
    fn compressor_reduces_gain_on_a_loud_sine() {
        let mut compressor = loud_compressor();
        let amplitude = 0.9f32;
        let mut peak = 0.0f32;
        run_compressor(&mut compressor, RATE as usize, |index| {
            (index as f32 / RATE * TAU * 440.0).sin() * amplitude
        });
        // Re-measure on the settled second half.
        for index in 0..RATE as usize / 2 {
            let sample = (index as f32 / RATE * TAU * 440.0).sin() * amplitude;
            let (left, _) = compressor.process_stereo(sample, sample);
            peak = peak.max(left.abs());
        }
        assert!(peak < amplitude * 0.5, "peak {peak} was barely reduced");
        assert!(
            compressor.gain_reduction_db() > 6.0,
            "meter {}",
            compressor.gain_reduction_db()
        );
    }

    #[test]
    fn compressor_recovers_after_release() {
        let mut compressor = loud_compressor();
        run_compressor(&mut compressor, RATE as usize / 2, |index| {
            (index as f32 / RATE * TAU * 440.0).sin() * 0.9
        });
        assert!(compressor.gain_reduction_db() > 5.0);
        run_compressor(&mut compressor, RATE as usize, |_| 0.0);
        assert!(
            compressor.gain_reduction_db() < 0.5,
            "meter after release {}",
            compressor.gain_reduction_db()
        );
        assert!((compressor.current_gain() - 1.0).abs() < 0.01);
    }

    #[test]
    fn compressor_meter_is_clear_and_envelope_tracks_while_bypassed() {
        // F4 regression: the envelope and meter used to freeze on bypass.
        let mut compressor = loud_compressor();
        run_compressor(&mut compressor, RATE as usize / 2, |index| {
            (index as f32 / RATE * TAU * 440.0).sin() * 0.9
        });
        assert!(compressor.gain_reduction_db() > 5.0);

        compressor.set_settings(CompressorSettings {
            enabled: false,
            ..compressor.settings()
        });
        for _ in 0..RATE as usize / 2 {
            let (left, right) = compressor.process_stereo(0.0, 0.0);
            assert_eq!(left, 0.0);
            assert_eq!(right, 0.0);
        }
        assert_eq!(
            compressor.gain_reduction_db(),
            0.0,
            "the meter must read zero while bypassed"
        );

        // The envelope kept releasing, so re-enabling does not duck.
        compressor.set_settings(CompressorSettings {
            enabled: true,
            ..compressor.settings()
        });
        let (left, _) = compressor.process_stereo(0.01, 0.01);
        assert!(left > 0.009, "a stale envelope ducked the first frame: {left}");
    }

    #[test]
    fn compressor_is_transparent_below_the_threshold() {
        let mut compressor = loud_compressor();
        for index in 0..4_800 {
            let sample = (index as f32 / RATE * TAU * 440.0).sin() * 0.01;
            let (left, right) = compressor.process_stereo(sample, sample);
            assert_eq!(left, sample);
            assert_eq!(right, sample);
        }
        assert_eq!(compressor.gain_reduction_db(), 0.0);
    }

    #[test]
    fn compressor_applies_makeup_gain() {
        let mut compressor = Compressor::new(RATE);
        compressor.set_settings(CompressorSettings {
            enabled: true,
            threshold_db: 0.0,
            makeup_db: 6.0,
            ..Default::default()
        });
        let mut last = 0.0f32;
        for _ in 0..1_000 {
            last = compressor.process_stereo(0.1, 0.1).0;
        }
        assert!((last - 0.1 * db_to_linear(6.0)).abs() < 1.0e-4, "last {last}");
    }

    #[test]
    fn the_meter_reads_positive_zero_after_silence() {
        // F10 regression: -20*log10(1.0) is -0.0.
        let mut compressor = loud_compressor();
        run_compressor(&mut compressor, 100, |_| 0.0);
        let meter = compressor.gain_reduction_db();
        assert_eq!(meter, 0.0);
        assert_eq!(meter.to_bits(), 0.0f32.to_bits(), "the meter must not read -0.0");
    }

    #[test]
    fn hostile_compressor_settings_are_sanitised() {
        let mut compressor = Compressor::new(RATE);
        compressor.set_settings(CompressorSettings {
            enabled: true,
            threshold_db: f32::NAN,
            ratio: f32::INFINITY,
            attack_seconds: -5.0,
            release_seconds: f32::NAN,
            knee_db: f32::NEG_INFINITY,
            makeup_db: f32::NAN,
        });
        let settings = compressor.settings();
        assert_eq!(settings.threshold_db, -18.0);
        assert_eq!(settings.ratio, 4.0);
        assert_eq!(settings.attack_seconds, 1.0e-4);
        assert_eq!(settings.release_seconds, 0.1);
        assert_eq!(settings.knee_db, 6.0);
        assert_eq!(settings.makeup_db, 0.0);
        for index in 0..4_800usize {
            let input = if index.is_multiple_of(2) { 100.0 } else { -100.0 };
            let (left, right) = compressor.process_stereo(input, input);
            assert!(left.is_finite() && right.is_finite());
        }
    }

    #[test]
    fn compressor_handles_non_finite_samples() {
        let mut compressor = loud_compressor();
        let (left, right) = compressor.process_stereo(f32::NAN, f32::INFINITY);
        assert!(left.is_finite() && right.is_finite());
    }

    // -- Limiter -----------------------------------------------------------

    #[test]
    fn limiter_bounds_an_impulse_train() {
        let mut limiter = Limiter::new();
        limiter.set_enabled(true);
        limiter.set_threshold(0.8);
        let mut peak = 0.0f32;
        for index in 0..1_000usize {
            let input = if index % 7 == 0 {
                if index.is_multiple_of(2) { 1.0e6 } else { -1.0e6 }
            } else {
                0.0
            };
            let output = limiter.process(input);
            assert!(output.is_finite(), "impulse {index} produced {output}");
            assert!(output.abs() <= 1.0, "impulse {index} escaped: {output}");
            peak = peak.max(output.abs());
        }
        assert!(peak > 0.8, "the limiter must pass signal, peak {peak}");
    }

    #[test]
    fn limiter_is_transparent_below_the_threshold() {
        let mut limiter = Limiter::new();
        limiter.set_enabled(true);
        for sample in [0.0, 0.1, -0.3, 0.7, -0.8] {
            assert_eq!(limiter.process(sample), sample);
        }
    }

    #[test]
    fn limiter_knee_is_soft_and_monotonic() {
        let mut limiter = Limiter::new();
        limiter.set_enabled(true);
        let a = limiter.process(0.85);
        let b = limiter.process(0.9);
        let c = limiter.process(1.2);
        assert!(a > 0.8 && a < 0.85, "a {a}");
        assert!(b > a && b < 0.9, "b {b}");
        assert!(c > b && c < 1.0, "c {c}");
        // Odd symmetry.
        assert_eq!(limiter.process(-1.2), -c);
    }

    #[test]
    fn the_limiter_never_plateaus_at_the_guard() {
        // F6 regression: f32 tanh saturates to exactly 1.0, making the soft
        // knee indistinguishable from the hard clamp for large peaks.
        let mut limiter = Limiter::new();
        limiter.set_enabled(true);
        for threshold in [0.05f32, 0.5, 0.8, 0.99] {
            limiter.set_threshold(threshold);
            let mut previous = 0.0f32;
            for input in [1.0f32, 2.0, 10.0, 1.0e6, f32::MAX] {
                let output = limiter.process(input);
                assert!(
                    output < 1.0,
                    "threshold {threshold} input {input} output {output}"
                );
                assert!(
                    output >= previous,
                    "threshold {threshold} input {input} regressed from {previous} to {output}"
                );
                previous = output;
            }
        }
    }

    #[test]
    fn hostile_limiter_threshold_is_sanitised() {
        let mut limiter = Limiter::new();
        limiter.set_threshold(f32::NAN);
        assert_eq!(limiter.threshold(), DEFAULT_LIMITER_THRESHOLD);
        limiter.set_threshold(-5.0);
        assert_eq!(limiter.threshold(), 0.05);
        limiter.set_threshold(100.0);
        assert_eq!(limiter.threshold(), 0.99);
        limiter.set_enabled(true);
        assert!(limiter.process(f32::NAN).is_finite());
    }

    // -- Master bus --------------------------------------------------------

    #[test]
    fn bypassed_master_bus_is_bit_identical() {
        let mut bus = MasterBus::new(RATE);
        assert!(!bus.is_active(), "every section starts bypassed");
        let corpus = [
            0.0f32,
            -0.0,
            0.5,
            -0.5,
            1.0e-30,
            3.0e38,
            -3.0e38,
            0.123_456_79,
            -0.987_654_3,
        ];
        for &left in &corpus {
            for &right in &corpus {
                let (out_left, out_right) = bus.process_frame(left, right);
                assert_eq!(out_left.to_bits(), left.to_bits());
                assert_eq!(out_right.to_bits(), right.to_bits());
            }
        }
        // Non-finite inputs are untouched too: the mixer's final guard clamp
        // is still the thing that handles them.
        let (left, right) = bus.process_frame(f32::NAN, f32::INFINITY);
        assert!(left.is_nan());
        assert!(right.is_infinite());
    }

    #[test]
    fn enabling_then_bypassing_every_section_restores_bit_identity() {
        let mut bus = MasterBus::new(RATE);
        bus.eq_mut(EqBand::Peak).configure(1_000.0, 12.0, 1.0);
        bus.eq_mut(EqBand::Peak).set_enabled(true);
        bus.compressor_mut().set_settings(CompressorSettings {
            enabled: true,
            ..Default::default()
        });
        bus.limiter_mut().set_enabled(true);
        assert!(bus.is_active());
        for _ in 0..1_000 {
            let _ = bus.process_frame(0.25, 0.75);
        }

        bus.eq_mut(EqBand::Peak).set_enabled(false);
        bus.compressor_mut()
            .set_settings(CompressorSettings::default());
        bus.limiter_mut().set_enabled(false);
        assert!(!bus.is_active());
        // Let the 64-sample fade-out finish before demanding bit identity.
        for _ in 0..FADE_SAMPLES as usize {
            bus.process_frame(0.0, 0.0);
        }
        let (left, right) = bus.process_frame(0.25, -0.75);
        assert_eq!(left.to_bits(), 0.25f32.to_bits());
        assert_eq!(right.to_bits(), (-0.75f32).to_bits());
    }

    #[test]
    fn the_limiter_is_last_in_the_chain() {
        let mut bus = MasterBus::new(RATE);
        bus.eq_mut(EqBand::Peak).configure(1_000.0, 24.0, 1.0);
        bus.eq_mut(EqBand::Peak).set_enabled(true);
        bus.limiter_mut().set_enabled(true);
        let mut peak = 0.0f32;
        for index in 0..RATE as usize {
            let input = (index as f32 / RATE * TAU * 1_000.0).sin() * 0.5;
            let (left, _) = bus.process_frame(input, input);
            assert!(left.is_finite());
            peak = peak.max(left.abs());
        }
        assert!(peak <= 1.0, "the limiter must bound the boosted EQ: {peak}");
        assert!(peak > 0.9, "the limiter must still pass a loud signal: {peak}");
    }

    #[test]
    fn the_eq_feeds_the_compressor() {
        fn meter(eq_gain_db: f32) -> f32 {
            let mut bus = MasterBus::new(RATE);
            bus.eq_mut(EqBand::Peak)
                .configure(1_000.0, eq_gain_db, 1.0);
            bus.eq_mut(EqBand::Peak).set_enabled(eq_gain_db != 0.0);
            bus.compressor_mut().set_settings(CompressorSettings {
                enabled: true,
                threshold_db: -30.0,
                ratio: 4.0,
                attack_seconds: 0.001,
                release_seconds: 0.05,
                knee_db: 0.0,
                makeup_db: 0.0,
            });
            for index in 0..9_600 {
                let input = (index as f32 / RATE * TAU * 1_000.0).sin() * 0.2;
                bus.process_frame(input, input);
            }
            bus.compressor().gain_reduction_db()
        }
        let flat = meter(0.0);
        let boosted = meter(18.0);
        assert!(
            boosted > flat + 3.0,
            "the compressor must see the EQ output: flat {flat}, boosted {boosted}"
        );
    }

    #[test]
    fn overload_saturates_instead_of_dropping_to_silence() {
        // F7 regression: an overflowing makeup gain turned into (0, 0).
        let mut bus = MasterBus::new(RATE);
        bus.compressor_mut().set_settings(CompressorSettings {
            enabled: true,
            makeup_db: 24.0,
            ..Default::default()
        });
        bus.limiter_mut().set_enabled(true);
        let (left, right) = bus.process_frame(1.0e38, -1.0e38);
        assert!(left.is_finite() && right.is_finite());
        assert!(left > 0.9, "positive overload must saturate high: {left}");
        assert!(right < -0.9, "negative overload must saturate low: {right}");

        // The EQ alone must not turn an overflow into silence either.
        let mut eq_bus = MasterBus::new(RATE);
        eq_bus.eq_mut(EqBand::LowShelf).configure(200.0, 24.0, 0.707);
        eq_bus.eq_mut(EqBand::LowShelf).set_enabled(true);
        let (left, _) = eq_bus.process_frame(3.0e38, 3.0e38);
        assert!(left > 0.0, "EQ overflow dropped to silence: {left}");
    }

    #[test]
    fn master_bus_output_stays_finite_under_hostile_input() {
        let mut bus = MasterBus::new(RATE);
        for band in EqBand::ALL {
            bus.eq_mut(band).configure(f32::NAN, f32::INFINITY, -1.0);
            bus.eq_mut(band).set_enabled(true);
        }
        bus.compressor_mut().set_settings(CompressorSettings {
            enabled: true,
            threshold_db: f32::NAN,
            ratio: f32::NAN,
            attack_seconds: f32::NAN,
            release_seconds: f32::NAN,
            knee_db: f32::NAN,
            makeup_db: f32::NAN,
        });
        bus.limiter_mut().set_enabled(true);
        bus.limiter_mut().set_threshold(f32::NAN);
        let mut peak = 0.0f32;
        for index in 0..9_600 {
            let input = match index % 4 {
                0 => f32::NAN,
                1 => 1.0e30,
                2 => -1.0e30,
                _ => (index as f32 * 0.01).sin(),
            };
            let (left, right) = bus.process_frame(input, -input);
            assert!(left.is_finite() && right.is_finite(), "frame {index}");
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak <= 1.0, "the limiter bounds the hostile chain: {peak}");
    }

    // -- Hostile-input sweep ------------------------------------------------

    /// xorshift32: deterministic, dependency-free, identical on every run.
    struct Rng(u32);

    impl Rng {
        fn new(seed: u32) -> Self {
            Self(if seed == 0 { 0x9E37_79B9 } else { seed })
        }

        fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }

        fn pick<T: Copy>(&mut self, values: &[T]) -> T {
            values[(self.next_u32() as usize) % values.len()]
        }

        fn coin(&mut self) -> bool {
            self.next_u32() & 1 == 0
        }
    }

    /// The numeric worst cases a caller can write into the public surface.
    const HOSTILE: [f32; 16] = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        -f32::MAX,
        f32::MIN,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        0.0,
        -0.0,
        1.0,
        -1.0,
        1.0e30,
        -1.0e30,
        1.0e-30,
        0.5,
    ];

    /// Rates across and beyond the documented `MIN_SAMPLE_RATE..=MAX` range.
    const RATES: [f32; 17] = [
        f32::NAN,
        0.0,
        -48_000.0,
        1.0,
        8.0,
        11.0,
        MIN_SAMPLE_RATE - 1.0,
        MIN_SAMPLE_RATE,
        22_050.0,
        44_100.0,
        48_000.0,
        96_000.0,
        192_000.0,
        MAX_SAMPLE_RATE,
        MAX_SAMPLE_RATE + 1.0,
        f32::MAX,
        f32::INFINITY,
    ];

    /// Buffer shapes the sweep feeds the bus, beyond single random values.
    #[derive(Clone, Copy, Debug)]
    enum Buffer {
        Random,
        Silence,
        Dc,
        Impulses,
        Denormal,
        Huge,
        Tone,
    }

    const BUFFERS: [Buffer; 7] = [
        Buffer::Random,
        Buffer::Silence,
        Buffer::Dc,
        Buffer::Impulses,
        Buffer::Denormal,
        Buffer::Huge,
        Buffer::Tone,
    ];

    fn buffer_frame(rng: &mut Rng, buffer: Buffer, index: usize) -> (f32, f32) {
        match buffer {
            Buffer::Random => (rng.pick(&HOSTILE), rng.pick(&HOSTILE)),
            Buffer::Silence => (0.0, 0.0),
            Buffer::Dc => (0.5, -0.25),
            Buffer::Impulses => {
                if index.is_multiple_of(37) {
                    (1.0e6, -1.0e6)
                } else {
                    (0.0, 0.0)
                }
            }
            Buffer::Denormal => (f32::MIN_POSITIVE, -f32::MIN_POSITIVE),
            Buffer::Huge => (f32::MAX, -f32::MAX),
            Buffer::Tone => {
                let sample = (index as f32 * 0.05).sin() * 0.5;
                (sample, -sample)
            }
        }
    }

    /// One hostile write per public section setting. Both the production bus
    /// and the reference model are driven from the same draw, so the model
    /// sees exactly the raw values the sweep wrote.
    #[derive(Clone, Copy, Debug)]
    struct HostileSettings {
        eq: [(f32, f32, f32, bool); 3],
        compressor: CompressorSettings,
        limiter_enabled: bool,
        limiter_threshold: f32,
    }

    fn hostile_settings(rng: &mut Rng) -> HostileSettings {
        let mut eq = [(0.0f32, 0.0f32, 0.0f32, false); 3];
        for slot in &mut eq {
            *slot = (rng.pick(&HOSTILE), rng.pick(&HOSTILE), rng.pick(&HOSTILE), rng.coin());
        }
        HostileSettings {
            eq,
            compressor: CompressorSettings {
                enabled: rng.coin(),
                threshold_db: rng.pick(&HOSTILE),
                ratio: rng.pick(&HOSTILE),
                attack_seconds: rng.pick(&HOSTILE),
                release_seconds: rng.pick(&HOSTILE),
                knee_db: rng.pick(&HOSTILE),
                makeup_db: rng.pick(&HOSTILE),
            },
            limiter_enabled: rng.coin(),
            limiter_threshold: rng.pick(&HOSTILE),
        }
    }

    /// Writes hostile values into every public section setting.
    fn hostile_config(rng: &mut Rng, bus: &mut MasterBus) {
        apply_hostile_settings(hostile_settings(rng), bus);
    }

    fn apply_hostile_settings(settings: HostileSettings, bus: &mut MasterBus) {
        for (index, band) in EqBand::ALL.iter().enumerate() {
            let (frequency, gain, q, enabled) = settings.eq[index];
            bus.eq_mut(*band).configure(frequency, gain, q);
            bus.eq_mut(*band).set_enabled(enabled);
        }
        bus.compressor_mut().set_settings(settings.compressor);
        bus.limiter_mut().set_enabled(settings.limiter_enabled);
        bus.limiter_mut().set_threshold(settings.limiter_threshold);
    }

    /// The invariants the public getters must keep after any hostile write.
    fn assert_bus_invariants(bus: &MasterBus) {
        assert!(
            (MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&bus.sample_rate()),
            "rate {} escaped the documented range",
            bus.sample_rate()
        );
        for band in EqBand::ALL {
            let filter = bus.eq(band);
            let max_frequency = (bus.sample_rate() * 0.45).max(MIN_FREQUENCY_HZ);
            assert!(
                (MIN_FREQUENCY_HZ..=max_frequency).contains(&filter.frequency_hz()),
                "band {band:?} frequency {} outside 10..={max_frequency}",
                filter.frequency_hz()
            );
            assert!(
                filter.gain_db().abs() <= MAX_GAIN_DB,
                "band {band:?} gain {}",
                filter.gain_db()
            );
            assert!(
                (MIN_Q..=MAX_Q).contains(&filter.q()),
                "band {band:?} Q {}",
                filter.q()
            );
            let coefficients = filter.coefficients();
            for coefficient in [
                coefficients.b0,
                coefficients.b1,
                coefficients.b2,
                coefficients.a1,
                coefficients.a2,
            ] {
                assert!(
                    coefficient.is_finite(),
                    "band {band:?} coefficient {coefficient}"
                );
            }
            assert!(
                coefficients.pole_radius() < 1.0,
                "band {band:?} unstable: pole radius {}",
                coefficients.pole_radius()
            );
        }
        let settings = bus.compressor().settings();
        assert!((-96.0..=24.0).contains(&settings.threshold_db));
        assert!((1.0..=20.0).contains(&settings.ratio));
        assert!((1.0e-4..=2.0).contains(&settings.attack_seconds));
        assert!((1.0e-3..=10.0).contains(&settings.release_seconds));
        assert!((0.0..=24.0).contains(&settings.knee_db));
        assert!((-24.0..=24.0).contains(&settings.makeup_db));
        assert!((0.05..=0.99).contains(&bus.limiter().threshold()));
    }

    /// One seeded run over every rate: each case resets, proves a zero buffer
    /// is exact silence, then processes changing hostile configs and returns a
    /// bit transcript for the replay check.
    fn run_master_bus_hostile_sweep(seed: u32) -> Vec<u32> {
        const CASES_PER_RATE: usize = 6;
        const FRAMES_PER_CASE: usize = 256;
        const RECONFIGURE_EVERY: usize = 32;

        let zero_frames = FADE_SAMPLES as usize;
        let ceiling = LIMITER_CEILING as f32 + 1.0e-6;
        let mut rng = Rng::new(seed);
        let mut transcript = Vec::new();
        for rate in RATES {
            let mut bus = MasterBus::new(rate);
            assert_bus_invariants(&bus);
            for case in 0..CASES_PER_RATE {
                hostile_config(&mut rng, &mut bus);
                assert_bus_invariants(&bus);
                // Cleared memory: a zero buffer must come out as exact
                // silence whatever the configuration.
                bus.reset();
                for frame in 0..zero_frames {
                    let (left, right) = bus.process_frame(0.0, 0.0);
                    assert_eq!(
                        (left, right),
                        (0.0, 0.0),
                        "rate {rate} case {case} zero frame {frame}"
                    );
                    transcript.push(left.to_bits());
                    transcript.push(right.to_bits());
                }

                let buffer = rng.pick(&BUFFERS);
                // Frames since any section was last active. Once it exceeds a
                // full fade the chain is in pure bypass and must be
                // bit-identical to its input (including NaN/inf).
                let mut quiet_frames = 0usize;
                for frame in 0..FRAMES_PER_CASE {
                    if frame > 0 && frame.is_multiple_of(RECONFIGURE_EVERY) {
                        if rng.coin() {
                            hostile_config(&mut rng, &mut bus);
                            assert_bus_invariants(&bus);
                        } else {
                            // Toggle one band mid-stream, keeping its settings.
                            let band = rng.pick(&EqBand::ALL);
                            let filter = bus.eq_mut(band);
                            let enabled = filter.enabled();
                            filter.set_enabled(!enabled);
                        }
                    }
                    let (input_left, input_right) = buffer_frame(&mut rng, buffer, frame);
                    if bus.is_active() {
                        quiet_frames = 0;
                    } else {
                        quiet_frames += 1;
                    }
                    let (left, right) = bus.process_frame(input_left, input_right);
                    transcript.push(left.to_bits());
                    transcript.push(right.to_bits());

                    // No invented non-finite values: anything non-finite is
                    // the documented bypass passthrough, and a finite input
                    // always comes out finite.
                    for (input, output) in
                        [(input_left, left), (input_right, right)]
                    {
                        if input.is_finite() {
                            assert!(
                                output.is_finite(),
                                "rate {rate} case {case} frame {frame}: {input} -> {output}"
                            );
                        } else {
                            assert!(
                                output.is_finite() || output.to_bits() == input.to_bits(),
                                "rate {rate} case {case} frame {frame}: \
                                 {input} became {output}"
                            );
                        }
                    }
                    if quiet_frames > zero_frames {
                        assert_eq!(
                            (left.to_bits(), right.to_bits()),
                            (input_left.to_bits(), input_right.to_bits()),
                            "rate {rate} case {case} frame {frame}: \
                             pure bypass must be bit-identical"
                        );
                    }
                    if bus.limiter().enabled() {
                        assert!(
                            left.abs() <= ceiling && right.abs() <= ceiling,
                            "rate {rate} case {case} frame {frame}: \
                             ({left}, {right}) escaped the limiter ceiling {ceiling}"
                        );
                    }
                    let compressor = bus.compressor();
                    let gain = compressor.current_gain();
                    assert!(
                        gain.is_finite() && (1.0e-6..=1.0).contains(&gain),
                        "rate {rate} case {case} frame {frame}: envelope {gain}"
                    );
                    let meter = compressor.gain_reduction_db();
                    assert!(
                        meter.is_finite() && (0.0..=120.0).contains(&meter),
                        "rate {rate} case {case} frame {frame}: meter {meter}"
                    );
                }
            }
        }
        transcript
    }

    #[test]
    fn hostile_master_bus_sweep_stays_finite_and_bounded() {
        let transcript = run_master_bus_hostile_sweep(0x0BAD_5EED);
        assert_eq!(
            transcript.len(),
            RATES.len() * 6 * (FADE_SAMPLES as usize + 256) * 2
        );
    }

    #[test]
    fn the_hostile_master_bus_sweep_is_deterministic() {
        let first = run_master_bus_hostile_sweep(0xA5A5_5EED);
        assert_eq!(
            first,
            run_master_bus_hostile_sweep(0xA5A5_5EED),
            "the same seed must replay bit-exactly"
        );
        assert_ne!(
            first,
            run_master_bus_hostile_sweep(0xA5A5_5EEE),
            "the seed must select the cases"
        );
    }

    #[test]
    fn toggling_a_band_mid_stream_follows_the_documented_fade() {
        // The dry/wet blend ramps by exactly 1/FADE_SAMPLES per sample, so
        // during a toggle the output must be the linear blend of the bypassed
        // and the fully filtered signal: no step beyond that ramp can appear.
        let corpus = [
            0.0f32,
            0.5,
            -0.5,
            1.0,
            -1.0,
            0.25,
            -0.25,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
        ];
        let configurations = [
            (200.0f32, 12.0f32, std::f32::consts::FRAC_1_SQRT_2),
            (f32::NAN, f32::INFINITY, f32::NAN),
            (-1.0e9, 1.0e9, 20.0),
            (1_000.0, -24.0, MIN_Q),
            (f32::MAX, -f32::MAX, f32::MAX),
        ];
        for rate in [22.05f32, 44_100.0, 48_000.0, 192_000.0, 768_000.0] {
            for band in EqBand::ALL {
                for (frequency, gain, q) in configurations {
                    let mut fully = Biquad::new(band, rate);
                    fully.configure(frequency, gain, q);
                    fully.set_enabled(true);
                    let mut bypassed = Biquad::new(band, rate);
                    bypassed.configure(frequency, gain, q);
                    let mut toggled = Biquad::new(band, rate);
                    toggled.configure(frequency, gain, q);

                    // The filter state is independent of the bypass, so all
                    // three stay in lockstep while warming up.
                    let mut index = 0usize;
                    for _ in 0..2_000 {
                        let value = corpus[index % corpus.len()];
                        index += 1;
                        fully.process_mono(value);
                        bypassed.process_mono(value);
                        toggled.process_mono(value);
                    }

                    toggled.set_enabled(true);
                    for step in 1..=FADE_SAMPLES as usize {
                        let value = corpus[index % corpus.len()];
                        index += 1;
                        let filtered = fully.process_mono(value);
                        let dry = bypassed.process_mono(value);
                        let blended = toggled.process_mono(value);
                        let mix = step as f32 / FADE_SAMPLES;
                        let expected = saturate(dry + (filtered - dry) * mix);
                        assert!(
                            (blended - expected).abs()
                                <= 1.0e-5 * (1.0 + expected.abs()),
                            "rate {rate} band {band:?} f {frequency} g {gain} q {q} \
                             step {step}: {blended} != {expected}"
                        );
                        // A convex blend can never overshoot its endpoints.
                        assert!(
                            blended.abs()
                                <= dry.abs().max(filtered.abs()) + 1.0e-6,
                            "rate {rate} band {band:?} step {step}: \
                             {blended} overshot ({dry}, {filtered})"
                        );
                    }
                    // The fade completed: the output is the filtered signal.
                    let value = corpus[index % corpus.len()];
                    index += 1;
                    assert_eq!(
                        toggled.process_mono(value).to_bits(),
                        fully.process_mono(value).to_bits(),
                        "rate {rate} band {band:?}: fade did not land on the wet signal"
                    );

                    // Disabling ramps back down to exact bypass.
                    toggled.set_enabled(false);
                    for step in (0..FADE_SAMPLES as usize).rev() {
                        let value = corpus[index % corpus.len()];
                        index += 1;
                        let filtered = fully.process_mono(value);
                        let dry = bypassed.process_mono(value);
                        let blended = toggled.process_mono(value);
                        let mix = step as f32 / FADE_SAMPLES;
                        let expected = saturate(dry + (filtered - dry) * mix);
                        assert!(
                            (blended - expected).abs()
                                <= 1.0e-5 * (1.0 + expected.abs()),
                            "rate {rate} band {band:?} disable step {step}: \
                             {blended} != {expected}"
                        );
                    }
                    let value = corpus[index % corpus.len()];
                    assert_eq!(
                        toggled.process_mono(value).to_bits(),
                        value.to_bits(),
                        "rate {rate} band {band:?}: disable did not restore bypass"
                    );
                }
            }
        }
    }

    // -- Independent reference model ---------------------------------------
    //
    // A scalar re-derivation of the master-bus contract from the formulas and
    // the documented ranges: the RBJ biquad design, the transposed
    // direct-form-II recursion with its dry/wet fade, the stereo-linked
    // soft-knee compressor and the tanh limiter. It never calls the
    // production structs. Every contract constant is re-declared below, so a
    // changed production value shows up as a disagreement instead of
    // silently agreeing.

    /// A wrong-constant class the mutation harness injects into the model.
    ///
    /// The shipped code is never modified: each mutant re-runs the reference
    /// with exactly one plausible production bug and the production
    /// comparison must reject it. Because the correct reference agrees with
    /// production within tolerance, a mutant further than that from
    /// production proves the check would reject a production copy carrying
    /// the same bug.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Mutation {
        None,
        /// A biquad's `b1` coefficient sign flipped.
        CoefficientSign,
        /// The makeup gain converted with `10^(dB/10)` instead of
        /// `10^(dB/20)`.
        GainStaging,
        /// The attack and release smoothing coefficients swapped.
        AttackReleaseSwap,
        /// The limiter guard at exactly `1.0` instead of `1.0 - 1e-6`.
        LimiterGuard,
    }

    // Contract constants re-declared from the documentation, never imported
    // from the production module.
    const M_FALLBACK_RATE: f32 = 48_000.0;
    const M_MIN_RATE: f32 = 22.05;
    const M_MAX_RATE: f32 = 768_000.0;
    const M_MIN_FREQUENCY_HZ: f32 = 10.0;
    const M_MAX_GAIN_DB: f32 = 24.0;
    const M_MIN_Q: f32 = 0.1;
    const M_MAX_Q: f32 = 20.0;
    const M_MAX_SHELF_Q: f32 = 2.0;
    const M_FADE_SAMPLES: f32 = 64.0;
    const M_DEFAULT_LIMITER_THRESHOLD: f32 = 0.8;
    const M_LIMITER_GUARD: f64 = 1.0 - 1.0e-6;

    fn m_rate(sample_rate: f32) -> f32 {
        if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate.clamp(M_MIN_RATE, M_MAX_RATE)
        } else {
            M_FALLBACK_RATE
        }
    }

    fn m_clamp(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
        if value.is_finite() {
            value.clamp(min, max)
        } else {
            fallback
        }
    }

    fn m_sample(sample: f32) -> f32 {
        if sample.is_finite() {
            sample
        } else {
            0.0
        }
    }

    fn m_saturate(sample: f32) -> f32 {
        if sample.is_nan() {
            0.0
        } else {
            sample.clamp(-f32::MAX, f32::MAX)
        }
    }

    fn m_saturate_wide(sample: f64) -> f32 {
        if sample.is_nan() {
            0.0
        } else {
            sample.clamp(-(f32::MAX as f64), f32::MAX as f64) as f32
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ModelBand {
        LowShelf,
        Peak,
        HighShelf,
    }

    impl ModelBand {
        const ALL: [ModelBand; 3] = [ModelBand::LowShelf, ModelBand::Peak, ModelBand::HighShelf];

        const fn index(self) -> usize {
            match self {
                ModelBand::LowShelf => 0,
                ModelBand::Peak => 1,
                ModelBand::HighShelf => 2,
            }
        }

        fn default_frequency_hz(self) -> f32 {
            match self {
                ModelBand::LowShelf => 200.0,
                ModelBand::Peak => 1_000.0,
                ModelBand::HighShelf => 4_000.0,
            }
        }
    }

    /// Normalised biquad coefficients, designed independently of production.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct ModelCoefficients {
        b0: f64,
        b1: f64,
        b2: f64,
        a1: f64,
        a2: f64,
    }

    impl ModelCoefficients {
        const IDENTITY: Self = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        };

        /// RBJ cookbook design in `f64` for already-clamped parameters.
        fn design(
            band: ModelBand,
            sample_rate: f32,
            frequency_hz: f32,
            gain_db: f32,
            q: f32,
        ) -> Self {
            let sample_rate = m_rate(sample_rate) as f64;
            let amplitude = 10f64.powf(gain_db as f64 / 40.0);
            let w0 = std::f64::consts::TAU * frequency_hz as f64 / sample_rate;
            let (sin_w0, cos_w0) = w0.sin_cos();
            let q = q as f64;
            let (b0, b1, b2, a0, a1, a2) = match band {
                ModelBand::Peak => {
                    let alpha = sin_w0 / (2.0 * q);
                    (
                        1.0 + alpha * amplitude,
                        -2.0 * cos_w0,
                        1.0 - alpha * amplitude,
                        1.0 + alpha / amplitude,
                        -2.0 * cos_w0,
                        1.0 - alpha / amplitude,
                    )
                }
                ModelBand::LowShelf => {
                    let alpha = m_shelf_alpha(sin_w0, amplitude, q);
                    let beta = 2.0 * amplitude.sqrt() * alpha;
                    (
                        amplitude * ((amplitude + 1.0) - (amplitude - 1.0) * cos_w0 + beta),
                        2.0 * amplitude * ((amplitude - 1.0) - (amplitude + 1.0) * cos_w0),
                        amplitude * ((amplitude + 1.0) - (amplitude - 1.0) * cos_w0 - beta),
                        (amplitude + 1.0) + (amplitude - 1.0) * cos_w0 + beta,
                        -2.0 * ((amplitude - 1.0) + (amplitude + 1.0) * cos_w0),
                        (amplitude + 1.0) + (amplitude - 1.0) * cos_w0 - beta,
                    )
                }
                ModelBand::HighShelf => {
                    let alpha = m_shelf_alpha(sin_w0, amplitude, q);
                    let beta = 2.0 * amplitude.sqrt() * alpha;
                    (
                        amplitude * ((amplitude + 1.0) + (amplitude - 1.0) * cos_w0 + beta),
                        -2.0 * amplitude * ((amplitude - 1.0) + (amplitude + 1.0) * cos_w0),
                        amplitude * ((amplitude + 1.0) + (amplitude - 1.0) * cos_w0 - beta),
                        (amplitude + 1.0) - (amplitude - 1.0) * cos_w0 + beta,
                        2.0 * ((amplitude - 1.0) - (amplitude + 1.0) * cos_w0),
                        (amplitude + 1.0) - (amplitude - 1.0) * cos_w0 - beta,
                    )
                }
            };
            if !a0.is_finite() || a0.abs() < 1.0e-12 {
                return Self::IDENTITY;
            }
            Self {
                b0: b0 / a0,
                b1: b1 / a0,
                b2: b2 / a0,
                a1: a1 / a0,
                a2: a2 / a0,
            }
            .stabilized()
        }

        /// Radius of the furthest pole of `z^2 + a1 z + a2`.
        fn pole_radius(self) -> f64 {
            let discriminant = self.a1 * self.a1 - 4.0 * self.a2;
            if discriminant >= 0.0 {
                let root = discriminant.sqrt();
                ((-self.a1 + root) * 0.5)
                    .abs()
                    .max(((-self.a1 - root) * 0.5).abs())
            } else {
                self.a2.abs().sqrt()
            }
        }

        /// Scales poles outside the unit circle back into it (documented
        /// contract: a ~1e-6 margin, not a discarded band).
        fn stabilized(self) -> Self {
            let finite = [self.b0, self.b1, self.b2, self.a1, self.a2]
                .iter()
                .all(|coefficient| coefficient.is_finite());
            if !finite {
                return Self::IDENTITY;
            }
            let radius = self.pole_radius();
            if radius >= 1.0 {
                let scale = (1.0 - 1.0e-6) / radius;
                return Self {
                    a1: self.a1 * scale,
                    a2: self.a2 * scale * scale,
                    ..self
                };
            }
            self
        }
    }

    /// RBJ shelf alpha (Q is the shelf slope), radicand floored.
    fn m_shelf_alpha(sin_w0: f64, amplitude: f64, q: f64) -> f64 {
        let slope = q.clamp(0.1, M_MAX_SHELF_Q as f64);
        let radicand = ((amplitude + 1.0 / amplitude) * (1.0 / slope - 1.0) + 2.0).max(1.0e-8);
        sin_w0 * 0.5 * radicand.sqrt()
    }

    #[derive(Clone)]
    struct ModelBiquad {
        band: ModelBand,
        sample_rate: f32,
        coefficients: ModelCoefficients,
        state: [[f64; 2]; 2],
        mix: f32,
        enabled: bool,
        frequency_hz: f32,
        gain_db: f32,
        q: f32,
        mutation: Mutation,
    }

    impl ModelBiquad {
        fn new(band: ModelBand, sample_rate: f32, mutation: Mutation) -> Self {
            let mut filter = Self {
                band,
                sample_rate: m_rate(sample_rate),
                coefficients: ModelCoefficients::IDENTITY,
                state: [[0.0; 2]; 2],
                mix: 0.0,
                enabled: false,
                frequency_hz: band.default_frequency_hz(),
                gain_db: 0.0,
                q: std::f32::consts::FRAC_1_SQRT_2,
                mutation,
            };
            let (frequency, gain, q) = (filter.frequency_hz, filter.gain_db, filter.q);
            filter.configure(frequency, gain, q);
            filter
        }

        fn set_enabled(&mut self, enabled: bool) {
            self.enabled = enabled;
        }

        fn configure(&mut self, frequency_hz: f32, gain_db: f32, q: f32) {
            let max_frequency = (self.sample_rate * 0.45).max(M_MIN_FREQUENCY_HZ);
            let fallback = self
                .band
                .default_frequency_hz()
                .clamp(M_MIN_FREQUENCY_HZ, max_frequency);
            self.frequency_hz = m_clamp(frequency_hz, M_MIN_FREQUENCY_HZ, max_frequency, fallback);
            self.gain_db = m_clamp(gain_db, -M_MAX_GAIN_DB, M_MAX_GAIN_DB, 0.0);
            let max_q = match self.band {
                ModelBand::Peak => M_MAX_Q,
                ModelBand::LowShelf | ModelBand::HighShelf => M_MAX_SHELF_Q,
            };
            self.q = m_clamp(q, M_MIN_Q, max_q, std::f32::consts::FRAC_1_SQRT_2);
            self.coefficients = ModelCoefficients::design(
                self.band,
                self.sample_rate,
                self.frequency_hz,
                self.gain_db,
                self.q,
            );
            if self.mutation == Mutation::CoefficientSign {
                self.coefficients.b1 = -self.coefficients.b1;
            }
        }

        fn reset(&mut self) {
            self.state = [[0.0; 2]; 2];
            self.mix = 0.0;
        }

        fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
            let filtered_left = self.process_channel(0, left);
            let filtered_right = self.process_channel(1, right);
            let mix = self.advance_mix();
            if mix <= 0.0 {
                return (left, right);
            }
            let dry_left = m_sample(left);
            let dry_right = m_sample(right);
            if mix >= 1.0 {
                return (filtered_left, filtered_right);
            }
            (
                m_saturate(dry_left + (filtered_left - dry_left) * mix),
                m_saturate(dry_right + (filtered_right - dry_right) * mix),
            )
        }

        fn process_channel(&mut self, channel: usize, sample: f32) -> f32 {
            let input = m_sample(sample) as f64;
            let coefficients = self.coefficients;
            let state = &mut self.state[channel];
            let output = coefficients.b0 * input + state[0];
            state[0] = coefficients.b1 * input - coefficients.a1 * output + state[1];
            state[1] = coefficients.b2 * input - coefficients.a2 * output;
            if !state[0].is_finite() || !state[1].is_finite() {
                *state = [0.0; 2];
            }
            m_saturate_wide(output)
        }

        fn advance_mix(&mut self) -> f32 {
            let step = 1.0 / M_FADE_SAMPLES;
            let target = if self.enabled { 1.0 } else { 0.0 };
            if self.mix < target {
                self.mix = (self.mix + step).min(target);
            } else if self.mix > target {
                self.mix = (self.mix - step).max(target);
            }
            self.mix
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct ModelCompressorSettings {
        enabled: bool,
        threshold_db: f32,
        ratio: f32,
        attack_seconds: f32,
        release_seconds: f32,
        knee_db: f32,
        makeup_db: f32,
    }

    impl ModelCompressorSettings {
        fn sanitized(self) -> Self {
            Self {
                enabled: self.enabled,
                threshold_db: m_clamp(self.threshold_db, -96.0, 24.0, -18.0),
                ratio: m_clamp(self.ratio, 1.0, 20.0, 4.0),
                attack_seconds: m_clamp(self.attack_seconds, 1.0e-4, 2.0, 0.005),
                release_seconds: m_clamp(self.release_seconds, 1.0e-3, 10.0, 0.1),
                knee_db: m_clamp(self.knee_db, 0.0, 24.0, 6.0),
                makeup_db: m_clamp(self.makeup_db, -24.0, 24.0, 0.0),
            }
        }
    }

    #[derive(Clone)]
    struct ModelCompressor {
        settings: ModelCompressorSettings,
        sample_rate: f32,
        envelope: f32,
        gain_reduction_db: f32,
        attack_coefficient: f32,
        release_coefficient: f32,
        mutation: Mutation,
    }

    impl ModelCompressor {
        fn new(sample_rate: f32, mutation: Mutation) -> Self {
            let mut compressor = Self {
                settings: ModelCompressorSettings {
                    enabled: false,
                    threshold_db: -18.0,
                    ratio: 4.0,
                    attack_seconds: 0.005,
                    release_seconds: 0.1,
                    knee_db: 6.0,
                    makeup_db: 0.0,
                },
                sample_rate: m_rate(sample_rate),
                envelope: 1.0,
                gain_reduction_db: 0.0,
                attack_coefficient: 0.0,
                release_coefficient: 0.0,
                mutation,
            };
            compressor.recompute_coefficients();
            compressor
        }

        fn set_settings(&mut self, settings: ModelCompressorSettings) {
            self.settings = settings.sanitized();
            self.recompute_coefficients();
        }

        fn reset(&mut self) {
            self.envelope = 1.0;
            self.gain_reduction_db = 0.0;
        }

        fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
            let safe_left = m_sample(left);
            let safe_right = m_sample(right);
            let detector = safe_left.abs().max(safe_right.abs()).max(1.0e-9);
            let level_db = 20.0 * detector.log10();
            let target = 10f32
                .powf(self.target_gain_db(level_db) / 20.0)
                .clamp(0.0, 1.0);
            let attacking = target < self.envelope;
            let coefficient = if self.mutation == Mutation::AttackReleaseSwap {
                if attacking {
                    self.release_coefficient
                } else {
                    self.attack_coefficient
                }
            } else if attacking {
                self.attack_coefficient
            } else {
                self.release_coefficient
            };
            self.envelope = coefficient * self.envelope + (1.0 - coefficient) * target;
            if !self.envelope.is_finite() {
                self.envelope = 1.0;
            }
            self.envelope = self.envelope.clamp(1.0e-6, 1.0);

            if !self.settings.enabled {
                self.gain_reduction_db = 0.0;
                return (left, right);
            }

            let reduction_db = -20.0 * self.envelope.log10();
            self.gain_reduction_db = if reduction_db > 0.0 {
                reduction_db
            } else {
                0.0
            };
            let makeup = if self.mutation == Mutation::GainStaging {
                10f32.powf(self.settings.makeup_db / 10.0)
            } else {
                10f32.powf(self.settings.makeup_db / 20.0)
            };
            let gain = self.envelope * makeup;
            (m_saturate(safe_left * gain), m_saturate(safe_right * gain))
        }

        fn target_gain_db(&self, level_db: f32) -> f32 {
            let over_db = level_db - self.settings.threshold_db;
            let slope = 1.0 / self.settings.ratio - 1.0;
            let knee = self.settings.knee_db;
            if knee > 0.0 && over_db > -knee * 0.5 && over_db < knee * 0.5 {
                slope * (over_db + knee * 0.5).powi(2) / (2.0 * knee)
            } else if over_db >= knee * 0.5 {
                slope * over_db
            } else {
                0.0
            }
        }

        fn recompute_coefficients(&mut self) {
            self.attack_coefficient =
                m_smoothing_coefficient(self.settings.attack_seconds, self.sample_rate);
            self.release_coefficient =
                m_smoothing_coefficient(self.settings.release_seconds, self.sample_rate);
        }
    }

    /// One-pole smoothing coefficient for a time constant in seconds.
    fn m_smoothing_coefficient(seconds: f32, sample_rate: f32) -> f32 {
        let samples = (seconds * sample_rate).max(1.0);
        (-1.0 / samples).exp().clamp(0.0, 0.999_999)
    }

    #[derive(Clone, Copy)]
    struct ModelLimiter {
        enabled: bool,
        threshold: f32,
        mutation: Mutation,
    }

    impl ModelLimiter {
        fn new(mutation: Mutation) -> Self {
            Self {
                enabled: false,
                threshold: M_DEFAULT_LIMITER_THRESHOLD,
                mutation,
            }
        }

        fn set_enabled(&mut self, enabled: bool) {
            self.enabled = enabled;
        }

        fn set_threshold(&mut self, threshold: f32) {
            self.threshold = m_clamp(threshold, 0.05, 0.99, M_DEFAULT_LIMITER_THRESHOLD);
        }

        fn process(&mut self, sample: f32) -> f32 {
            if !self.enabled {
                return sample;
            }
            let sample = if sample.is_nan() { 0.0 } else { sample };
            let magnitude = sample.abs();
            if magnitude <= self.threshold {
                return sample;
            }
            let headroom = (1.0 - self.threshold).max(1.0e-6) as f64;
            let excess = ((magnitude - self.threshold) as f64 / headroom).tanh();
            let guard = if self.mutation == Mutation::LimiterGuard {
                1.0
            } else {
                M_LIMITER_GUARD
            };
            let shaped = (self.threshold as f64 + headroom * excess).min(guard) as f32;
            shaped.copysign(sample)
        }
    }

    #[derive(Clone)]
    struct ModelBus {
        eq: [ModelBiquad; 3],
        compressor: ModelCompressor,
        limiter: ModelLimiter,
    }

    impl ModelBus {
        fn new(sample_rate: f32, mutation: Mutation) -> Self {
            let sample_rate = m_rate(sample_rate);
            Self {
                eq: [
                    ModelBiquad::new(ModelBand::LowShelf, sample_rate, mutation),
                    ModelBiquad::new(ModelBand::Peak, sample_rate, mutation),
                    ModelBiquad::new(ModelBand::HighShelf, sample_rate, mutation),
                ],
                compressor: ModelCompressor::new(sample_rate, mutation),
                limiter: ModelLimiter::new(mutation),
            }
        }

        fn eq_mut(&mut self, band: ModelBand) -> &mut ModelBiquad {
            &mut self.eq[band.index()]
        }

        fn reset(&mut self) {
            for band in &mut self.eq {
                band.reset();
            }
            self.compressor.reset();
        }

        fn process_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
            let mut left = left;
            let mut right = right;
            for band in &mut self.eq {
                (left, right) = band.process_stereo(left, right);
            }
            (left, right) = self.compressor.process_stereo(left, right);
            (self.limiter.process(left), self.limiter.process(right))
        }
    }

    // -- Reference-model comparison ----------------------------------------

    /// One compared stage of the signal path.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Stage {
        EqCoefficients,
        EqSamples,
        Compressor,
        Limiter,
        Chain,
    }

    impl Stage {
        const ALL: [Stage; 5] = [
            Stage::EqCoefficients,
            Stage::EqSamples,
            Stage::Compressor,
            Stage::Limiter,
            Stage::Chain,
        ];

        fn index(self) -> usize {
            match self {
                Stage::EqCoefficients => 0,
                Stage::EqSamples => 1,
                Stage::Compressor => 2,
                Stage::Limiter => 3,
                Stage::Chain => 4,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Stage::EqCoefficients => "eq coefficients",
                Stage::EqSamples => "eq samples",
                Stage::Compressor => "compressor",
                Stage::Limiter => "limiter",
                Stage::Chain => "chain",
            }
        }

        /// Stated tolerance: normalised by `max(1, |expected|)`, so it is
        /// absolute below unity and relative above it. The limiter is tight
        /// because its only irreducible disagreement class is the 1e-6
        /// guard.
        fn tolerance(self) -> f32 {
            match self {
                Stage::EqCoefficients => 1.0e-9,
                Stage::EqSamples => 1.0e-4,
                Stage::Compressor => 1.0e-4,
                Stage::Limiter => 1.0e-7,
                Stage::Chain => 2.0e-4,
            }
        }
    }

    /// Worst normalised deviation per stage, plus where it happened.
    struct DeviationReport {
        worst: [f32; 5],
        comparisons: [usize; 5],
        context: [String; 5],
    }

    impl DeviationReport {
        fn new() -> Self {
            Self {
                worst: [0.0; 5],
                comparisons: [0; 5],
                context: std::array::from_fn(|_| String::new()),
            }
        }

        fn observe(&mut self, stage: Stage, actual: f32, expected: f32, context: &str) {
            self.record(stage, actual as f64, expected as f64, context);
        }

        fn observe_wide(&mut self, stage: Stage, actual: f64, expected: f64, context: &str) {
            self.record(stage, actual, expected, context);
        }

        fn record(&mut self, stage: Stage, actual: f64, expected: f64, context: &str) {
            let index = stage.index();
            self.comparisons[index] += 1;
            if actual.to_bits() == expected.to_bits() {
                return;
            }
            let deviation = if actual.is_nan() && expected.is_nan() {
                0.0
            } else if actual.is_finite() && expected.is_finite() {
                ((actual - expected).abs() / expected.abs().max(1.0)) as f32
            } else {
                f32::INFINITY
            };
            if deviation > self.worst[index] {
                self.worst[index] = deviation;
                self.context[index] = context.to_string();
            }
        }

        fn worst(&self, stage: Stage) -> f32 {
            self.worst[stage.index()]
        }

        fn context(&self, stage: Stage) -> &str {
            let context = &self.context[stage.index()];
            if context.is_empty() {
                "-"
            } else {
                context
            }
        }

        fn summary(&self) -> String {
            let mut parts = Vec::new();
            for stage in Stage::ALL {
                parts.push(format!(
                    "{}: worst {:.3e} over {} comparisons (tolerance {:.1e}; at {})",
                    stage.label(),
                    self.worst(stage),
                    self.comparisons[stage.index()],
                    stage.tolerance(),
                    self.context(stage),
                ));
            }
            parts.join("; ")
        }
    }

    /// Maps a production band onto the reference band with the same role.
    fn model_band(band: EqBand) -> ModelBand {
        match band {
            EqBand::LowShelf => ModelBand::LowShelf,
            EqBand::Peak => ModelBand::Peak,
            EqBand::HighShelf => ModelBand::HighShelf,
        }
    }

    /// Copies the raw compressor settings into the reference's own type. The
    /// reference sanitises them itself.
    fn model_compressor_settings(settings: CompressorSettings) -> ModelCompressorSettings {
        ModelCompressorSettings {
            enabled: settings.enabled,
            threshold_db: settings.threshold_db,
            ratio: settings.ratio,
            attack_seconds: settings.attack_seconds,
            release_seconds: settings.release_seconds,
            knee_db: settings.knee_db,
            makeup_db: settings.makeup_db,
        }
    }

    fn apply_hostile_to_model(settings: HostileSettings, model: &mut ModelBus) {
        for (index, band) in ModelBand::ALL.iter().enumerate() {
            let (frequency, gain, q, enabled) = settings.eq[index];
            model.eq_mut(*band).configure(frequency, gain, q);
            model.eq_mut(*band).set_enabled(enabled);
        }
        model
            .compressor
            .set_settings(model_compressor_settings(settings.compressor));
        model.limiter.set_enabled(settings.limiter_enabled);
        model.limiter.set_threshold(settings.limiter_threshold);
    }

    fn compare_coefficients(
        bus: &MasterBus,
        model: &ModelBus,
        context: &str,
        report: &mut DeviationReport,
    ) {
        for band in EqBand::ALL {
            let production = bus.eq(band);
            let reference = &model.eq[model_band(band).index()];
            report.observe(
                Stage::EqCoefficients,
                production.frequency_hz(),
                reference.frequency_hz,
                context,
            );
            report.observe(
                Stage::EqCoefficients,
                production.gain_db(),
                reference.gain_db,
                context,
            );
            report.observe(Stage::EqCoefficients, production.q(), reference.q, context);
            let actual = production.coefficients();
            let expected = reference.coefficients;
            for (actual, expected) in [
                (actual.b0, expected.b0),
                (actual.b1, expected.b1),
                (actual.b2, expected.b2),
                (actual.a1, expected.a1),
                (actual.a2, expected.a2),
            ] {
                report.observe_wide(Stage::EqCoefficients, actual, expected, context);
            }
        }
    }

    /// Runs one frame through both implementations stage by stage, keeping
    /// each chain's own intermediate signal.
    fn compare_stages(
        bus: &mut MasterBus,
        model: &mut ModelBus,
        left: f32,
        right: f32,
        context: &str,
        report: &mut DeviationReport,
    ) {
        let mut production = (left, right);
        let mut reference = (left, right);
        for band in EqBand::ALL {
            let production_out = bus.eq_mut(band).process_stereo(production.0, production.1);
            let reference_out = model
                .eq_mut(model_band(band))
                .process_stereo(reference.0, reference.1);
            report.observe(Stage::EqSamples, production_out.0, reference_out.0, context);
            report.observe(Stage::EqSamples, production_out.1, reference_out.1, context);
            production = production_out;
            reference = reference_out;
        }

        let production_out = bus
            .compressor_mut()
            .process_stereo(production.0, production.1);
        let reference_out = model.compressor.process_stereo(reference.0, reference.1);
        report.observe(
            Stage::Compressor,
            production_out.0,
            reference_out.0,
            context,
        );
        report.observe(
            Stage::Compressor,
            production_out.1,
            reference_out.1,
            context,
        );
        let compressor = bus.compressor();
        report.observe(
            Stage::Compressor,
            compressor.gain_reduction_db(),
            model.compressor.gain_reduction_db,
            context,
        );
        report.observe(
            Stage::Compressor,
            compressor.current_gain(),
            model.compressor.envelope,
            context,
        );

        let limiter = bus.limiter_mut();
        let production_out = (
            limiter.process(production_out.0),
            limiter.process(production_out.1),
        );
        let reference_out = (
            model.limiter.process(reference_out.0),
            model.limiter.process(reference_out.1),
        );
        report.observe(Stage::Limiter, production_out.0, reference_out.0, context);
        report.observe(Stage::Limiter, production_out.1, reference_out.1, context);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Drive {
        Stagewise,
        Chain,
    }

    fn drive_frame(
        drive: Drive,
        bus: &mut MasterBus,
        model: &mut ModelBus,
        left: f32,
        right: f32,
        context: &str,
        report: &mut DeviationReport,
    ) {
        match drive {
            Drive::Stagewise => compare_stages(bus, model, left, right, context, report),
            Drive::Chain => {
                let production = bus.process_frame(left, right);
                let reference = model.process_frame(left, right);
                report.observe(Stage::Chain, production.0, reference.0, context);
                report.observe(Stage::Chain, production.1, reference.1, context);
            }
        }
    }

    /// The hostile sweep of `55461bb`, replayed against the reference: the
    /// same rates, hostile values, buffer shapes, section writes, mid-stream
    /// toggles and zero-buffer warmup, driven from one RNG stream.
    fn run_hostile_sweep(
        drive: Drive,
        mutation: Mutation,
        seed: u32,
        report: &mut DeviationReport,
    ) {
        const CASES_PER_RATE: usize = 6;
        const FRAMES_PER_CASE: usize = 256;
        const RECONFIGURE_EVERY: usize = 32;

        let mut rng = Rng::new(seed);
        for rate in RATES {
            let mut bus = MasterBus::new(rate);
            let mut model = ModelBus::new(rate, mutation);
            for case in 0..CASES_PER_RATE {
                let context = format!("rate {rate} case {case}");
                let settings = hostile_settings(&mut rng);
                apply_hostile_settings(settings, &mut bus);
                apply_hostile_to_model(settings, &mut model);
                compare_coefficients(&bus, &model, &context, report);
                bus.reset();
                model.reset();
                for frame in 0..M_FADE_SAMPLES as usize {
                    drive_frame(
                        drive,
                        &mut bus,
                        &mut model,
                        0.0,
                        0.0,
                        &format!("{context} zero {frame}"),
                        report,
                    );
                }
                let buffer = rng.pick(&BUFFERS);
                for frame in 0..FRAMES_PER_CASE {
                    if frame > 0 && frame.is_multiple_of(RECONFIGURE_EVERY) {
                        if rng.coin() {
                            let settings = hostile_settings(&mut rng);
                            apply_hostile_settings(settings, &mut bus);
                            apply_hostile_to_model(settings, &mut model);
                            compare_coefficients(&bus, &model, &context, report);
                        } else {
                            let band = rng.pick(&EqBand::ALL);
                            let enabled = !bus.eq(band).enabled();
                            bus.eq_mut(band).set_enabled(enabled);
                            model.eq_mut(model_band(band)).set_enabled(enabled);
                        }
                    }
                    let (left, right) = buffer_frame(&mut rng, buffer, frame);
                    drive_frame(
                        drive,
                        &mut bus,
                        &mut model,
                        left,
                        right,
                        &format!("{context} {buffer:?} {frame}"),
                        report,
                    );
                }
            }
        }
    }

    /// Deterministic probes that pin each mutation class to a specific
    /// number: makeup staging, a step through attack and release, and the
    /// limiter guard at the largest magnitude.
    fn run_contract_probes(mutation: Mutation, report: &mut DeviationReport) {
        const RATE: f32 = 48_000.0;

        // EQ: every band at the documented extremes of frequency, gain and Q.
        for band in EqBand::ALL {
            for (frequency, gain, q) in [
                (10.0f32, 24.0f32, 0.1f32),
                (10.0, -24.0, 20.0),
                (1_000.0, 12.0, std::f32::consts::FRAC_1_SQRT_2),
                (RATE * 0.45, 24.0, 20.0),
            ] {
                let mut bus = MasterBus::new(RATE);
                bus.eq_mut(band).configure(frequency, gain, q);
                bus.eq_mut(band).set_enabled(true);
                let mut model = ModelBus::new(RATE, mutation);
                model.eq_mut(model_band(band)).configure(frequency, gain, q);
                model.eq_mut(model_band(band)).set_enabled(true);
                compare_coefficients(&bus, &model, "eq probe", report);
                for frame in 0..256 {
                    let input = (frame as f32 * 0.11).sin() * 0.5;
                    let production = bus.process_frame(input, -input);
                    let reference = model.process_frame(input, -input);
                    report.observe(Stage::EqSamples, production.0, reference.0, "eq probe");
                    report.observe(Stage::EqSamples, production.1, reference.1, "eq probe");
                }
            }
        }

        // Compressor: makeup gain staging (ratio 1 keeps the gain at 1).
        let makeup = CompressorSettings {
            enabled: true,
            threshold_db: 0.0,
            ratio: 1.0,
            attack_seconds: 0.001,
            release_seconds: 0.05,
            knee_db: 0.0,
            makeup_db: 6.0,
        };
        let mut bus = MasterBus::new(RATE);
        bus.compressor_mut().set_settings(makeup);
        let mut model = ModelBus::new(RATE, mutation);
        model
            .compressor
            .set_settings(model_compressor_settings(makeup));
        for frame in 0..512 {
            let input = if frame % 2 == 0 { 0.1 } else { -0.1 };
            let production = bus.process_frame(input, input);
            let reference = model.process_frame(input, input);
            report.observe(Stage::Compressor, production.0, reference.0, "makeup probe");
        }

        // Compressor: a loud step then silence crosses attack and release.
        let step = CompressorSettings {
            enabled: true,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_seconds: 0.002,
            release_seconds: 0.05,
            knee_db: 0.0,
            makeup_db: 0.0,
        };
        let mut bus = MasterBus::new(RATE);
        bus.compressor_mut().set_settings(step);
        let mut model = ModelBus::new(RATE, mutation);
        model
            .compressor
            .set_settings(model_compressor_settings(step));
        for frame in 0..4_800 {
            let input = if frame < 2_400 { 0.9 } else { 0.0 };
            let production = bus.process_frame(input, input);
            let reference = model.process_frame(input, input);
            report.observe(
                Stage::Compressor,
                production.0,
                reference.0,
                "attack/release probe",
            );
        }

        // Limiter: the guard, probed at the largest magnitudes.
        let mut bus = MasterBus::new(RATE);
        bus.limiter_mut().set_enabled(true);
        bus.limiter_mut().set_threshold(0.8);
        let mut model = ModelBus::new(RATE, mutation);
        model.limiter.set_enabled(true);
        model.limiter.set_threshold(0.8);
        for input in [
            0.0f32,
            0.5,
            0.85,
            1.0,
            2.0,
            1.0e6,
            f32::MAX,
            -f32::MAX,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ] {
            let production = bus.process_frame(input, input);
            let reference = model.process_frame(input, input);
            report.observe(Stage::Limiter, production.0, reference.0, "limiter probe");
            report.observe(Stage::Limiter, production.1, reference.1, "limiter probe");
        }
    }

    fn run_corpus(mutation: Mutation, seeds: &[u32]) -> DeviationReport {
        let mut report = DeviationReport::new();
        for &seed in seeds {
            for drive in [Drive::Stagewise, Drive::Chain] {
                run_hostile_sweep(drive, mutation, seed, &mut report);
            }
        }
        run_contract_probes(mutation, &mut report);
        report
    }

    #[test]
    fn the_reference_model_matches_production_over_the_hostile_corpus() {
        let report = run_corpus(Mutation::None, &[0x0BAD_5EED, 0xA5A5_5EED]);
        println!("reference model: {}", report.summary());
        for stage in Stage::ALL {
            assert!(
                report.worst(stage) <= stage.tolerance(),
                "{} deviated by {:.3e} (tolerance {:.1e}) at {}",
                stage.label(),
                report.worst(stage),
                stage.tolerance(),
                report.context(stage),
            );
        }
    }

    /// Requires the comparison to reject one mutant of the reference.
    fn assert_mutation_is_caught(mutation: Mutation, stage: Stage) {
        let report = run_corpus(mutation, &[0x0BAD_5EED]);
        println!("mutation {mutation:?}: {}", report.summary());
        assert!(
            report.worst(stage) > stage.tolerance(),
            "mutation {mutation:?} survived the {} check: {:.3e} <= {:.1e}",
            stage.label(),
            report.worst(stage),
            stage.tolerance(),
        );
    }

    #[test]
    fn the_model_check_catches_a_coefficient_sign_mutation() {
        assert_mutation_is_caught(Mutation::CoefficientSign, Stage::EqCoefficients);
    }

    #[test]
    fn the_model_check_catches_a_gain_staging_mutation() {
        assert_mutation_is_caught(Mutation::GainStaging, Stage::Compressor);
    }

    #[test]
    fn the_model_check_catches_an_attack_release_swap() {
        assert_mutation_is_caught(Mutation::AttackReleaseSwap, Stage::Compressor);
    }

    #[test]
    fn the_model_check_catches_a_limiter_guard_at_one() {
        assert_mutation_is_caught(Mutation::LimiterGuard, Stage::Limiter);
    }
}
