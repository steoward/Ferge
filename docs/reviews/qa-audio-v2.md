# Adversarial QA review — merged audio fixes (`8729e40`)

Scope: `crates/audio/src/{audio_system,mixer,reverb,reverb_zone,sound,listener,channel}.rs`
at commit `8729e40`, checked against the pre-fix semantics and findings in
`docs/reviews/qa-vm-audio.md` (AU-1…AU-10).

Method: full read of the `8729e40` diff and current sources; baseline
`cargo test -p ow-audio` (**58 passed**, was 42 pre-fix); plus a scratch harness in
`%TEMP%\opencode\qa-audio-v2-scratch` (path-depends on `ow-audio`/`ow-math`, no repo
source touched) executing the adversarial inputs quoted below. Findings marked
**[ANALYTICAL]** were reasoned from the code but not executed (thread races).

Severity uses the previous review's scale (High = broken on main path, Medium = wrong
behaviour on reachable inputs, Low = edge-case/API-contract/hardening). Whether a
finding is a **regression** from `8729e40`, a **residual** pre-existing issue the fix
did not cover, or an **intentional behaviour change**, is stated per finding.

## Verdict on the claimed fixes

| Claim | Verdict |
|---|---|
| AU-1 NaN/inf setters + config sanitised | **Pass** via the public `AudioSystem` API (probes below). Residual raw-field bypasses are point-of-use covered in the mix — see AV2-11. |
| AU-2 `LowPass`/`Reverb` state cannot be poisoned by one bad sample | **Pass** for NaN/±∞ samples, cutoff and send. Extreme-finite (`f32::MAX`) sequences also stayed finite in probes. |
| AU-3 Stealing compares candidate (`candidate >= victim`), cap=0 stops voices | **Pass** for sequential calls. Asymmetries/races in AV2-2 (locking), AV2-6 (cap=0 race), AV2-7 (scoring edges). |
| AU-4 Pitch clamp `0.01..=8.0`, zero-rate rejection, step guard | **Pass** (with an intentional range change, AV2-4; `channels=0` gap, AV2-8). |
| AU-5 Doppler Mach≥1 saturation, no flip | **Pass**, continuous (sweep in Checked-OK). Overflow-derived NaN in the helper remains, AV2-3. |
| AU-6 `min_distance=0` audible, ≥1 m reference | **Pass** for `min=0`; the 1 m reference also changes `0 < min < 1`, AV2-5. |
| AU-7 Reverb tail advances while `wet==0` | **Mostly pass**: decays in rendered samples, but only for a bounded 2 s window and only while frames are rendered — AV2-9. |
| AU-8 Zone fade clamp `1e6`, `f32::MAX` safe | **Pass** (formula identical for fade ≤ 1e6 in a sweep; `MAX` → weight ≈ 0.5 at centre). |
| AU-9 4-channel centre mix | **Pass** (dry and wet; extras identical mono). Partial trailing chunk mishandled, AV2-10. |
| AU-10 Audibility map built lazily only when stealing possible | **Functionally pass**, but now built while holding the voices write-lock (AV2-2) and its proving counter is a shared global (AV2-12). |
| `Reverb::new` sample-rate cap | **Pass**: `Reverb::new(768_000)` ≡ `Reverb::new(u32::MAX)` outputs over 100k samples; rate 0 finite. |

No High or Medium regression was confirmed. The fix is substantively correct; the
findings below are one Low–Med (locking/performance regression in the stealing path)
and otherwise Low edge cases, plus intentional behaviour changes that should be
release-noted.

---

## Findings

### AV2-1 [CONFIRMED, Low — residual, not a regression] `LowPass::process` panics when `nyquist < 5`

`crates/audio/src/mixer.rs:248` (bypass check `:244`):

```rust
let cutoff = cutoff_hz.clamp(5.0, nyquist);
```

`f32::clamp(min, max)` panics when `min > max`. With `sample_rate < 11.12`
(`nyquist = rate * 0.45 < 5`) and `cutoff_hz < nyquist`, the clamp range is empty.
The `8729e40` hardening of `process` sanitised non-finite/≤0 rates to 48 kHz but left
this pre-existing clamp.

Evidence (scratch harness, `catch_unwind`):

```
cut=0.3 rate=1  -> PANIC
cut=0   rate=8  -> PANIC
cut=4.9 rate=11 -> PANIC
AudioSystem{sample_rate:8} + set_sound_low_pass(id,0) + mix -> PANIC in mix
```

Reachable in-system via `AudioConfig{sample_rate: 1..=11}` plus a low explicit cutoff;
only absurd sample rates, hence Low, but a panic on the audio path is the worst
failure mode available here.

Fix: clamp against a non-empty range, e.g.
`cutoff_hz.clamp(5.0_f32.min(nyquist), nyquist)`, or bypass when `nyquist <= 5.0`.
Add regression tests at rates 1 and 8.

### AV2-2 [CONFIRMED by inspection, Low–Med — regression] Stealing snapshot now built while holding `voices.write()`

`crates/audio/src/audio_system.rs:248-270`: `start_voice` takes `voices.write()`, then
acquires `sounds.read()` to build the audibility `HashMap` over **all** registered
sounds, `listener.read()`, and clones `groups`. The pre-fix code deliberately took
these snapshots *before* the voices lock ("Snapshot the shared state before taking
the voice lock so no thread ever waits for it while holding another lock" — that
comment and ordering were removed).

Two consequences:

1. **Contention/latency**: building `HashMap<u32, Audibility>` plus a `HashMap` clone
   while holding `voices.write()` blocks `mix_interleaved` (`:745`) and every
   voice setter for an O(sounds) duration whenever the cap is full. With many
   registered sounds this is a needless audio-thread stall on exactly the
   steal-heavy path. This is the trade-off made to build the map lazily (AU-10).
2. **Lock-order inversion [ANALYTICAL]**: `mix_interleaved` orders
   `groups.read() → voices.write() → sounds.read()` (`:743-746`); the steal path
   orders `voices.write() → sounds.read()/listener.read()/groups.read()`.
   A plain two-thread cycle cannot deadlock because the second acquisition is a
   shared read, but with a queued `groups.write()` writer
   (`set_group_volume:605`, `set_group_muted/solo`) and a fairness-preferring
   `RwLock`, a three-thread stall is possible in principle. At minimum the ordering
   is now inconsistent across the crate.

Fix: check `voices.read().len() >= cap` first (laziness preserved), then — still
*before* `voices.write()` — build the audibility map and snapshot
listener/groups, then lock voices and re-check the cap before scoring/removal.
A slightly stale snapshot is harmless for stealing heuristics.

**Closure note (2026-12-19, verified at HEAD `114df66`).** Closed as already
fixed by `d74fe2d` ("restore pre-lock stealing snapshot", 2026-12-09): the
snapshot is again built before the voice lock. Exact acquisition sequence in
`start_voice` (`crates/audio/src/audio_system.rs`): `voice_cap` (atomic, `:284`);
`sounds.read()` for the sound lookup (`:299`, released at `:318`);
`admission_priorities.read()` (`:325-330`, temporary); `voices.read()` for the
cap pre-check (`:336`, temporary, released before the block body); then the
steal snapshot — `sounds.read()` (`:340`, released at `:354`), `listener.read()`
(`:355`), `groups.read()` (`:356`) — all released before `voices.write()`
(`:362`). The only lock acquired while `voices` is held is the leaf
`next_voice_id` in `allocate_id` (`:428` → `:154-162`). For comparison,
`mix_interleaved` holds `groups.read()` (`:1001`) → `voices.write()` (`:1003`)
→ `sounds.read()` (`:1004`), and takes `reverb_zones`/`reverb`/`master_bus` only
after the voices guard is dropped (`:1146-1151`, `:1159`, `:1187`). The shared
edge is therefore `sounds/listener/groups` → `voices`, never the reverse, and no
path acquires the snapshot locks while holding `voices`. No test pins the
acquisition order; the nearest pin is
`audibility_snapshot_is_only_built_when_stealing_is_possible` (`:2115`,
laziness and per-system counter only). `cargo test -p ow-audio --lib -j 2`:
199 passed.

### AV2-3 [CONFIRMED, Low — residual] `doppler_pitch` can still return NaN for finite inputs

`crates/audio/src/mixer.rs:198-212` screens its *inputs* for finiteness, but not
values derived from them. With `source=(3e38,0,0)`, `listener=(-3e38,0,0)` (both
finite): `to_source` overflows to ∞, `distance=∞`, `direction=∞/∞=NaN`,
`radial=NaN`, `denominator=NaN`, and `(speed/NaN).clamp(0.5,2.0)=NaN`.

```
doppler_pitch((3e38,0,0),vel=-100, (-3e38,0,0),...) = NaN
doppler_pitch separation 1e20, approach 100 m/s    = 1.0   (expected ≈1.41)
```

The second case: `length()=∞` for any component ≳1.8e19, so
`direction = to_source/∞ = 0` and the shift silently becomes neutral.
In `AudioSystem` the mix is rescued downstream — the step guard
(`audio_system.rs:791-795`) replaces a non-finite step with `1.0` (note: `1.0`
absolute frames/s, ignoring the sound/config rate ratio) — so this is a
public-helper contract breach ("Non-finite inputs are neutral", `:177`), not a mix
poison. Severity Low (astronomical coordinates only).

Fix: after computing `distance`/`direction`/`radial`/`denominator`, return `1.0` if
any is non-finite; or compute the direction with a scaled length.

**Closure note (2026-12-19, verified at HEAD `114df66`).** Closed: the derived
values are guarded in `doppler_pitch` (`crates/audio/src/mixer.rs:235-260`). A
non-finite or degenerate `distance` returns `1.0` (`:240-242`); non-finite
`radial`/`denominator` returns `1.0` (`:247-249`); the Mach-1 saturation still
returns `2.0` (`:250-254`); a non-finite final pitch returns `1.0` (`:256-260`).
Pin: `doppler_is_neutral_when_derived_values_overflow`
(`crates/audio/src/mixer.rs:600-623`, added in `cf07146`) feeds this finding's
exact `(3e38, …, -3e38)` hostile input and asserts `1.0`, and asserts that a
1e20 separation with a 100 m/s approach still shifts (`> 1.0`; `Vec3::length`
is f64-hypot scale-safe, `crates/math/src/vec.rs:96-100`, so the second quoted
case no longer collapses to neutral). Hostile-input check:
`cargo test -p ow-audio --lib -j 2` → 199 passed, including the randomized
`doppler_sweep_is_bounded_and_neutral_at_degenerate_geometry` (`mixer.rs:795`).

### AV2-4 [CONFIRMED, Low — intentional change] Pitch clamp narrows the finite range

`crates/audio/src/sound.rs:71-85` (`0.01..=8.0`, non-finite → `1.0`), applied in
`set_sound_pitch` (`audio_system.rs:465-471`) and again at mix time (`:790`).

Verified: `sanitize_pitch(20)=8`, `sanitize_pitch(0.001)=0.01`,
`sanitize_pitch(0/-1)=0.01`, `sanitize_pitch(∞/NaN)=1`. A 4800-sample voice at
`set_sound_pitch(20)` did **not** finish within 480 frames (unclamped ×20 would
have), confirming the clamp is live in the mixer. Legitimate extreme pitches
(>8 chipmunk, <0.01 slow-motion) now play at the bound — that is the AU-4 fix as
suggested in the previous review ("clamp to e.g. `[0.01, 8.0]`"), so this is a
release-note item rather than a bug. Two footnotes: (a) `Sound.pitch` and
`AudioChannel.pitch` are clamped too but are **dead paths** — `start_voice` always
creates voices with `pitch: 1.0` (`audio_system.rs:330`) and `AudioChannel` is not
used by `AudioSystem` at all; (b) the mix-time re-sanitisation is unreachable via
public setters today (no API exposes a mutable `Voice`), harmless defence.

Fix (optional): document the supported pitch range in `set_sound_pitch` docs
(currently only "clamped to a finite positive range").

**Closure note (2026-12-19, verified at HEAD `114df66`).** By design — the
intentional AU-4 change, a release-note item, not a defect. Range contract:
`Sound::MIN_PITCH = 0.01` and `MAX_PITCH = 8.0`
(`crates/audio/src/sound.rs:71-73`); `sanitize_pitch` maps non-finite values to
`1.0` and clamps finite ones to `MIN_PITCH..=MAX_PITCH` (`sound.rs:75-85`); and
`AudioSystem::set_sound_pitch` documents "The supported range is `0.01..=8.0`
(0.01 = two octaves down, 8.0 = three octaves up): finite values outside it are
clamped to the bound … A non-finite value restores 1.0 instead of silencing the
voice" (`crates/audio/src/audio_system.rs:569-575`) — the optional fix above is
therefore already done. Pins: `degenerate_pitch_cannot_freeze_a_voice`
(`audio_system.rs:1915`) and the `MIN_PITCH..=MAX_PITCH` assertion in the sound
builder sweep (`sound.rs:402-407`). The footnotes remain accurate at HEAD: the
voice literal starts at pitch `1.0` (`audio_system.rs:435`) and
`AudioChannel` is still unused by `AudioSystem`.

### AV2-5 [CONFIRMED, Low — intentional change, broader than AU-6] 1 m reference alters all `min_distance < 1`

`crates/audio/src/mixer.rs:127`: `let reference = min.max(1.0);` replaces the
inverse term's `min`. For `min_distance = 0` this is the intended AU-6 fix
(`d=10, min=0`: silence → `0.099`), but every `0 < min < 1` also gets louder:

```
d=10, min=0.1 : pre 0.0099 -> new 0.0990   (10x)
d=2.00, min=0.5: pre 0.2499 -> new 0.4999  (2x)
d=0.75, min=0.5: pre 0.6667 -> new 1.0000
d=10, min=1 or 2: identical (sweep maxdiff = 0, see Checked-OK)
```

`min_distance` below 1 m is plausible for small/near sources, so normal-input
behaviour does change there. (The previous review's suggested fix — "floor the
reference distance … ~1 m" — does imply this; flagging for release notes.)

Fix (if preserving small-min semantics is preferred):
`let reference = if min > 0.0 { min } else { 1.0 };` — keeps the `min=0` fix and
restores the old curve for `0 < min < 1`.

### AV2-6 [ANALYTICAL, Low — residual race introduced by the cap=0 fix shape] `set_voice_cap(0)` vs concurrent `start_voice`

Sequential semantics work: `set_voice_cap(0)` marks voices `Stopped`
(`audio_system.rs:592-599`), they are silent and are retained-out on the next mix
(`:869`); probe confirmed `voice_count=1, playing=0` pre-mix, and raising the cap
back to 1 lets the next `play_sound` steal the stopped slot normally.

Two gaps:

1. **Race**: `start_voice` reads the cap at `:215`, *before* taking `voices.write()`
   at `:248`. A `play_sound` racing `set_voice_cap(0)` can pass the `cap==0` check,
   wait for the lock, then push a `Playing` voice *after* the stop sweep. The mixer
   never consults the cap, so that voice sounds indefinitely despite cap 0.
2. **Visibility**: until the next mix, stopped voices still count in
   `voice_count()`/`voice_ids()` (the pre-existing test at `:1313-1315` enshrines
   `voice_count()==1` after cap 0). Callers polling counts see phantom voices.

Fix: re-check `self.voice_cap()` under the voices lock immediately before
`push`, and/or `clear()` the list in `set_voice_cap(0)` instead of marking states.

### AV2-7 [CONFIRMED, Low — scoring edges] Stealing admission asymmetries

Core fix verified: equal candidate steals deterministically (oldest victim,
repo test `:1291-1301`), a 5000 m silent newcomer no longer evicts a 2 m voice
(`:1408-1421`), cap lowered 10→2 with 10 voices ended at `count=2, ids=[9,10]`
in probes. Remaining edges, all by construction of `audio_system.rs:274-305`:

1. **NaN position fails open loud.** `play_sound(id, Some(NaN))` sanitises to a 2D
   bed (`:220-226`), scored at full volume. Probe: NaN-position candidate evicted a
   positional victim at 10 m (`admitted=true, ids=[1]`), whereas
   `set_sound_position(NaN)` keeps the previous position (`:476-489`) — inconsistent
   fail-open vs fail-sticky for the same garbage input.
2. **Paused voices are sacrificed to silent candidates.** `voice_audibility`
   returns 0 for non-playing voices (`:391-393`), so a paused incumbent (score 0)
   loses to a fully-attenuated far candidate (`0 >= 0` admits; probe
   `admitted=true`). Slot-freeing may be intended, but it is undocumented and the
   candidate's admission ignores the victim's priority in this comparison.
3. **Candidate priority/occlusion/volume are hardcoded** (`1.0/0.0/1.0` at
   `:274-283`, matching a fresh voice's defaults). There is no way to preset a
   future voice's priority (`set_sound_priority` only touches live voices), so a
   candidate at the same position/volume as a priority-5 incumbent is rejected
   (probe: `admitted=false`). Sound behaviour, but priority is effectively an
   incumbent-only advantage — worth one doc line on `play_sound*`.

Fix for (1): reject the play (`return false`) on non-finite position, matching
`set_sound_position`'s ignore-garbage stance. (2)/(3): document.

### AV2-8 [CONFIRMED, Low — residual] `channels=0` sounds are admitted, then silently stopped

`start_voice` rejects empty samples and `sample_rate==0` (`audio_system.rs:235`)
but not `frame_count()==0`. A `Sound` with `channels=0` and samples registers and
`play_sound` returns `true` (`voice_count=1`), only to be `Stopped` on the first
mix (`:757-760`). Probe confirmed. Note `Sound::with_samples` (`sound.rs:87-95`)
claims "`frame_count` already treats channels as 1" — it does not
(`frame_count` returns 0 for `channels==0`, `sound.rs:175-177`); the *duration*
computation is the part that uses `.max(1)`.

Fix: reject on `sound.frame_count() == 0` in `start_voice` (covers empty and
`channels=0`), and correct the comment.

### AV2-9 [CONFIRMED, Low — fix mostly works] Reverb tail: 2 s window, then frozen — and only while frames render

`crates/audio/src/reverb.rs:106-119`: while `wet==0`, `reverberate(0,0)` advances
the delay lines for `tail_frames` (2 s, `:23`), refreshed on any non-zero input
while wet>0. After that the lines freeze with residual energy in them. Comb delays
are 29.7–41.6 ms (`:10`), i.e. ~48–67 feedback passes (×0.84, plus loop damping)
in 2 s, a worst-case decay of 0.84⁴⁸ ≈ 2.3e-4 before damping.

Measured resurfacing after a rendered 3 s `wet=0` gap (first 100 ms after restore):

```
impulse 1.0          sustain_peak 0.141 -> resurfaced 4.2e-6
55 Hz sine, amp 1    sustain_peak 1.288 -> resurfaced 1.38e-4
440 Hz sine, amp 1   sustain_peak 1.424 -> resurfaced 1.29e-4
noise, amp 1         sustain_peak 1.999 -> resurfaced 6.1e-5
DC 1.0               sustain_peak 6.250 -> resurfaced 6.9e-4
55 Hz sine, amp 20   sustain_peak 25.76 -> resurfaced 2.76e-3   (pre-clamp hot mix)
```

So for programme at ≤ full scale the 2 s window is enough (≈ −80 dB residual,
below the repo test's 1e-3 threshold with ~250× margin on an impulse), but the
doc claim "cannot resurrect old audio" (`reverb.rs:95-97`) is overstated: the
residual scales linearly with the *pre-clamp* mix peak, and `mix_interleaved`
feeds the reverb before the final clamp (`audio_system.rs:880-907`), so stacked
voices can resurrect a faint −51 dBFS tail. (The DC sustain peak of 6.25× is
pre-existing comb DC resonance, unchanged by this commit.)

Second sub-case: the advance is driven by *rendered frames*. `mix_interleaved`
returns early on sub-frame buffers (`:735-737`) before the reverb pass, and a
direct `Reverb` user who simply stops calling `process` gets the old freeze
verbatim. Probe: impulse → `wet=0` → 100 empty + 100k sub-frame mixes → restore:
peak **0.059** resurfaced (vs 3.9e-6 after properly rendered silent frames). In
sample-clock terms this is arguably correct (no samples rendered = no time
passed), but it should be documented, since AU-7's scenario was precisely
"toggle wet and hear the past".

Fix: when `tail_frames` reaches 0 in the wet=0 branch, zero the comb/allpass
buffers, `low_pass` states and indices (or clear on the wet 0→positive edge when
the tail has expired); soften the doc claim to the measured bound. Document that
decay advances per rendered frame, not wall-clock.

### AV2-10 [CONFIRMED, Low] Partial trailing chunk runs the reverb past the returned frame count

`crates/audio/src/audio_system.rs:886-897` iterates `out.chunks_mut(channels)`.
When `out.len()` is not a multiple of `channels` and the tail chunk has ≥2
samples (e.g. `channels=4`, `len=6`), that partial chunk is processed as an extra
frame: the reverb advances 2 unreturned samples per buffer and tail audio is
written into samples beyond `frames * channels`. Probe (primed tail, 4ch,
`len=6`): returned `frames=1`, leftover `out[4..] = [1.9e-7, -1.3e-7]`
(non-zero), proving the extra advance. Stereo `len` odd is accidentally safe
(tail chunk len 1 breaks out before processing); mono has no remainder.

Fix: iterate `out[..frames * channels].chunks_mut(channels)` in the reverb pass.

### AV2-11 [CONFIRMED by probes, Low — residual] Remaining raw-field bypasses; none poisons the `AudioSystem` mix

The mission asked specifically whether any path can still poison the mix, low-pass
state or reverb buffers. Answer for the `AudioSystem` API: **none found**. Probes
with a raw-poisoned registered `Sound` all stayed finite: `volume=NaN/∞/-5` →
silent (gain guard `:796-801`), `volume=1e30` → clamped output, `min/max=NaN` →
silent, samples `[MAX,-MAX,…]` and `[∞,NaN,…]` → finite (interpolated values are
sanitised inside `LowPass::process`). `AudioConfig{sample_rate:0, channels:0,
master/doppler/speed=NaN}` and `{sample_rate:u32::MAX}` mixed finite.

Residual raw stores that survive only because point-of-use defences catch them —
worth sanitising at the setter for defence in depth, severity Low:

- `Sound::with_distance_range/with_position/with_velocity` store raw
  (`sound.rs:121-135`). Distances are rescued by `distance_attenuation`;
  position/velocity fields are dead (mixer never reads `Sound.position`).
- `AudioSystem::set_sound_occlusion_params` stores raw (`audio_system.rs:537-543`);
  rescued by `occlusion_effect` re-sanitising (probe: NaN params at occlusion 1
  → finite, silent). This was already flagged pre-fix.
- `AudioConfig` is stored raw (`:131`): `config()` still exposes NaN
  `master_volume`/`doppler_factor`/`speed_of_sound` even though the internal
  master copy is sanitised (`:127`) and Doppler self-guards.
- `register_sound` stores the `Sound` as-is (`:163-169`); covered above.
- `ReverbZone` public fields can be struct-literal poisoned (`send=NaN`,
  `fade=MAX`, NaN centre): `weight_at`/`blend_reverb_send` return finite 0
  (probe confirmed) thanks to the clamp + non-finite `t` check
  (`reverb_zone.rs:106-123`).
- `AudioChannel` (standalone, unused by `AudioSystem`): raw `volume=NaN` field
  makes `get_effective_volume()` return NaN (`channel.rs:96-102`). Its setters
  are fixed; the pub field is the hole, same pattern as the others.

### AV2-12 [INSPECTION, Low — test hygiene] Snapshot-proving counter is a process-global

`AUDIBILITY_SNAPSHOTS` (`audio_system.rs:120-123`) is one `static` shared by all
tests in the binary; `audibility_snapshot_is_only_built_when_stealing_is_possible`
(`:1499-1512`) stores 0 and asserts an absolute 0, while sibling stealing tests
increment the same counter in parallel (default test threading). The window is
tiny, so this is a low-probability flake, but it is a flake by construction.
(The production build is unaffected; the static is `#[cfg(test)]`.)

Fix: assert on a before/after delta, serialise the test, or count per-system.

### AV2-13 [CONFIRMED, Low — residual, pre-existing] `sanitize_direction` overflows to the zero vector; `get_right` fallback pans hard right

`crates/audio/src/mixer.rs:143-151` normalises via `length_squared().sqrt()`.
For a finite direction of magnitude ≳1.8e19 the square overflows to ∞ and the
result is `(0,0,0)` — stored, not fallen back to. Probe:
`set_listener_orientation((1e30,0,0), UP)` left `listener.forward = (0,0,0)`,
which then also poisons later fallbacks (`sanitize_vec3` fallback = the stored
zero). Relatedly, parallel forward/up now yields `get_right() = Vec3::RIGHT`
(`listener.rs:54-56`, new fallback) instead of the pre-fix zero vector → centre
pan; probe showed source pan is then computed against world +X regardless of
facing. The huge-direction overflow itself is pre-existing (`Vec3::normalize`
has the same ∞-length behaviour), so this is a residual the new helper inherited
while claiming "a usable unit direction".

Fix: scale-normalise (divide by max component first, then length), treat
non-finite length as degenerate → fallback; make `get_right`'s fallback
`Vec3::ZERO` (→ centre pan) rather than arbitrary `RIGHT`.

### AV2-14 [CONFIRMED, Low — residual, pre-existing] `Sound::sample_at(usize::MAX, _)` panics in debug builds

`crates/audio/src/sound.rs:192`: `frame * channels + …` overflows before the
`.get()` bounds check can help (probe: panic with `channels=2`). In release it
wraps to a wrong-but-bounds-checked index. Not touched by `8729e40`; included
because the previous review listed `sample_at` as bounds-safe without this caveat.

Fix: `frame.checked_mul(channels)` → 0.0 on overflow.

---

## Normal-input equivalence (behaviour preserved where it should be)

Verified by sweep/probe against the pre-fix formulas, not just by reading:

- `distance_attenuation`, `min_distance ≥ 1`: **bit-identical** (2000-sample sweep, maxdiff 0). Only `min < 1` changes (AV2-5).
- `doppler_pitch`, subsonic (`|v| ≤ 200` at 343): **identical** (2000-sample sweep, maxdiff 0). Approaching sweep: `170→1.983, 171→1.994, 172→2.0, 343→2.0, 344→2.0, 1000→2.0` — monotone, flat at the clamp; the `denominator ≤ speed*1e-3` early return sits deep inside the already-saturated region (`denominator ≤ speed/2` saturates), so there is no discontinuity to observe. Receding saturates at 0.5 as before.
- `ReverbZone::weight_at`, fade ≤ 1e6: **identical** formula sweep (maxdiff 0); `fade=MAX` → clamped 1e6, centre weight ≈ 0.5 as intended.
- `LowPass`, finite normal rates/cutoffs: unchanged arithmetic. (Non-finite cutoff now bypasses instead of poisoning — intended; `sample_rate ≤ 0/NaN` now falls back to 48 kHz instead of the old `max(1)` bypass — only affects absurd rates.)
- `Reverb`, wet > 0, finite inputs: same reverberation and mix arithmetic; only the `tail_frames` bookkeeping was added. `Reverb::new(rate ≤ 768k)` unchanged; above the cap the delays shrink in seconds (the documented trade for the OOM fix).
- Stereo/mono mixing: unchanged. 4-channel dry probe: RMS `ch0=ch1=ch2=ch3=0.3564`, `ch2==ch3==(ch0+ch1)/2` exactly in the wet case — extras are mono mirrors, not silent and not independent surround content (documented at `audio_system.rs:21-23`).
- Voice stealing for the previously-passing scenarios (least-audible, priority protection, equal-oldest) still passes; the only intended change is admission by `candidate >= victim` (AV2-7 edges aside). Total-order tie-break (`total_cmp` score → priority → id, `:422-425`) untouched, so determinism is preserved — the audibility `HashMap` is lookup-only.

Intentional behaviour changes to release-note: pitch range (AV2-4), sub-1 m
distance curve (AV2-5), `wet=0` tail now decays instead of freezing (AU-7,
subject to AV2-9), `channels ≥ 3` no longer silent, non-finite controls mute/
neutralise instead of poisoning, cap=0 stops voices, and less-audible newcomers
are now refused at a full cap (`play_sound` returning `false` in cases that
previously evicted an incumbent — callers that assumed unconditional admission
should be checked).

## Checked and OK (negative results)

- No NaN/∞ path found into the final mix, `LowPass` state, or reverb comb/allpass
  buffers through the public `AudioSystem`/`Reverb`/`LowPass` APIs, including raw
  `Sound` fields, NaN/∞/±MAX samples, NaN occlusion params, and poisoned
  `AudioConfig`s (probes quoted in AV2-11).
- Alternating/constant `f32::MAX` reverb inputs produced finite (zero) outputs —
  comb/allpass store-sanitisation holds even when stored values overflow.
- `occlusion_effect` remains fully sanitising on every use; NaN factor still
  fails open `(1.0, 20000)` by design/test (unchanged semantics, noted pre-fix).
- `distance_attenuation` fuzz edges (`min=MAX`, `max=NaN/-∞/∞`) all finite;
  `max=∞` keeps the pre-existing never-quite-silent inverse tail.
- `Reverb::new` cannot be OOM'd via `u32::MAX` any more (cap equivalence probed);
  at 768 kHz the buffers total < 1 MiB.
- Repo suite: `cargo test -p ow-audio` — **58 passed, 0 failed** (includes the new
  AU-1…AU-10 regression tests).

## Reproduction

- `cargo test -p ow-audio` (in `D:\Projects\OpenWorldEngine`).
- Scratch harness (not part of the repo):
  `%TEMP%\opencode\qa-audio-v2-scratch` — `cargo run` against path dependencies on
  `ow-audio`/`ow-math`. Key outputs quoted inline: LowPass panics at
  `cut=0.3/rate=1`, doppler `NaN` at ±3e38, tail resurfacing peaks per stimulus,
  stealing probe admissions, 4ch RMS equality, frozen-tail peak 0.059 via
  empty/sub-frame mixes.
