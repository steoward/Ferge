//! Master-bus DSP: a three-band biquad EQ, a feed-forward compressor and a
//! soft limiter.
//!
//! Every section is bypassed by default and a bypassed section returns its
//! input untouched (it does not even multiply by an identity coefficient), so
//! a default [`MasterBus`] is bit-identical to no bus at all. The mixer keeps
//! its final hard clamp as the last guard regardless.

use std::f32::consts::TAU;

/// Sample rate assumed when a caller supplies an unusable one.
const FALLBACK_SAMPLE_RATE: f32 = 48_000.0;
/// Lowest centre frequency an EQ band accepts.
const MIN_FREQUENCY_HZ: f32 = 10.0;
/// Largest EQ boost or cut, in dB.
const MAX_GAIN_DB: f32 = 24.0;
/// Q (and shelf slope) range accepted by the EQ.
const MIN_Q: f32 = 0.1;
const MAX_Q: f32 = 20.0;
/// The limiter's default soft-knee threshold.
const DEFAULT_LIMITER_THRESHOLD: f32 = 0.8;

fn sanitize_sample_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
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

/// Normalised biquad coefficients (`a0` has already been divided out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoefficients {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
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
    pub fn magnitude_at(&self, frequency_hz: f32, sample_rate: f32) -> f32 {
        let sample_rate = sanitize_sample_rate(sample_rate);
        let frequency = sanitize_range(frequency_hz, 0.0, sample_rate * 0.5, 0.0);
        let w = TAU * frequency / sample_rate;
        let (sin_w, cos_w) = w.sin_cos();
        let (sin_2w, cos_2w) = (2.0 * w).sin_cos();
        let numerator_re = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let numerator_im = -(self.b1 * sin_w + self.b2 * sin_2w);
        let denominator_re = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let denominator_im = -(self.a1 * sin_w + self.a2 * sin_2w);
        let numerator = numerator_re.hypot(numerator_im);
        let denominator = denominator_re.hypot(denominator_im);
        if denominator > 1.0e-12 {
            numerator / denominator
        } else {
            0.0
        }
    }

    /// Identity when the coefficients are non-finite, the poles would leave
    /// the unit circle, or the numerator is absurdly large.
    fn sanitized(self) -> Self {
        let finite = [self.b0, self.b1, self.b2, self.a1, self.a2]
            .iter()
            .all(|coefficient| coefficient.is_finite());
        // The poles of z^2 + a1*z + a2 are inside the unit circle exactly
        // when |a2| < 1 and |a1| < 1 + a2 (Jury's criterion for a second
        // order polynomial).
        let stable = self.a2.abs() < 1.0 && self.a1.abs() < 1.0 + self.a2;
        let bounded = [self.b0, self.b1, self.b2]
            .iter()
            .all(|coefficient| coefficient.abs() <= 1.0e6);
        if finite && stable && bounded {
            self
        } else {
            Self::IDENTITY
        }
    }
}

/// One EQ section: RBJ cookbook coefficients, per-channel state and a bypass.
#[derive(Debug, Clone)]
pub struct Biquad {
    band: EqBand,
    sample_rate: f32,
    coefficients: BiquadCoefficients,
    /// Transposed direct form II state, one `(z1, z2)` pair per channel.
    state: [[f32; 2]; 2],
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

    pub fn coefficients(&self) -> BiquadCoefficients {
        self.coefficients
    }

    /// Turns the section on or off; bypass leaves samples untouched.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Configures frequency (Hz), gain (dB) and Q.
    ///
    /// Hostile values are clamped into the stable ranges: the frequency into
    /// `10 Hz..=0.45 * sample_rate`, the gain into `-24..=24 dB` and Q into
    /// `0.1..=20`. Non-finite values fall back to the band defaults.
    pub fn configure(&mut self, frequency_hz: f32, gain_db: f32, q: f32) {
        let max_frequency = (self.sample_rate * 0.45).max(MIN_FREQUENCY_HZ);
        self.frequency_hz = sanitize_range(
            frequency_hz,
            MIN_FREQUENCY_HZ,
            max_frequency,
            self.band.default_frequency_hz(),
        );
        self.gain_db = sanitize_range(gain_db, -MAX_GAIN_DB, MAX_GAIN_DB, 0.0);
        self.q = sanitize_range(q, MIN_Q, MAX_Q, std::f32::consts::FRAC_1_SQRT_2);
        self.coefficients = self.design();
    }

    /// Magnitude response at `frequency_hz`, using this section's rate.
    pub fn magnitude_at(&self, frequency_hz: f32) -> f32 {
        self.coefficients
            .magnitude_at(frequency_hz, self.sample_rate)
    }

    /// Clears the filter memory.
    pub fn reset(&mut self) {
        self.state = [[0.0; 2]; 2];
    }

    /// Processes one stereo frame; bypassed, the inputs are returned exactly.
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.enabled {
            return (left, right);
        }
        (
            self.process_channel(0, left),
            self.process_channel(1, right),
        )
    }

    /// Processes one mono sample using channel 0's state.
    pub fn process_mono(&mut self, sample: f32) -> f32 {
        if !self.enabled {
            return sample;
        }
        self.process_channel(0, sample)
    }

    fn process_channel(&mut self, channel: usize, sample: f32) -> f32 {
        let input = sanitize_sample(sample);
        let coefficients = self.coefficients;
        let state = &mut self.state[channel];
        let output = coefficients.b0 * input + state[0];
        state[0] = coefficients.b1 * input - coefficients.a1 * output + state[1];
        state[1] = coefficients.b2 * input - coefficients.a2 * output;
        if !state[0].is_finite() || !state[1].is_finite() {
            *state = [0.0; 2];
        }
        if output.is_finite() {
            output
        } else {
            0.0
        }
    }

    /// RBJ cookbook design for the configured band.
    fn design(&self) -> BiquadCoefficients {
        let sample_rate = sanitize_sample_rate(self.sample_rate);
        let a = 10f32.powf(self.gain_db / 40.0);
        let w0 = TAU * self.frequency_hz / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let (b0, b1, b2, a0, a1, a2) = match self.band {
            EqBand::Peak => {
                let alpha = sin_w0 / (2.0 * self.q);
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
                let alpha = shelf_alpha(sin_w0, a, self.q);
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
                let alpha = shelf_alpha(sin_w0, a, self.q);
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
        .sanitized()
    }
}

/// RBJ shelf `alpha`. Q acts as the shelf slope; both it and the radicand are
/// clamped so a hostile combination can never produce a NaN.
fn shelf_alpha(sin_w0: f32, a: f32, q: f32) -> f32 {
    let slope = q.clamp(0.1, 2.0);
    let radicand = ((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(1.0e-4);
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

    /// Current gain reduction in dB, always `>= 0` (0 means none).
    pub fn gain_reduction_db(&self) -> f32 {
        self.gain_reduction_db
    }

    /// Current smoothed linear gain, before makeup.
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
    /// image does not move.
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.settings.enabled {
            return (left, right);
        }
        let left = sanitize_sample(left);
        let right = sanitize_sample(right);
        let detector = left.abs().max(right.abs()).max(1.0e-9);
        let level_db = 20.0 * detector.log10();
        let target_db = self.target_gain_db(level_db);
        let target = 10f32.powf(target_db / 20.0).clamp(0.0, 1.0);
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
        self.gain_reduction_db = -20.0 * self.envelope.log10();
        let makeup = 10f32.powf(self.settings.makeup_db / 20.0);
        let gain = self.envelope * makeup;
        (left * gain, right * gain)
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
/// signal asymptotically towards unity. The mixer's final clamp stays as the
/// last guard. Channels are shaped independently so the stereo image is not
/// pulled around by a peak on one side.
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
        let sample = sanitize_sample(sample);
        let magnitude = sample.abs();
        if magnitude <= self.threshold {
            return sample;
        }
        let headroom = (1.0 - self.threshold).max(1.0e-6);
        let excess = (magnitude - self.threshold) / headroom;
        let shaped = self.threshold + headroom * excess.tanh();
        shaped.min(1.0).copysign(sample)
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

/// The master bus: EQ -> compressor -> limiter.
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

    /// Whether any section is enabled. A fully bypassed bus does no work at
    /// all, keeping the mixer output bit-identical.
    pub fn is_active(&self) -> bool {
        self.eq.iter().any(Biquad::enabled)
            || self.compressor.settings().enabled
            || self.limiter.enabled()
    }

    /// Clears every filter and envelope state without changing settings.
    pub fn reset(&mut self) {
        for band in &mut self.eq {
            band.reset();
        }
        self.compressor.reset();
    }

    /// Processes one stereo frame through the whole chain.
    pub fn process_frame(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.is_active() {
            return (left, right);
        }
        let mut left = sanitize_sample(left);
        let mut right = sanitize_sample(right);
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

    const RATE: f32 = 48_000.0;

    fn db_to_linear(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    /// Probe waveform for a measurement frequency: DC is constant, Nyquist
    /// alternates (a sine there is identically zero), everything else is a
    /// sine.
    fn probe(frequency: f32, index: usize) -> f32 {
        if frequency <= 1.0e-3 {
            0.25
        } else if frequency >= RATE * 0.5 - 1.0 {
            if index.is_multiple_of(2) {
                0.25
            } else {
                -0.25
            }
        } else {
            (index as f32 / RATE * TAU * frequency).sin() * 0.25
        }
    }

    /// Measures the steady-state RMS gain of an enabled band at
    /// `probe_frequency`.
    fn measured_gain(band: EqBand, centre: f32, gain_db: f32, probe_frequency: f32) -> f32 {
        let mut filter = Biquad::new(band, RATE);
        filter.configure(centre, gain_db, std::f32::consts::FRAC_1_SQRT_2);
        filter.set_enabled(true);
        // One second to settle, half a second to measure.
        let settle = RATE as usize;
        let measure = RATE as usize / 2;
        let mut input_energy = 0.0f64;
        let mut output_energy = 0.0f64;
        for index in 0..settle + measure {
            let input = probe(probe_frequency, index);
            let (output, _) = filter.process_stereo(input, 0.0);
            if index >= settle {
                input_energy += (input as f64) * (input as f64);
                output_energy += (output as f64) * (output as f64);
            }
        }
        (output_energy / input_energy).sqrt() as f32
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
    fn coefficient_magnitude_matches_measured_gain() {
        let mut filter = Biquad::new(EqBand::Peak, RATE);
        filter.configure(1_000.0, 9.0, 2.0);
        filter.set_enabled(true);
        let predicted = filter.magnitude_at(1_000.0);
        let measured = measured_gain(EqBand::Peak, 1_000.0, 9.0, 1_000.0);
        assert!((predicted - measured).abs() < 0.05, "predicted {predicted} measured {measured}");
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
}
