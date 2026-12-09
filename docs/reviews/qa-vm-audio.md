# Adversarial QA review — script VM (`ca5e0b7`) and audio features (`9bb46f7`)

Scope: `crates/gameplay/src/script.rs` and `crates/audio/src/{mixer,reverb,reverb_zone,audio_system}.rs`
(plus the small helpers in `sound.rs`/`listener.rs`/`ow-math` needed to judge reachability).

Method: full read of both diffs; baseline `cargo test -p ow-gameplay` (41 passed) and
`cargo test -p ow-audio` (42 passed); then a scratch harness in
`%TEMP%\opencode\qa-vm-audio-scratch` (path-depends on the crates, no repo files touched)
executing the adversarial inputs quoted below. Findings marked **[ANALYTICAL]** were
reasoned/calculated from the code but deliberately not executed (e.g. the multi-GiB
reverb allocation, which would OOM the test host).

Severity scale: **High** = feature broken on its main path; **Medium** = wrong behaviour
on reachable inputs; **Low** = edge-case, API-contract, or hardening issue.

## Summary of confirmed bugs

| ID | Sev | Finding |
|---|---|---|
| VM-1 | High | Instruction-budget exhaustion kills a VM fiber instead of suspending it |
| VM-2 | Medium | `run()` errors are non-terminal and destructive: operands lost, pc advances, resume skips the failing instruction |
| VM-3 | Medium | `Instruction::encoded_len()` is wrong for `PushFloat` (9 advertised, 5 encoded) |
| VM-4 | Low–Med | Jumps may land in the middle of an instruction; jump-to-end rejected inconsistently |
| VM-5 | Low–Med | Mixed int/float comparisons go through `f32` and give wrong equality/order |
| VM-6 | Low–Med | `WaitSeconds(NaN/∞)` leaks a fiber forever; NaN `dt` poisons `total_time` |
| AU-1 | Medium | NaN volume/pitch-independent setters + config + positions poison the whole mix with NaN |
| AU-2 | Medium | One NaN sample permanently poisons `LowPass` state and the `Reverb` comb/allpass buffers |
| AU-3 | Medium | Voice stealing is unconditional: a worthless newcomer always evicts the least-audible incumbent |
| AU-4 | Low–Med | `pitch = 0` (incl. `pitch = NaN`) and `sample_rate = 0` voices freeze forever, leaking voice slots |
| AU-5 | Low | `doppler_pitch` flips from 2.0 to 0.5 exactly at Mach 1 |
| AU-6 | Low | `distance_attenuation` with `min_distance = 0` is silence at every distance > 0 |
| AU-7 | Low–Med | Reverb tail is frozen (not decayed) while wet = 0 and audibly resurfaces when wet is restored |
| AU-8 | Low | `ReverbZone::weight_at` overflows to 0 for `fade_distance = f32::MAX` |
| AU-9 | Low | Mixer silently outputs silence on channels ≥ 2 for `channels > 2` configs |

Hardening suggestions (container parser limits, string-clone amplification, ID wrap,
unbounded registries, huge-`sample_rate` allocation, occlusion fail-open semantics,
native-callback panic policy, …) are in the second half. No panic reachable from
untrusted *bytecode* was found in the VM core, and no panic was found in the new audio
paths under finite inputs — see "Checked and OK".

---

## VM findings

### VM-1 [CONFIRMED, High] Budget exhaustion terminates the fiber (`script.rs:1175-1186`, `1200-1202`)

`ScriptVm::tick` maps *every* `Err` from `run()` to `ScriptYield::Done` and marks the VM
`Finished`. `BudgetExhausted` is returned as an ordinary error from `execute`, so a
perfectly finite script that needs more than `DEFAULT_INSTRUCTION_BUDGET` (1024)
instructions between `Wait`s is killed on its first manager tick instead of being
suspended and resumed next frame. Evidence (count-down loop, 500 iterations,
4005 instructions total):

```
direct run():  run0=Err(BudgetExhausted{1024}) executed=1024 locals=[372]
               run1=Err(BudgetExhausted{1024}) executed=2048 locals=[244]
               run2=Err(BudgetExhausted{1024}) executed=3072 locals=[116]
               run3=Ok(Finished)              executed=4005 locals=[42]
via ScriptManager::update(): after 1 tick active_fiber_count()=0   // killed, vm gone
```

The fiber is also removed by `ScriptManager::update`'s `retain`, so the host cannot even
inspect `last_error` afterwards (silent death). The same applies to
`with_instruction_budget(0)`: first tick → `BudgetExhausted{0}` → fiber dead.

Fix: distinguish "slice exhausted" from "fatal error". E.g. return `Ok(VmStatus::Waiting)`
(or a new `Yielded`/suspended status) on budget exhaustion and map that to
`ScriptYield::Yield`/`WaitFrames(1)` in `tick`, keeping `Err` for real faults. If killing
genuinely-infinite loops is desired, count *consecutive* budget-only slices and terminate
after N. At minimum, document that scripts must budget < 1024 instructions between waits —
but that makes most realistic loops (iteration-heavy mission logic) impossible.

### VM-2 [CONFIRMED, Medium] `run()` errors leave status `Running`, destroy operands, and resume past the fault (`script.rs:1162-1172`, `1188-1285`, `1230`, `1326-1366`, `1443-1450`)

`VmStatus::Finished` is documented as "Hit `return` or a terminal error" (`:1066`), but
`execute` only sets `Finished` on `Return`; every `?` propagates with status still
`Running`. Worse, `self.pc = next_pc` happens before execution (`:1207`) and operands are
popped before validation, so a caller that simply calls `run()` again (the natural retry
after an `Err`) resumes *after* the failing instruction with a corrupted stack:

```
[PushInt 10, PushInt 0, Div, PushInt 99, Return]
  run1=Err(DivisionByZero) status=Running stack=[] pc=19     // both operands consumed
  run2=Ok(Finished)        status=Finished stack=[Int(99)]   // fault silently skipped
[PushInt 123, StoreLocal 9(bad), PushInt 7, Return]  // locals=0
  run1=Err(BadLocalIndex(9)) stack=[]                        // 123 popped then discarded
  run2=Ok(Finished)        stack=[Int(7)]
native returning Err(NativeError): run1 stack=[] (args split_off'd and lost), run2 stack=[Int(5)]
```

`tick()` masks this by forcing `Finished` on error, so behavior differs between the two
entry points. Related: `run_with_budget` sets `last_error` on error but never clears it on
success — after Err-then-Ok, `last_error()` still returns `Some(DivisionByZero)` (verified).

Fix: in `execute`, on any error set `status = Finished` (and snapshot/restore stack+pc
around the failing instruction if resumability is intended — it should not be for faults).
Clear `last_error` on entry to a new run or on success. Make `run()` and `tick()` agree.

### VM-3 [CONFIRMED, Medium] `encoded_len(PushFloat)` = 9, actual encoding = 5 (`script.rs:699-702`, `754`)

```rust
Instruction::PushInt(_) | Instruction::PushFloat(_) => 9,   // PushFloat encodes 1+4=5 bytes
```
Verified: `PushFloat(1.5).encoded_len()==9` but `encode()` emits 5 bytes. `encoded_len`
exists precisely so builders can compute jump offsets (the in-repo tests use it for
`Jump`/`JumpIfFalse`, which are correct, so the bug slipped through). Any assembler that
uses `encoded_len` to lay out code containing `PushFloat` computes jump targets 4 bytes
off — landing mid-instruction (see VM-4) or at the faults in VM-2.

Fix: split the arm — `PushInt(_) => 9, PushFloat(_) => 5`. Add a round-trip test asserting
`encoded_len() == encode().len()` for every variant.

### VM-4 [CONFIRMED behaviour, Low–Med] Jumps into instruction interiors are accepted; jump-to-`len` is rejected (`script.rs:1287-1293`, `1263-1271`)

`jump_target` checks only `0 <= target < code.len()`. There is no instruction-boundary
validation, so a jump into operand bytes decodes whatever opcode lurks there. Verified:
bytes `[Jump(+1), PushInt(<0x60 …>), Return]` jump to pc=6, the first operand byte
`0x60 = RETURN`, and finish cleanly with an empty stack instead of pushing the integer.
Conversely a jump to exactly `code.len()` is `InvalidJump`, while *falling through* to
`len` gives `EndOfCode` — inconsistent endpoints.

Security impact is limited (a bytecode author could emit the same instructions directly),
but for corrupt/buggy programs it means silent unintended execution instead of a clean
`InvalidJump`, and it defeats any future verifier. Fix (hardening): track decoded
instruction spans (visited-pc intervals) and reject targets inside a known interior, or
validate the whole program at load with a linear decode and a boundary set; allow
`target == len` consistently (decide one convention).

### VM-5 [CONFIRMED, Low–Med] Mixed int/float comparison loses precision via `f32` (`script.rs:1373-1374`)

`(Int,Float)` compares `(*a as f32).partial_cmp(b)`. Verified:
`PushInt(16_777_217), PushFloat(16_777_216.0), Eq` → `Int(1)` — claims 16777217 equals
16777216.0. The same `as f32` widening is used in mixed arithmetic (`as_float`, `:301`,
`:1344`), where the result type forces `f32` anyway, but comparisons need not lose there.

Fix: compare mixed operands in `f64` (`i64 as f64` vs `f32 as f64`) — exact up to 2^53 —
or implement an exact int/float comparison. Document the remaining >2^53 caveat.

### VM-6 [CONFIRMED, Low–Med] `WaitSeconds(NaN|∞)` and un-sanitised `dt` (`script.rs:136-139`, `204-208`)

```rust
FiberWaitCondition::Seconds(secs) => { *secs -= ctx.delta_time; *secs <= 0.0 }
```
Verified: a closure fiber returning `WaitSeconds(NaN)` or `WaitSeconds(∞)` is still
active after 10 frames (`NaN <= 0.0` is false forever; `∞` never counts down) — a leaked
fiber slot. `ScriptManager::update(dt)` also stores `dt` raw: NaN `dt` permanently poisons
`total_time` and every pending `Seconds` wait. (VM bytecode itself can only `Wait` 1 frame,
so the untrusted-bytecode surface is just hostile `dt`/host code — hence Low–Med.)

Fix: sanitise at the boundaries — `update` should clamp non-finite/negative `dt` to 0;
`WaitSeconds` should map non-finite to 0 ("ready now") or a documented fail-safe.

### VM hardening suggestions

- **[ANALYTICAL, Low] String-clone amplification.** `PushString`/`LoadLocal`/`LoadGlobal`
  `.cloned()` the value (`:1213-1243`). A container string of size S loaded in a loop costs
  a full S-byte clone per load; the 1024-instruction budget caps *count*, not bytes
  (512 loads of a 10 MB string ≈ 5 GB memcpy per tick). Consider `Arc<str>`/interned
  strings in `ScriptValue`, or cap string length in the container parser.
- **[CONFIRMED behaviour, Low] Trailing bytes ignored.** `from_bytes` never checks
  `cursor == data.len()` after reading code; a valid container + `b"GARBAGE-TAIL"` parses
  `Ok`. Reject trailing data (new error variant) to catch version skew/corruption early.
- **[ANALYTICAL, Low] Oversized tables.** `string_count`/`native_count` are `u32` but
  operands address strings/natives by `u16`; entries beyond 65536 are unreachable yet still
  allocated (≥4 input bytes → 24-byte `String` each, ~6× amplification), and `code` is
  `to_vec()`-duplicated. Cap counts at 65536 (or a format constant) and consider total-size
  limits. The parser itself is otherwise exemplary: `Vec::new()` without `with_capacity`,
  `checked_add` + `.get()` in `read_slice` — a header claiming `u32::MAX` strings returns
  `Truncated` in ~1 µs (verified), no pre-allocation DoS.
- **[Low] Builder panics.** `ScriptProgramBuilder::string/native` use `.expect(...)`
  (`:875`, `:882`) — a host tool assembling >65535 entries panics instead of returning an
  error. Return `Option`/`Result` or document the panic as a contract.
- **[Low] Native callback panics propagate.** `call_native` invokes host code at `:1450`
  with no `catch_unwind`; a panicking native (easy to write against untrusted args, e.g.
  the test's own `value * 2`) unwinds through `ScriptManager::update`. Either document
  "callbacks must not panic" normatively or wrap with `catch_unwind` → `NativeError`.
  Note args have already been `split_off` at that point (see VM-2).
- **[Low] Undocumented number semantics.** Integer `Add/Sub/Mul/Div` wrap silently
  (`wrapping_*`, `:1332-1339`; verified `i64::MIN / -1 == i64::MIN`, no panic in debug).
  Safe, but `Instruction` docs should say "wrapping". Similarly `Float` NaN is truthy
  (`NaN != 0.0`), `NaN as i64 == 0`, mixed `Eq(NaN,NaN)==false` — all defensible, all
  currently undocumented; document or reject non-finite `PushFloat` immediates.
- **[Low] `Wait` via direct `vm.tick()`/`run()` loop is a no-op** — the 1-frame wait is
  only honoured through `ScriptManager`/fiber scheduling. Fine if documented; worth a
  doc line on `run`/`tick`.

---

## Audio findings

### AU-1 [CONFIRMED, Medium] Non-finite inputs poison the entire mix (`audio_system.rs:347`, `:475`, `:531`, `:112/:121`, `:365-380`, `:512-524`; `mixer.rs:105-153`)

`f32::clamp` **preserves** NaN (verified: `NaN.clamp(0,1)==NaN`), and the
volume-family setters rely on it alone:

- `set_sound_volume(id, NaN)`, `set_group_volume(_, NaN)`, `set_master_volume(NaN)`,
  and `AudioConfig{master_volume: NaN}` in `AudioSystem::new` (stored raw, `:112`):
  each makes **every output sample NaN** (960/960 in the harness), on every subsequent
  buffer, because final `sample.clamp(-1.0, 1.0)` (`:743`) also preserves NaN.
  Contrast `set_sound_low_pass`/`set_sound_occlusion`/`set_*_priority`, which correctly
  route through finite-checks (`sanitize_unit`/`sanitize_priority`, `set_sound_low_pass:384`).
- Positional helpers are inconsistent: `occlusion_effect` sanitises everything, but
  `distance_attenuation(NaN,1,100)==NaN`, `pan_gains(NaN)==(NaN,NaN)`,
  `spatial_pan(NaN-vec, RIGHT)==NaN`, `doppler_pitch(speed=NaN)==NaN`.
  A voice at `Vec3::new(NaN,0,0)` (via `set_sound_position`, raw `:365`, or a NaN listener
  position from `:512`) renders 960/960 NaN samples and its cursor becomes NaN, so the
  voice never finishes and keeps emitting NaN. Note `gain <= 1e-6` (`:654`) is false for
  NaN gain, so the silent fast-path never rescues it.
  (Rust `f32::max/min` *do* ignore NaN — verified — which is why `min_distance=NaN`
  degrades to 0 rather than NaN; the `clamp` cases above are the broken ones.)

Fix: add a `sanitize_finite(value, fallback)` and apply it in `set_sound_volume`,
`set_group_volume`, `set_master_volume`, `AudioSystem::new` (master), and the
`Vec3` setters (non-finite position → keep previous or zero; velocity → zero; orientation
already degrades gracefully via `normalize` returning the input for NaN — `ow-math:96-103`
— but set it explicitly). Defence in depth in the pure helpers, mirroring
`occlusion_effect`: `distance_attenuation` non-finite distance → 0.0,
`spatial_pan`/`pan_gains` non-finite → 0.0 (centre), `doppler_pitch` any non-finite → 1.0.
Finally, replace `gain <= 1e-6` with `!(gain > 1e-6)` so NaN gain takes the silent path,
and consider `sample.clamp` guarded by `if is_finite` else 0 at output.

### AU-2 [CONFIRMED, Medium] Stateful filters/reverb are permanently poisoned by one bad sample (`mixer.rs:165-183`, `reverb.rs:81-111`, `134-165`)

- `LowPass::process(300 Hz)` after a single `process(NaN, …)`: returns `(NaN,NaN)`
  forever (state `[NaN,·]` satisfies `state += alpha*(x-state)` = NaN). One NaN *cutoff*
  does the same. In-system cutoff NaN is mostly screened by `set_sound_low_pass`, but a
  NaN *sample* is reachable: `Sound.samples` is public/`with_samples` accepts NaN, and the
  mixer feeds interpolated samples straight into the filter (`audio_system.rs:697`).
- `Reverb`: one `process(NaN, 0)` at wet=1 → first NaN output at sample 1424 (after the
  shortest comb delay), and the final 1000 of the next 48000 silence samples are
  1000/1000 NaN. `process(∞,…)` → `(NaN,NaN)` from sample 1424 onward. The bad sample
  recirculates through comb feedback/allpass buffers indefinitely; there is no reset API,
  so an `AudioSystem`'s reverb is dead for the process lifetime. Composition makes this
  worse: `mix_interleaved` runs the reverb *before* the final clamp (`:722-744`), so any
  AU-1 NaN gain mixed while wet>0 permanently infects the reverb even after the gain is fixed.

Fix: sanitise at the state boundary — in `LowPass::process` and `Reverb::process_with_send`,
map non-finite inputs/cutoff to 0/bypass, and if state is found non-finite, reset it to 0
(finite-check after update is cheap and only needs to trigger on the bad frame).
In `mix_interleaved`, clamp/sanitise samples *before* the reverb pass.

### AU-3 [CONFIRMED, Medium] Stealing never compares the newcomer (`audio_system.rs:200-242`)

`start_voice` steals the least-audible incumbent unconditionally, then admits the new
voice — the candidate's own audibility (position is right there in the parameters) is
never scored. Verified with cap=1: an important voice at 2 m is evicted by a new voice
at 5000 m whose distance attenuation is exactly 0 (`voice_ids` `[0]` → `[1]`).

Related cap edge: `set_voice_cap(0)` (`:468`, documented as lazy) makes *all* new starts
fail (`:201`) while existing voices keep mixing audibly forever — there is no path that
ever steals them down. Verified output max = 0.5 with cap=0.

Fix: score the candidate the same way (`voice_audibility` with a scratch `Voice`) and
only steal if `candidate_score >= victim_score` under the same tie-break (or always admit
only priority-tagged voices whose priority beats the victim). Decide and document cap=0
semantics: either `set_voice_cap` enforces immediately, or cap=0 means "stop everything".

### AU-4 [CONFIRMED, Low–Med] Frozen voices: `pitch = 0` and `sample_rate = 0` (`audio_system.rs:355-362`, `:210-212`, `:650-652`)

`set_sound_pitch` does `pitch.max(0.0)` — and since `NaN.max(0.0)==0.0`, `pitch=NaN`
also lands here (verified). With pitch 0 the step is 0: the voice repeats sample 0
forever, never ends (looping or not), holds a voice slot, and emits a constant DC value.
`pitch=∞` (not screened) ends the voice abruptly after one frame (verified, voices 1→0).
Separately, a `Sound` built with `sample_rate=0` passes `start_voice`'s non-empty check
and also freezes (`step = 0/48000`), outputting sample 0 forever; `with_samples` computes
`duration = ∞` for it (`sound.rs:71`).

Fix: sanitise pitch to a finite positive range (non-finite → 1.0; clamp to e.g.
`[0.01, 8.0]` or whatever the engine's supported range is) and reject/zero-rate sounds in
`register_sound`/`start_voice`, or clamp `Sound::new` sample_rate to ≥1 with a debug assert.

### AU-5 [CONFIRMED, Low] Doppler flips sign at Mach 1 (`mixer.rs:152`)

`(speed / (speed + radial*factor)).clamp(0.5, 2.0)` — when an approaching source crosses
the sound barrier the denominator goes negative and the clamp saturates to the *lower*
bound. Verified approaching at −343 m/s → 2.0, at −344 m/s → 0.5 (a receding pitch!),
−400 m/s → 0.5. Finite-input behaviour is otherwise well-clamped.

Fix: clamp the denominator (`(speed + radial*factor).max(speed * 1e-3)`), or return the
upper clamp when the denominator is ≤ 0.

### AU-6 [CONFIRMED, Low] `min_distance = 0` silences everything (`mixer.rs:105-117`)

`inverse = (min / distance).clamp(0,1)` with `min=0` is 0 at every `distance > 0`
(verified: `distance_attenuation(10,0,100)=0`, `(0.001,0,100)=0`, but `(0,…)=1` — a cliff
at the listener position). `with_distance_range(0, …)` or a hand-built `Sound` with a
zeroed field hits this; such voices are also always stolen first (audibility 0).

Fix: floor the reference distance used by the inverse term (e.g. treat an effective
minimum of ~1 m, the `Sound::new` default), or switch to a `1/(1+d)` style curve that is
well-defined at 0. Document whichever is chosen.

### AU-7 [CONFIRMED, Low–Med] Wet=0 freezes the reverb tail; it resurfaces stale (`reverb.rs:82-84`; `audio_system.rs:723`)

`process_with_send` early-returns when `wet <= 0` without advancing the combs, and
`mix_interleaved` doesn't call the reverb at all when wet=0. Verified: impulse → wet=0 for
1 s of silence → wet=1 → the frozen tail re-emerges in silence with peak 0.14. Time frozen
is arbitrary, so toggling the master wet control resurrects old audio. (Inconsistent with
send=0, where the combs *do* advance but the output is multiplied by `wet*send = 0`, i.e.
the tail is silently decayed and cut audibly — the doc at `reverb.rs:79` says "still
letting an existing tail decay", which is only true internally.)

Fix: pick one semantic — either keep advancing with output discarded while wet=0 (tails
always decay in real time), or clear comb/allpass buffers on the wet 0→positive transition
(in `set_wet`). Document the send=0 tail-cut explicitly.

### AU-8 [CONFIRMED, Low] Zone fade overflow (`reverb_zone.rs:110`)

`t = ((distance + fade) / (2.0 * fade)).clamp(0,1)` — with `fade = f32::MAX`,
`2.0*fade = ∞`, so `t = 0` and `weight_at(centre) = 0` (verified) instead of ~0.5–1.
`with_fade` accepts any finite positive value (`:58-65`). Fix: compute as
`0.5 + distance/(2*fade)` with a clamped ratio, or clamp `fade_distance` to a sane max
(e.g. 1e6) in `with_fade`/`weight_at`.

### AU-9 [CONFIRMED, Low] Channels > 2 are silent (`audio_system.rs:596-598`, `:704-709`, `:730-737`)

Stereo is written to channels 0/1 only; with `AudioConfig{channels:4}` the harness got
RMS ch0=ch1≈0.5, ch2=ch3=0 exactly. Nothing validates or documents "1 or 2 channels only".
Fix: either assert/clamp config channels to 1..=2 in `AudioSystem::new`, or downmix/map
extra channels (at minimum duplicate mono centre content). Same for the reverb pass,
which only touches `frame[0..2]`.

### AU-10 [CONFIRMED by inspection, Low–Med perf] Audibility map built on every `play_sound` (`audio_system.rs:213-225`)

`start_voice` collects a `HashMap<u32,Audibility>` over *all* registered sounds while
holding the sounds read-lock, before checking whether `voices.len() >= cap` even requires
stealing. Scenes with thousands of registered sounds paying an O(n) hashmap build per
one-shot (potentially per frame) is pure waste; the snapshot is only needed inside the
stealing loop (`:235-242`).

Fix: move the audibility snapshot under the `voices.len() >= cap` condition (build once,
lazily, before the loop). Note the stealing loop is also O(n²) in the number stolen
(recompute scores + `Vec::remove` per victim) — fine at the 256 default cap, worth a
mention if caps grow.

### Audio hardening suggestions

- **[ANALYTICAL, Low–Med] `Reverb::new(u32::MAX)` allocation.** `new` sizes buffers from
  the raw `u32` sample rate (`reverb.rs:31-49`, also reached via `AudioConfig.sample_rate`
  at `audio_system.rs:113`). Total delay ≈ 295.6 ms of `f32`; at 4.29 GHz that is
  ~1.27×10⁹ samples ≈ **5.08 GiB** → allocation failure aborts the process (uncatchable).
  At 192 kHz it is 0.22 MiB, so a clamp (e.g. rate ≤ 768 kHz) or a fallible constructor
  costs nothing. Rate 0 is already safe (`max(1)`).
- **[ANALYTICAL, Low] ID exhaustion.** `next_sound_id/voice_id/zone_id += 1`
  (`:151`, `:247`, `:550`) panic on overflow in debug and wrap/reuse IDs in release
  (a wrapped sound id silently overwrites a `HashMap` entry; wrapped voice ids break the
  stealing tie-break's uniqueness). Practically unreachable, but `wrapping_add` plus an
  exhaustion check (or skipping 0/id-reuse guards) is one line each. The same pattern
  exists in `ScriptManager::next_fiber_id` (`script.rs:198`, `:231`).
- **[Low] Unbounded registries.** `register_sound` (sounds map), `add_reverb_zone`
  (`Vec` push, `:553`), and `ScriptManager::spawn_*` (fibers vec) have no caps.
  `blend_reverb_send` is O(zones) once per mix buffer (`:720`), so a hostile/buggy level
  with 10⁶ zones costs ~10⁸ iterations/sec. Caps or a spatial index if level data is
  untrusted; at minimum document that these are host-trusted unbounded collections.
- **[Low, design] Occlusion NaN fails open.** `occlusion_effect(NaN, …) == (1.0, 20000)`
  (clear voice) is enshrined by test (`mixer.rs:255-259`). A physics glitch producing NaN
  occlusion makes a blocked voice fully loud/bright; consider failing closed `(floor, min_cutoff)`
  or at least documenting the choice where `set_sound_occlusion` is called from gameplay.
  Related inconsistency: `max_attenuation=NaN → 0` (fail-closed gain) but
  `min_cutoff_hz=NaN → 20000` (fail-open brightness) in the same call (`:41-50`).
  Also `audibility` uses only the gain half of occlusion (`:289`); a voice darkened to
  20 Hz cutoff but gain 1.0 is scored as fully audible for stealing.
- **[Low, design] Zone send is quadratic and globally discontinuous.** Sound is scaled by
  `send` going in *and* by `wet*send` coming out (`reverb.rs:90-93`, documented), so the
  effective zone crossfade is `send²` — perceived fades are much faster than the zone
  weights suggest. And `reverb_send_at` returns 1.0 with *no* zones but 0.0 when a single
  far-away zone exists (`:575-582`, verified) — adding one distant zone mutes reverb
  everywhere else. Both are documented/intended per tests; flagging as API traps for
  gameplay authors. Consider a builder flag for the empty-list behaviour.
- **[Low] `set_sound_occlusion_params` stores raw params** (`:417-423`); safe today only
  because `occlusion_effect` re-sanitises on every use. Sanitise at the setter too, so the
  stored `Voice` fields are never garbage (other code may read them later).

---

## Checked and OK (negative results)

VM (`script.rs`):
- Decode: every operand goes through `read_operand` (`checked_add` + `.get()`); truncated
  instructions, bad opcodes, `pc = usize::MAX`, and empty code all return typed errors —
  no panic (verified `decode(&[0x60], usize::MAX) == EndOfCode`).
- Jump *range* validation uses `i64` math, no overflow; stack limit enforced on every push
  path incl. native returns (`:1452`), `pop_two` underflow-checked, `with_max_stack(0)`
  clamped to 1.
- Integer arithmetic uses `wrapping_*` including div (`MIN/-1` safe in debug); float
  division by ±0.0 is a typed error.
- Locals/globals/strings/natives all indexed via `.get/.get_mut`; `CallNative` checks
  declared arity, registry arity, unknown index, and stack depth before `split_off`
  (which therefore cannot underflow). No reachable panic from bytecode alone was found —
  the only panics near the VM are the builder `expect`s (host tooling, noted above).
- Container parser: huge counts truncate fast with no `with_capacity` pre-allocation;
  per-field lengths are bounds-checked before any copy (see trailing-bytes note).

Audio:
- `occlusion_effect` finite-input mapping is monotone, floors/clamps correct, geometric
  cutoff sweep cannot NaN for clamped inputs (powf argument in `[0.001, 1]`).
- Stealing is deterministic for equal inputs: `total_cmp` on score, then priority, then
  voice id (`:309-318`) — a total order, no hash-iteration dependence (the audibility
  `HashMap` is only ever looked up by key). Existing tests for oldest-wins and
  priority-protection pass.
- `voice_audibility` screens non-finite scores to 0 (`:291-295`), so NaN volumes steal
  first rather than crashing the comparison.
- `Sound::sample_at` is bounds-safe (`.get().unwrap_or(0)`, channel clamped);
  `frame*channels+1` in the mixer is provably `< out.len()` for channels ≥ 2;
  comb/allpass buffers are ≥1 sample so `% len` cannot divide by zero;
  `cursor as usize` saturates for NaN/huge cursors and the loop guards `cursor < frames`
  before indexing (the NaN-cursor failure mode is AU-1/AU-4's freeze, not an OOB panic).
- Reverb stability for finite inputs is sound (feedback 0.84/damping, wet clamped,
  verified bounded over 10 s of noise by the existing test).

## Reproduction

Scratch harness (not part of the repo): `%TEMP%\opencode\qa-vm-audio-scratch`
(`cargo run` against path dependencies on `ow-gameplay`/`ow-audio`/`ow-math`).
Key outputs quoted inline above: VM-1 slice counts (1024/2048/3072/4005),
VM-2 Err→Ok skip transitions, VM-3 `encoded_len()=9 actual=5`, AU-1 960/960 NaN buffers,
AU-2 first-NaN at sample 1424, AU-3 `voice_ids [0]→[1]`, AU-5 2.0@−343 → 0.5@−344.
