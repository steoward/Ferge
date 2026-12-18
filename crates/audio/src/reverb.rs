//! A compact Schroeder reverb: parallel feedback combs feeding a short chain
//! of allpass filters, one bank per stereo channel.

/// Number of parallel comb filters per channel.
const COMB_COUNT: usize = 4;
/// Number of series allpass filters per channel.
const ALLPASS_COUNT: usize = 2;

/// Comb delay lengths in milliseconds, spread over roughly 30-50 ms.
const COMB_DELAYS_MS: [f32; COMB_COUNT] = [29.7, 33.1, 35.7, 41.1];
/// Allpass delay lengths in milliseconds (~5 ms and shorter).
const ALLPASS_DELAYS_MS: [f32; ALLPASS_COUNT] = [5.0, 1.7];
/// Extra delay applied to the right channel so the tail is decorrelated.
const STEREO_SPREAD_MS: f32 = 0.5;
/// Comb feedback; below 1 keeps the loop stable.
const COMB_FEEDBACK: f32 = 0.84;
/// How much of the feedback signal is low-passed each pass (a darker tail).
const COMB_DAMPING: f32 = 0.2;
/// Allpass coefficient.
const ALLPASS_GAIN: f32 = 0.5;
/// Seconds the tail keeps ringing after the last input; after that it is
/// inaudible and the zero-wet advance can stop.
const TAIL_SECONDS: f32 = 2.0;
/// Upper bound for the sampling rate used to size the delay buffers.
const MAX_SAMPLE_RATE: u32 = 768_000;

/// Stereo Schroeder reverb with a dry/wet control.
pub struct Reverb {
    wet: f32,
    combs: [[Comb; COMB_COUNT]; 2],
    allpasses: [[Allpass; ALLPASS_COUNT]; 2],
    /// Frames the tail can still ring. While `wet == 0` the tail is advanced
    /// with zero input so it decays and cannot resurface stale when the wet
    /// control returns. Decay is measured in rendered frames, not wall clock.
    tail_frames: usize,
    /// Length of the decay window in frames.
    tail_len: usize,
    /// Whether the delay lines still hold energy from a previous tail.
    tail_active: bool,
}

impl Reverb {
    /// Builds a reverb sized for `sample_rate`; the wet mix starts at zero.
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.clamp(1, MAX_SAMPLE_RATE) as f32;
        let samples = |ms: f32| ((rate * ms / 1000.0) as usize).max(1);
        let combs = std::array::from_fn(|channel| {
            let spread = if channel == 0 { 0.0 } else { STEREO_SPREAD_MS };
            std::array::from_fn(|i| {
                Comb::new(
                    samples(COMB_DELAYS_MS[i] + spread),
                    COMB_FEEDBACK,
                    COMB_DAMPING,
                )
            })
        });
        let allpasses = std::array::from_fn(|channel| {
            let spread = if channel == 0 { 0.0 } else { STEREO_SPREAD_MS };
            std::array::from_fn(|i| {
                Allpass::new(samples(ALLPASS_DELAYS_MS[i] + spread), ALLPASS_GAIN)
            })
        });
        Self {
            wet: 0.0,
            combs,
            allpasses,
            tail_frames: 0,
            tail_len: (rate * TAIL_SECONDS).ceil() as usize,
            tail_active: false,
        }
    }

    /// Sets the wet amount, clamped to `0..=1` (non-finite values become 0).
    pub fn set_wet(&mut self, wet: f32) {
        self.wet = if wet.is_finite() {
            wet.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Current wet amount in `0..=1`.
    pub fn wet(&self) -> f32 {
        self.wet
    }

    /// Processes one stereo frame, returning the dry/wet mix.
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        self.process_with_send(left, right, 1.0)
    }

    /// Processes one stereo frame with an extra send amount in `0..=1`.
    ///
    /// The send scales both the signal fed into the reverb and the wet mix,
    /// so `0` passes the dry signal untouched while still letting an existing
    /// tail decay, and `1` matches [`Self::process`].
    ///
    /// With `wet == 0` the dry signal is returned, but an existing tail keeps
    /// decaying: the delay lines are advanced with silence instead of being
    /// frozen, so restoring the wet control cannot resurrect old audio. Once
    /// the decay window expires the delay lines are cleared outright.
    ///
    /// Decay is measured in processed frames, not wall-clock time: a caller
    /// that stops calling this method pauses the decay (there are no rendered
    /// samples to advance it), which is correct in sample-clock terms but
    /// means the final clearing only happens while frames keep flowing.
    pub fn process_with_send(&mut self, left: f32, right: f32, send: f32) -> (f32, f32) {
        let left = if left.is_finite() { left } else { 0.0 };
        let right = if right.is_finite() { right } else { 0.0 };
        let send = if send.is_finite() {
            send.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.wet <= 0.0 {
            if self.tail_frames > 0 {
                let _ = self.reverberate(0.0, 0.0);
                self.tail_frames -= 1;
            }
            if self.tail_frames == 0 && self.tail_active {
                self.clear_tail();
                self.tail_active = false;
            }
            return (left, right);
        }
        if send > 0.0 && (left != 0.0 || right != 0.0) {
            self.tail_frames = self.tail_len;
            self.tail_active = true;
        }
        let (wet_left, wet_right) = self.reverberate(left * send, right * send);
        if self.tail_frames > 0 {
            self.tail_frames -= 1;
        }
        let wet = self.wet * send;
        let dry = 1.0 - wet;
        (left * dry + wet_left * wet, right * dry + wet_right * wet)
    }

    /// Zeroes every delay line and its damping state, dropping a tail that
    /// has decayed below audibility.
    fn clear_tail(&mut self) {
        for channel in &mut self.combs {
            for comb in channel {
                comb.buffer.fill(0.0);
                comb.low_pass = 0.0;
            }
        }
        for channel in &mut self.allpasses {
            for allpass in channel {
                allpass.buffer.fill(0.0);
            }
        }
    }

    fn reverberate(&mut self, left: f32, right: f32) -> (f32, f32) {
        // Halve before adding: `(left + right) * 0.5` overflows to infinity for
        // same-sign inputs above f32::MAX / 2 and the overflow was then
        // sanitised to silence, dropping a finite signal entirely.
        let input = left * 0.5 + right * 0.5;
        let mut wet = [0.0f32; 2];
        for (channel, output) in wet.iter_mut().enumerate() {
            let sum: f32 = self.combs[channel]
                .iter_mut()
                .map(|c| c.process(input))
                .sum();
            let mut out = sum * 0.25;
            for allpass in self.allpasses[channel].iter_mut() {
                out = allpass.process(out);
            }
            *output = out;
        }
        (wet[0], wet[1])
    }
}

/// Feedback comb with a one-pole low-pass in the loop.
struct Comb {
    buffer: Vec<f32>,
    index: usize,
    feedback: f32,
    damping: f32,
    low_pass: f32,
}

impl Comb {
    fn new(delay_samples: usize, feedback: f32, damping: f32) -> Self {
        Self {
            buffer: vec![0.0; delay_samples],
            index: 0,
            feedback,
            damping,
            low_pass: 0.0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let input = if input.is_finite() { input } else { 0.0 };
        let output = self.buffer[self.index];
        // One bad sample used to recirculate through the feedback line
        // forever; sanitising here lets the delay line recover on its own.
        let output = if output.is_finite() { output } else { 0.0 };
        let filtered = output * (1.0 - self.damping) + self.low_pass * self.damping;
        self.low_pass = if filtered.is_finite() { filtered } else { 0.0 };
        let stored = input + self.low_pass * self.feedback;
        self.buffer[self.index] = if stored.is_finite() { stored } else { 0.0 };
        self.index = (self.index + 1) % self.buffer.len();
        output
    }
}

/// Schroeder allpass: `y[n] = -g*x[n] + x[n-N] + g*y[n-N]`.
struct Allpass {
    buffer: Vec<f32>,
    index: usize,
    gain: f32,
}

impl Allpass {
    fn new(delay_samples: usize, gain: f32) -> Self {
        Self {
            buffer: vec![0.0; delay_samples],
            index: 0,
            gain,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let input = if input.is_finite() { input } else { 0.0 };
        let delayed = self.buffer[self.index];
        let delayed = if delayed.is_finite() { delayed } else { 0.0 };
        let output = delayed - self.gain * input;
        let stored = input + self.gain * output;
        self.buffer[self.index] = if stored.is_finite() { stored } else { 0.0 };
        self.index = (self.index + 1) % self.buffer.len();
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Deterministic white-ish noise in `-1..1`.
    fn noise(state: &mut u32) -> f32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    #[test]
    fn silence_in_is_silence_out() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);
        for _ in 0..RATE {
            assert_eq!(reverb.process(0.0, 0.0), (0.0, 0.0));
        }
    }

    #[test]
    fn impulse_decays_after_the_first_delay() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);

        let mut tail = Vec::new();
        let (l, r) = reverb.process(1.0, 1.0);
        tail.extend([l, r]);
        for _ in 1..RATE * 3 {
            let (l, r) = reverb.process(0.0, 0.0);
            tail.extend([l, r]);
        }

        let first = tail
            .iter()
            .position(|s| *s != 0.0)
            .expect("the impulse must produce a tail");
        assert!(
            first > 1,
            "the tail must arrive after the delay, first at {first}"
        );

        let early = peak(&tail[first..first + 4_800]);
        let late = peak(&tail[RATE as usize..RATE as usize + 4_800]);
        assert!(early > 0.0);
        assert!(late > 0.0, "the tail must still ring after a second");
        assert!(
            late < early,
            "the tail must decay: early {early}, late {late}"
        );
    }

    #[test]
    fn wet_zero_passes_the_dry_signal() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(0.0);
        let mut state = 0x1234_5678;
        for _ in 0..1_000 {
            let left = noise(&mut state);
            let right = noise(&mut state);
            assert_eq!(reverb.process(left, right), (left, right));
        }
    }

    #[test]
    fn send_zero_is_dry_and_send_one_matches_process() {
        let mut dry = Reverb::new(RATE);
        dry.set_wet(0.75);
        let mut full = Reverb::new(RATE);
        full.set_wet(0.75);
        let mut reference = Reverb::new(RATE);
        reference.set_wet(0.75);

        let mut state = 0xCAFE_F00D;
        for _ in 0..1_000 {
            let left = noise(&mut state);
            let right = noise(&mut state);
            assert_eq!(dry.process_with_send(left, right, 0.0), (left, right));
            assert_eq!(
                full.process_with_send(left, right, 1.0),
                reference.process(left, right)
            );
        }

        // A non-finite send is treated as fully dry rather than poisoning the state.
        assert_eq!(dry.process_with_send(0.25, -0.25, f32::NAN), (0.25, -0.25));
    }

    #[test]
    fn wet_is_clamped() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(-1.0);
        assert_eq!(reverb.wet(), 0.0);
        reverb.set_wet(4.0);
        assert_eq!(reverb.wet(), 1.0);
        reverb.set_wet(0.25);
        assert_eq!(reverb.wet(), 0.25);
        reverb.set_wet(f32::NAN);
        assert_eq!(reverb.wet(), 0.0);
    }

    #[test]
    fn a_non_finite_sample_does_not_poison_the_reverb() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);
        reverb.process(f32::NAN, f32::INFINITY);
        reverb.process(f32::NEG_INFINITY, f32::NAN);
        for _ in 0..RATE {
            let (l, r) = reverb.process(0.0, 0.0);
            assert!(l.is_finite() && r.is_finite(), "poisoned output ({l}, {r})");
        }
    }

    #[test]
    fn a_frozen_tail_does_not_resurface_when_wet_returns() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);
        reverb.process(1.0, 1.0);
        reverb.set_wet(0.0);
        // More silence than the decay window: the tail must keep decaying
        // while inaudible instead of being frozen.
        for _ in 0..(RATE as f32 * (TAIL_SECONDS + 1.0)) as usize {
            reverb.process(0.0, 0.0);
        }
        reverb.set_wet(1.0);
        let mut peak = 0.0f32;
        for _ in 0..RATE {
            let (l, r) = reverb.process(0.0, 0.0);
            assert!(l.is_finite() && r.is_finite());
            peak = peak.max(l.abs()).max(r.abs());
        }
        // Once the decay window expires the delay lines are cleared, so no
        // residual energy at all can resurface.
        assert_eq!(peak, 0.0, "a stale tail resurfaced");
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

    /// Rates around the buffer-sizing edges plus absurd ones.
    const RATES: [u32; 9] = [0, 1, 2, 8, 11, 44_100, 48_000, 768_000, u32::MAX];

    #[test]
    fn hostile_buffers_stay_finite_for_absurd_rates_and_wet_levels() {
        let mut cases = 0usize;
        for rate in RATES {
            for wet in [0.0f32, 0.25, 0.5, 1.0] {
                let mut reverb = Reverb::new(rate);
                reverb.set_wet(wet);
                let mut rng = Rng::new(0xC0FF_EE00 ^ rate ^ wet.to_bits());
                for _ in 0..2_000 {
                    let left = rng.pick(&HOSTILE);
                    let right = rng.pick(&HOSTILE);
                    let send = rng.pick(&HOSTILE);
                    let (l, r) = reverb.process_with_send(left, right, send);
                    assert!(
                        l.is_finite() && r.is_finite(),
                        "rate {rate} wet {wet}: input ({left}, {right}, send {send}) -> ({l}, {r})"
                    );
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, RATES.len() * 4 * 2_000);
    }

    #[test]
    fn unit_scale_hostile_buffers_stay_within_the_documented_bound() {
        // The module's bound (see `noise_stays_finite_for_ten_seconds`): the
        // reverb tail must stay under 10x for a signal in -1..=1. The corpus
        // adds non-finite and denormal values on top.
        const UNIT: [f32; 10] = [
            -1.0,
            -0.5,
            0.0,
            0.5,
            1.0,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        for rate in [1u32, 48_000, 768_000] {
            let mut reverb = Reverb::new(rate);
            reverb.set_wet(1.0);
            let mut rng = Rng::new(0x0B0D_D1ED ^ rate);
            let mut maximum = 0.0f32;
            for _ in 0..20_000 {
                let (l, r) = reverb.process_with_send(
                    rng.pick(&UNIT),
                    rng.pick(&UNIT),
                    rng.pick(&[0.0f32, 0.5, 1.0]),
                );
                assert!(l.is_finite() && r.is_finite(), "rate {rate}: ({l}, {r})");
                maximum = maximum.max(l.abs()).max(r.abs());
            }
            assert!(maximum < 10.0, "rate {rate}: runaway peak {maximum}");
        }
    }

    #[test]
    fn wet_and_send_hostile_values_are_sanitised() {
        let mut reverb = Reverb::new(RATE);
        for wet in HOSTILE {
            reverb.set_wet(wet);
            let value = reverb.wet();
            assert!(
                value.is_finite() && (0.0..=1.0).contains(&value),
                "wet {wet} -> {value}"
            );
        }

        // `send == 0` passes the dry signal untouched whatever the wet level.
        reverb.set_wet(1.0);
        let mut state = 0x5EED;
        for _ in 0..1_000 {
            let left = noise(&mut state);
            let right = noise(&mut state);
            assert_eq!(reverb.process_with_send(left, right, 0.0), (left, right));
        }
        // A non-finite or negative send is fully dry, not a poisoned wet mix.
        for send in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, -0.0] {
            assert_eq!(
                reverb.process_with_send(0.25, -0.25, send),
                (0.25, -0.25),
                "send {send}"
            );
        }
    }

    #[test]
    fn zero_input_is_exact_silence_at_every_rate() {
        for rate in RATES {
            for wet in [0.0f32, 1.0] {
                let mut reverb = Reverb::new(rate);
                reverb.set_wet(wet);
                for frame in 0..1_000 {
                    assert_eq!(
                        reverb.process(0.0, 0.0),
                        (0.0, 0.0),
                        "rate {rate} wet {wet} frame {frame}"
                    );
                }
            }
        }
    }

    #[test]
    fn many_reverbs_and_frames_stay_finite() {
        // Resource exhaustion: a bank of reverbs at every rate edge, all fed
        // hostile input for a long stretch.
        let mut reverbs: Vec<Reverb> = RATES
            .iter()
            .map(|rate| {
                let mut reverb = Reverb::new(*rate);
                reverb.set_wet(1.0);
                reverb
            })
            .collect();
        let mut rng = Rng::new(0xFEED_FACE);
        for _ in 0..10_000 {
            let left = rng.pick(&HOSTILE);
            let right = rng.pick(&HOSTILE);
            for reverb in &mut reverbs {
                let (l, r) = reverb.process(left, right);
                assert!(l.is_finite() && r.is_finite(), "({l}, {r})");
            }
        }
    }

    #[test]
    fn huge_finite_inputs_reach_the_tail_instead_of_being_silenced() {
        // Failing-first pin: the mono downmix used to be `(left + right) * 0.5`,
        // which overflows to infinity above f32::MAX / 2 and was then sanitised
        // to silence, so a finite (if extreme) signal vanished entirely.
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);
        for _ in 0..32 {
            let _ = reverb.process(f32::MAX, f32::MAX);
        }
        let mut tail_peak = 0.0f32;
        for _ in 0..4_000 {
            let (l, r) = reverb.process(0.0, 0.0);
            assert!(
                l.is_finite() && r.is_finite(),
                "tail went non-finite: ({l}, {r})"
            );
            tail_peak = tail_peak.max(l.abs()).max(r.abs());
        }
        assert!(
            tail_peak > 0.0,
            "a huge finite input was silently dropped by the mono downmix"
        );
    }

    #[test]
    fn the_sweep_replays_deterministically() {
        fn run(seed: u32) -> Vec<u32> {
            let mut reverb = Reverb::new(RATE);
            reverb.set_wet(0.75);
            let mut rng = Rng::new(seed);
            let mut bits = Vec::with_capacity(8_000);
            for _ in 0..2_000 {
                let left = rng.pick(&HOSTILE);
                let right = rng.pick(&HOSTILE);
                let send = rng.pick(&HOSTILE);
                let (l, r) = reverb.process_with_send(left, right, send);
                bits.push(l.to_bits());
                bits.push(r.to_bits());
            }
            bits
        }
        assert_eq!(run(0xA11C_E5EE), run(0xA11C_E5EE), "same seed, same output");
        assert_ne!(run(0xA11C_E5EE), run(0x0BAD_F00D), "the seed must matter");
    }

    #[test]
    fn noise_stays_finite_for_ten_seconds() {
        let mut reverb = Reverb::new(RATE);
        reverb.set_wet(1.0);
        let mut state = 0xDEAD_BEEF;
        let mut maximum = 0.0f32;
        for _ in 0..RATE * 10 {
            let (l, r) = reverb.process(noise(&mut state), noise(&mut state));
            assert!(
                l.is_finite() && r.is_finite(),
                "reverb produced a non-finite sample"
            );
            maximum = maximum.max(l.abs()).max(r.abs());
        }
        assert!(
            maximum < 10.0,
            "the reverb must stay bounded, peak {maximum}"
        );
    }
}
