# Adversarial QA — merged master-bus DSP

Scope: `crates/audio/src/master_bus.rs` and its integration in
`crates/audio/src/audio_system.rs` (`mix_interleaved`, bus setters).
Method: code review + external probe harness (throwaway crate in `%TEMP%\qa_probe`
depending on `ow-audio` by path; no repo sources touched). Existing suite re-run:
`cargo test -p ow-audio` → **88 passed, 0 failed**.

No instability, NaN escape, or panic was found in-system. The findings below are
wrong-response-at-valid-parameters, silent-fallback, and stale-state issues.

---

## F1 — Medium — f32 coefficient quantization destroys low-f/sr responses (real filter, not just analysis)

- Where: `master_bus.rs:270-323` (`design`, all-f32), `:252-267` (TDF-II in f32),
  analysis at `:99-116` (`magnitude_at`).
- Evidence (probe RMS measurement vs RBJ expectation; 1 s settle + 0.5 s measure):
  - sr=192000, LowShelf 10 Hz +24 dB Q=2: `magnitude_at(10 Hz)=921.6`,
    **measured time-domain gain = 40.9**, expected 3.98 (10× over).
  - sr=192000, HighShelf 10 Hz −24 dB Q=2: `magnitude_at=76.8`, measured 1.69,
    expected 0.251.
  - sr=192000, LowShelf 10 Hz +24 dB Q=0.707: measured DC 8.01 vs expected 15.85.
  - sr=48000, LowShelf 10 Hz +24 dB Q=0.707: measured DC 12.44 vs expected 15.85 (−2.1 dB).
  - sr=48000, Peak 10 Hz +24 dB Q=20: measured centre 6.51 vs expected 15.85 (−7.7 dB);
    `magnitude_at` says 5.46 (also disagrees with the actual filter by 19%).
  - Controls at ordinary parameters are exact (e.g. Peak 1 kHz +12 dB: predicted =
    measured = expected = 3.98107; LowShelf 200 Hz +24 dB DC: 15.847 vs 15.849).
  - Centre-frequency `magnitude_at` error >5% rate by sample rate (grid probe):
    8 kHz 0/480, 44.1 kHz 11/660, 48 kHz 16/660, 96 kHz 47/660, 192 kHz 92/660 —
    concentrated at the lowest corner frequencies.
- Root cause: at `f/sr ≈ 5e-5…2e-4` the normalised coefficients are ≈(1,−2,1) and
  the DC/centre gains are ratios of sums like `b0+b1+b2` (~1e-7), below f32
  resolution at 1.0 (spacing 1.2e-7). Quantisation error dominates. This affects
  the coefficients actually used for processing, so it is not merely a
  `magnitude_at` display bug; `magnitude_at` (its own trig-sum evaluation,
  `:105-110`) makes it worse (921 vs measured 40.9 above).
- Practical impact: subsonic corners (10–20 Hz) at ≥96 kHz are badly wrong;
  at 48 kHz/10 Hz the error is already audible-range-adjacent for sub-bass content.
- Fix: design and process in f64 (store f64 coefficients, TDF-II accumulators in
  f64, cast only I/O to f32); or, cheaply, raise the effective minimum frequency
  with sample rate (e.g. `max(10 Hz, sr * 1e-3)`) and document it. Evaluate
  `magnitude_at` in f64 from the same coefficients. Add regression tests measuring
  (not just predicting) 10 Hz corners at 48 kHz and 192 kHz.

## F2 — Medium — Jury strict-inequality + f32 rounding silently replaces the band with IDENTITY

- Where: `master_bus.rs:120-136` (`sanitized`, strict check at `:127`), applied at `:322`.
- Evidence: census over sr ∈ {8k…384k} × bands × f ∈ {10…200 Hz} × gain × Q found
  **168 valid configurations that fall back to `IDENTITY` coefficients** while
  `frequency_hz()`/`gain_db()`/`q()` still report the requested values and
  `is_active()` is true. Examples: sr=96000 LowShelf 10 Hz +24 dB (all Q);
  sr=192000 LowShelf 20 Hz +24 dB (Q=0.1/0.707/2/5/20), Peak 10 Hz −24 dB Q=1,
  HighShelf 10 Hz −6 dB (several Q); sr=384000 pervasive. Measured gain for
  sr=192000 LowShelf 20 Hz +24 dB at DC: **1.00000 vs expected 15.849** — the
  enabled band does literally nothing.
- Root cause: the Jury formula itself is correct (`|a2|<1 ∧ |a1|<1+a2` for
  `z²+a1z+a2`), but true poles at these corners sit within ~1e-6 of the unit
  circle (worst surviving pole radius in the grid: 0.99999917), so f32 rounding
  of `a1/a2` flips the strict inequality. The fallback is silent.
- Fix: run design+Jury in f64 (see F1); if a pole pair must be nudged, scale
  `a1,a2` radially into the unit disk instead of discarding the whole band;
  at minimum surface the fallback (e.g. `coefficients()` already exposes it —
  document that IDENTITY ⇒ band inert).

## F3 — Medium — EQ enable/disable round-trip click: bypass freezes filter state

- Where: `master_bus.rs:234-250` (bypassed `process_stereo`/`process_mono` return
  input without touching state); toggled via `audio_system.rs:734-736`.
- Evidence (probe): LowShelf 200 Hz +12 dB settled on DC 0.5 (output 1.990),
  disabled for 1 s while a 200 Hz sine played through bypass (state frozen),
  re-enabled: last bypassed output −0.0131 → first enabled output **+1.4819
  (jump 1.495, full-scale)**, decaying over ~480+ samples. A fresh filter fed the
  same sample outputs ~0.000012. After the engine limiter this still thumps to
  ≈1.0; without it, the final clamp flat-tops it.
- Contrast: the mixer's own `LowPass` (`mixer.rs:222-248`) explicitly keeps state
  tracking the signal while bypassed "so toggling the cutoff does not click" —
  the master bus does not follow that house pattern.
- Fix: while disabled, still advance the TDF-II state with the input but return
  the raw input; or `reset()` states on the enable edge in `set_enabled(true)`.
  Add a toggle-while-playing regression test asserting bounded first-sample jump.

## F4 — Medium — Compressor: stale envelope and frozen GR meter while disabled

- Where: `master_bus.rs:435-438` (disabled ⇒ early return, envelope/meter untouched),
  meter getter exposed at `audio_system.rs:756-758`.
- Evidence (probe): loud steady signal → GR 14.31 dB, envelope 0.1925 (release 2 s
  settings). Disabled for 1 s of silence: meter still reads **14.31 dB**.
  Re-enabled on a quiet 0.01 signal: first output 0.00192 (81% ducked by the
  stale envelope), recovering only at the release rate. With the maximum
  release (10 s, `CompressorSettings::sanitized` at `:368`) the stale ducking
  persists for tens of seconds.
- Fix: while disabled, keep advancing the envelope (compute target from the input
  without applying gain) or decay the envelope toward 1.0 and clear the meter;
  document meter behaviour when bypassed.

## F5 — Low — Master volume is applied *pre*-DSP, so makeup/EQ can defeat it

- Where: `audio_system.rs:852,872` (master folded into per-voice gain) vs bus at
  `:1017-1038`, final clamp `:1040-1046`.
- Evidence (probe, sustained DC 0.5 source): master=1.0 → 0.5000;
  master=0.1 → 0.0500; master=0.1 + compressor makeup +24 dB → **0.7925**
  (exceeds the master=1.0 dry level). Same source/threshold: master=1.0 gives
  GR 10.48 dB, master=0.1 gives GR 0.0 dB — compressor action depends on the
  master fader.
- This may be intentional (pre-fader bus), but it is undocumented at
  `set_master_volume` (`audio_system.rs:705-708`).
- Fix: document the ordering, or apply the master gain after the bus
  (multiply the finished buffer) if the fader is meant to be final.

## F6 — Low — Limiter reaches exactly 1.0 (hard plateau) at modest inputs in f32

- Where: `master_bus.rs:528-541` (tanh knee at `:539`), interplay with final clamp
  `audio_system.rs:1042`.
- Evidence (probe, first input where output == 1.0f32): threshold 0.99 → x≈1.057;
  0.8 (default) → x≈2.41; 0.5 → x≈4.75; 0.05 → x≈8.61. `f32::tanh` saturates to
  exactly 1.0 for excess/headroom ≳ 7–9, so above those inputs the "soft" limiter
  is bit-identical to the hard clamp. The bound `|out| ≤ 1` is never violated and
  monotonicity/symmetry are exact, but the soft-vs-hard distinction disappears
  for large peaks. Fragile neighbour: `audio_system.rs` test
  `the_soft_limiter_replaces_the_hard_clip` asserts peak < 1.0 with only a
  moderately boosted signal; a stronger boost would fail it.
- Fix: cap the shaped value at e.g. `1.0 - 1e-6` (or evaluate in f64 and clamp
  the result below 1.0), and strengthen that test with a large-input case.

## F7 — Low — Makeup-gain overflow turns into dropout-to-zero through the limiter

- Where: compressor `:456-458` (no output finite guard), limiter `:532`
  (`sanitize_sample` maps ±inf → 0), biquad `:259-266` (overflow → 0).
- Evidence: `MasterBus` with compressor (makeup +24 dB) + limiter:
  input 1e38 → output **(0, 0)**; input 1e30 → (1, 1). The compressor produces
  `inf` (1e38 × 15.85 overflows f32), the limiter sanitises it to silence
  instead of clipping to ±1. EQ-only path: input 3e38 → 0.
- Reachability: only with absurd sample values (e.g. programmatic `Sound` assets;
  WAV-decoded content is bounded). In-system the final clamp would have turned
  `inf` into 0 anyway.
- Fix: in the limiter, map +inf/−inf to large finite values (→ shaped ±~1)
  and NaN to 0, instead of blanket-zero sanitisation; clamp compressor output
  to finite before returning.

## F8 — Low — Non-finite frequency fallback stored outside the documented clamp at tiny sample rates

- Where: `master_bus.rs:209-216` — `sanitize_range(freq, 10, max_freq, band_default)`
  returns the *unclamped* band default (200/1000/4000 Hz) for non-finite input.
- Evidence (probe): `configure(NaN, …)` at sr=1 stores freq=200/1000/4000 Hz
  (documented max 0.45 Hz); at sr=100 stores 200 Hz (max 45 Hz). Design then uses
  `w0 = TAU·f/sr ≫ π` (aliased/scrambled but Jury-guarded, outputs stay finite;
  at sr=8 all three bands fall back to identity, at sr=1 HighShelf becomes an
  arbitrary stable filter). Finite-frequency path stores 10 Hz at sr=8
  (Nyquist 4 Hz) — also aliased, also bounded.
- Fix: clamp the fallback into `[MIN_FREQUENCY_HZ, max_frequency]` (or fall back
  to `max_frequency`); enforce `freq ≤ 0.45·sr` whenever `sr ≥ 22 Hz` and treat
  sub-22 Hz rates as unusable (see F12).

## F9 — Low — Shelf Q above 2.0 is silently a no-op (stored Q lies)

- Where: `master_bus.rs:328-332` (`shelf_alpha` clamps slope to ≤2.0) vs
  `configure` storing Q up to 20 (`:218`).
- Evidence: LowShelf and HighShelf coefficients are **bit-identical** for
  Q=2, 5, 20 (probe); Peak correctly differs. `q()` reports 20.
- Fix: clamp stored shelf Q to 2.0 (documenting S≤2), or map Q→S without the
  silent cap and rely on the existing radicand clamp.

## F10 — Low/Info — GR meter: −0.0 dB after silence; makeup exclusion undocumented

- Where: `master_bus.rs:455`. After processing silence,
  `gain_reduction_db().to_bits() == 0x80000000` (−0.0). Equality with 0.0 still
  holds, so tests pass, but formatting/bitwise consumers see “−0.00 dB”.
- The meter is computed from the pre-makeup envelope (`:455-457`): with
  makeup +12 dB on a limiting signal the meter reads 10.48 dB while net applied
  gain is +1.52 dB. `current_gain()` documents “before makeup” (`:416-419`);
  `gain_reduction_db()` (`:411-414`) does not mention it — conventional for a GR
  meter, but should be stated.
- Fix: `let gr = …; if gr == 0.0 { 0.0 } else { gr }` (or `.max(0.0)` — verify
  −0.0 handling); document makeup exclusion. Note the meter also saturates at
  120 dB because the envelope is clamped to ≥1e-6 (`:454`).

## F11 — Info — Reverb interaction: send unaffected, wet return fully through the bus

- Order in `mix_interleaved`: voices → reverb (`audio_system.rs:983-1009`) →
  master bus (`:1011-1038`) → final clamp (`:1040-1046`).
- `reverb_send_at`/zone blend (`:816-823`) depends only on listener position —
  bus settings cannot affect the send amount (probe: send = 1.0 with bus on/off).
- The wet *return* is processed by the whole bus: probe tail RMS after an impulse
  changed with a −24 dB low-shelf enabled (0.002689 → 0.002601, wet=1), and the
  compressor detector is driven by dry+wet, so dry peaks pump the tail. This is
  standard master-bus behaviour; flagged so the intent is confirmed/documented.

## F12 — Info — Absurd-but-finite sample rates accepted everywhere (bounded, no panic)

- `sanitize_sample_rate` (`:23-29`) accepts any finite positive rate (1e-30…3.4e38
  direct API; `AudioConfig.sample_rate: u32` allows 0…4.29e9 at `audio_system.rs:145`).
  Consequences are benign-but-wrong: compressor attack quantises to 1 sample at
  sr ≤100 (coeff 0.368, `:484-487`); EQ falls back to identity at sr ≥1e9;
  at sr=1e-30 coefficients are arbitrary-but-stable scrambles of `sin_cos(huge)`.
- Fix (optional): clamp accepted rates to a sane band (cf. `Reverb::MAX_SAMPLE_RATE`)
  with fallback to 48 kHz, in `sanitize_sample_rate`.

## F13 — Info — API asymmetries worth documenting

- `Biquad::process_mono` (`:245-250`) uses channel-0 state only; mixing mono and
  stereo calls on one `Biquad` leaves channel 1 frozen (probe-verified, documented
  in the method comment). `Compressor`/`Limiter`/`MasterBus` have no mono entry
  point; `AudioSystem` mono mode duplicates the sample into `process_frame`
  (verified: mono output == stereo average exactly, `maxdiff = 0.0`).
- Multichannel (>2): extra channels are overwritten with `(L+R)/2` after the bus
  (`audio_system.rs:1032-1034`), consistent with the pre-bus centre-mirror
  convention (`:970-973`); channels 2+ never get their own EQ/comp state (the bus
  only has stereo state). Consistent, but worth a doc note.

---

## Verified clean (probed, no defect)

- **RBJ formulas** (`:276-310`): peak/low-shelf/high-shelf coefficients match the
  RBJ cookbook exactly (A = 10^(gain/40), shelf α/β forms correct); at sane
  parameters measured DC/centre/Nyquist gains match expectations exactly.
- **Stability**: grid of 7,644 configurations — all coefficients finite, worst pole
  radius 0.99999917 (<1). Long impulse responses (2 s+, extreme corners at
  8/48/192 kHz) all decay, no NaN; slowest tails are the near-unit poles at
  10 Hz corners (seconds-long ringing is inherent to those designs).
- **Per-channel isolation**: silent channel stays bit-exact 0.0 under one-sided
  input; mono writes only channel 0 (see F13).
- **Bypass bit-identity**: fully-bypassed `MasterBus`, `Biquad`, `Compressor`,
  `Limiter` return inputs bit-exactly, including NaN, ±inf, −0.0, 3e38 (probe +
  existing tests). Enable→run→disable restores identity. Note: with *any* section
  active, `process_frame` sanitises NaN/±inf to 0 first (`:624-625`) — desirable.
- **Compressor static curve/knee**: settled gain matches the analytic soft-knee
  formula to 5 decimals across 7 cases (hard knee, knee 6/24 dB, ratio 1…20);
  knee sweep monotonic non-increasing; curve continuous at knee edges.
- **Stereo linking**: identical gain applied to both channels (ratio preserved
  exactly in probe: gains 0.1924507 vs 0.19245072).
- **Compressor robustness**: NaN/±inf samples and 1e30 alternating input stay
  finite; envelope is finite-guarded and clamped (`:450-454`) and recovers.
  Attack/release coefficients stay in [0.368, 0.999999] at sr ∈ {1…4.3e9}
  (probe-inferred), so no instability; settings-change mid-stream slews smoothly
  (jump 0.0003 in probe).
- **Limiter**: monotonic, odd-symmetric (exact), bounded |out| ≤ 1 over sweeps to
  f32::MAX at thresholds 0.05/0.5/0.8/0.99; transparent below threshold; −0.0
  preserved. (See F6 for the plateau caveat; see F7 for inf handling.)
- **Chain order**: EQ (Low→Peak→High) → compressor → limiter → final hard clamp,
  in both `MasterBus::process_frame` (`:620-631`) and `mix_interleaved`
  (`:1017-1046`). Probe: EQ boost raises compressor GR; +24 dB makeup is bounded
  by the limiter when fitted.
- **Configure-while-enabled**: no large switch click (first-sample jump ≤0.28 in
  the worst +24→−24 dB peak-gain switch at a sine peak; TDF-II state continuity
  carries the output, then it settles to the new response).
- **Extreme `AudioConfig`**: no panics for sample_rate ∈ {0, 1, 8, 48000,
  u32::MAX} × channels ∈ {0, 1, 2, 3, 6, 65535} (probe with catch_unwind).
  channels=0 behaves as mono; channels=65535 with a short buffer renders 0 frames
  (pre-existing `frames = len/channels` semantics, bus not reached).
- **Existing tests**: `cargo test -p ow-audio` → 88 passed. Note coverage gap:
  EQ magnitude tests only probe Q=0.707 shelves / moderate corners at 48 kHz,
  which is why F1/F2 escape the suite.

## Suggested priority order

1. F3 + F4 (stale-state clicks/ducking on toggle — user-audible, easy fixes
   following the `LowPass` precedent).
2. F1 + F2 (f64 design/process/Jury, or sr-relative minimum frequency + tests).
3. F6 (limiter plateau cap + stronger test), F8 (fallback clamp), F7 (limiter inf handling).
4. F5/F9/F10 documentation fixes; F11–F13 confirm/document intent.
