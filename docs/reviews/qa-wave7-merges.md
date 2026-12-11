# QA wave 7 — merges review (`45e3984..2209574`)

Read-only review at HEAD `2209574`. Scope: every source commit in
`git log --oneline 45e3984..HEAD`, examined with `git show <hash>`:

| Commit | Subject | Verdict |
|---|---|---|
| `88d23a7` | test(render): cascade/copy uniform audit | F3, F8 |
| `fb1a2f1` | test(prologue): GroundProbe / driver / mission seams | no finding (see §5) |
| `8b31fe9` | fix(prologue-input): pad/rumble/sensitivity sanitising, menu re-arm | F4 |
| `a7fba75` | fix(prologue): CLI bounds, smoke validation, export pins | F5 (CLI part), F6 |
| `7e61973` | fix(prologue-app): look split + zero frame budget | F4b/F5b look wording, F9 |
| `2209574` | fix(asset): buffer 0 vs BIN chunk | F1, F2 |
| `3d704ea` | docs archive | skipped (docs-only, per task) |

## Counts

| Severity | Count |
|---|---|
| Critical | 0 |
| High | 0 |
| Medium | 3 |
| Low | 6 |
| **Total** | **9** |

Top 3: **F1** loader validator still accepts views past the real BIN when
`byteLength` overstates it; **F2** the Mixamo fix ships no tracked regression
fixture (asset tests skip silently without the gitignored assets); **F3**
cascade uniform audit validates a hybrid program, not the shipped variant.

No memory-unsafe read was found in the loader change, and the 4-step look
split is exact for both mouse and stick (deep dives below).

---

## 1. Deep dive — loader BIN bound (`2209574`, `crates/asset/src/loader.rs`)

### 1a. Can a hostile file make an accessor read past the real BIN bytes?

**No (newly).** The loosened bound is `max(declared, binary_len)`
(`loader.rs:485-489`), and `binary_len` is real: for GLB it is
`bin_payload(..).to_vec()` (`loader.rs:77`), whose slice is bounded by
`read_glb_chunks` (`payload_end <= declared_len == bytes.len()`, `glb.rs:154-167`)
and `bytes.get(..)` (`glb.rs:235-236`). For `load_gltf_from_bytes` it is the
caller-supplied `Vec` stored verbatim as `LoadedModel.binary`
(`loader.rs:89-90`). Reads go through `buffer.get(start..end)`
(`loader.rs:600-605`), so even a validation-passing over-long view returns
`None`, never an out-of-bounds read.

**The accessor-vs-bufferView check still holds** and was not loosened:
`end > view.byte_length` at `loader.rs:528` is unchanged. Verified both by
the existing unit test (`rejects_an_accessor_larger_than_its_buffer_view`,
passes) and by the external probe below (case D).

Probe (temporary crate outside the repo, path-depends on `ow-asset`;
`load_gltf_from_bytes` unless noted):

| Case | Input | Result |
|---|---|---|
| A Mixamo-like | declared 4, BIN 8 B, view `4..8`, accessor 4×u8 | OK, `accessor_bytes = [5,6,7,8]` — the intended fix works |
| B declared > BIN | declared 1000, BIN 8 B, view `900..1000` | **OK (accepted)**, `accessor_bytes = None` |
| C view beyond both | declared 4, BIN 8 B, view `0..9` | ERR `bufferViews … exceeds … available length 8 (declared 4)` |
| D accessor beyond view, within BIN | view len 4, accessor offset 4 len 1, BIN 8 B | ERR `accessors … exceeds the bufferView's byteLength 4` |
| E buffer 0 with `uri` | declared 4 + `"uri":"x.bin"`, BIN 8 B, view len 8 | ERR against declared 4 — URI guard works |
| F empty BIN | declared 1000, binary empty, view `0..100` | **OK (accepted)**, `accessor_bytes = None` |

### 1b. Mixamo assets

Present locally under `game/assets/animations/` (gitignored:
`git check-ignore` → `.gitignore:9:game/assets/`): `brad_snow_march.glb`,
`guard_hostage_reaction.glb`, `michael_snow_sprint.glb`,
`michael_walk_mixamo.glb`, `trevor_combat_advance.glb`,
`trooper_shoot_stance.glb` (2,013,744 B each).
`cargo test -p ferge-prologue --lib skinned::` → **33 passed, 0 failed**,
including `mixamo_clip_retargets_onto_the_gta_skeleton`,
`skinned_glb_recovers_skeleton_skin_and_clip` and
`gta_ped_mesh_renders_with_retargeted_mixamo_clips` — these actively load the
files (not early-return) when present. The Mixamo rejection is fixed.

---

## 2. Deep dive — look-split arithmetic (`7e61973`)

Wiring: paced branch samples once with `look_steps = timing.steps`
(`prologue/src/app.rs:352`), merge uses `FIXED_DT * look_steps.max(1)`
(`app.rs:638`, `prologue/src/input.rs:103-105`), then
`fixed_step_input` divides the combined mouse+stick delta evenly
(`app.rs:1421-1432`). Mouse is per-presented-frame, stick is a per-step
velocity pre-scaled by N — so after the split each step gets
`mouse_frame/N + stick_velocity·FIXED_DT`. Correct in real arithmetic.

Bit-exactness (f32, simulated; 200k random deltas, sequential per-step sum):

| Steps | Mouse share | Split sum == frame delta | Stick per-step == 1-step value |
|---|---|---|---|
| 2 | 0.5 (exact) | 200,000/200,000 exact | 100,000/100,000 exact |
| 4 | 0.25 (exact) | **200,000/200,000 exact** | **100,000/100,000 exact** |
| 3 | 1/3 (inexact) | 65,318/200,000 differ, ≤ 6e-8 rad | differs ≤ 1 ulp in ~73% of cases |
| 5 | 0.2 (inexact) | 44,602/200,000 differ, ≤ 6e-8 rad | differs in ~25% of cases |

Power-of-two step counts commute exactly with f32 rounding (barring
subnormal/overflow), so **4 steps sum exactly for both mouse and stick** —
answered yes for the probed case, which is also the only count the new test
covers (`app.rs:1736`, tolerance 1e-6). Steps 3 and 5 (pacer max is 5,
`crates/platform/src/pacing.rs:145`) are off by ≤1 ulp — physically
irrelevant (<1e-7 rad), but the doc claim "sum back to exactly"
(`app.rs:1418`) is not bit-true there. See F5.

Caveats checked and clear: pitch clamp in `apply_look` is monotone, so
splitting a same-sign delta clamps to the same endpoint
(`prologue/src/camera.rs:780`); yaw `rem_euclid` per step is associative up
to rounding; `mouse_dx` is correctly not split (only `present` consumes it,
`app.rs:551`); `steps == 0` never reaches `sample_player_input` in the paced
branch (`app.rs:351` guard), and the non-paced branch passes 1 (`app.rs:368`).

Zero budget: check moved to loop top (`app.rs:338`), final screenshot gated
on `frames > 0` (`app.rs:392`) — `--frames 0` runs zero simulation iterations
and writes no screenshot, as documented (splash caveat F9).

---

## 3. Findings

### F1 — Medium — loader still accepts bufferViews past the real BIN when declared length overstates it
- **Where:** `crates/asset/src/loader.rs:480-489` (comment + `available`),
  contradicting the function contract at `loader.rs:451-455`.
- **Evidence:** probe cases B and F above: declared 1000, BIN 8 B (or empty),
  view `900..1000` / `0..100` → `load_gltf_from_bytes` returns `Ok`.
  `available = byte_length.max(binary_len)` can exceed the bytes that exist,
  so the comment "Validate against what exists, never more" is false in this
  direction. This direction pre-dates `2209574` (declared-only bound), but
  the commit touched exactly this line and restated the invariant wrongly.
  No OOB read results (`accessor_bytes` uses `.get`, returns `None`), so the
  failure mode is a parse-time acceptance that defers to a generic
  "cannot read POSITION" at use sites (`prologue/src/skinned.rs:240`) instead
  of a typed `LoadError` — the validator's stated purpose.
- **Minimal fix:** for uri-less buffer 0 with a present BIN, bound by
  `binary_len` (the slice actually served): e.g.
  `if view.buffer == 0 && buffer.uri.is_none() && binary_len > 0 { binary_len } else { buffer.byte_length }`.
  Keep the `binary_len == 0` fallback only if JSON-only metadata loading with
  empty binary is a supported flow; otherwise bound by `binary_len` outright.

### F2 — Medium — no tracked regression fixture for the short-declared-BIN fix
- **Where:** `2209574` touches only `crates/asset/src/loader.rs` validation
  (15 insertions, no test); `crates/asset/src/loader.rs:790-883` has no
  declared < binary case; Mixamo coverage lives in
  `prologue/src/skinned.rs:2207-2208,2574,2652`, which **early-return when
  the asset is absent**, and the assets are gitignored (`.gitignore:9`).
- **Evidence:** on a clean clone the skinned tests above pass vacuously, so
  reverting F1's line (or the whole fix) breaks nothing tracked. The
  ROADMAP item that motivated the fix explicitly asked for a
  short-declared-length regression fixture.
- **Minimal fix:** one unit test next to
  `rejects_a_buffer_view_larger_than_its_buffer` (`loader.rs:804`): declared
  `byteLength: 4`, binary 8 bytes, view `byteOffset:4, byteLength:4`,
  accessor reading it; assert `Ok` and `accessor_bytes(0) == Some(&[5,6,7,8])`
  (probe case A). Also assert the F1 case (declared 1000, BIN 8, view
  `900..1000`) once F1 is fixed.

### F3 — Medium — cascade audit validates a hybrid program, not the shipped variant
- **Where:** `crates/render/src/shader.rs:2005-2093`, esp. the reconstruction
  at `:2032-2039`; claim at `:1997-2003` ("a typo on either side fails this
  test"). Production generator: `crates/render/src/gpu_deferred.rs:600-659`.
- **Evidence:** the test only applies the first of the generator's three
  replacements (insert declarations after `u_shadow_map`). It does **not**
  apply `replace(SINGLE_SHADOW_FACTOR, &shadow_factor)` (`gpu_deferred.rs:654`)
  nor the call-site replace (`:655-657`), and it extracts only lines
  containing `uniform ` — so `cascade_layer` (`:611-622`) and the cascade
  `shadow_factor` body (`:627-646`) are absent from the validated source.
  A typo in a body usage (`u_cascade_splits[i]` `:617`,
  `u_cascade_light_vp[layer]` `:630`, `u_cascade_count` `:614/621`) passes
  this test; a failed call-site replace (which would make the 2-arg
  `shadow_factor` receive 1 arg in real GLSL) also passes. The shipped
  failure mode is silent: cascade program compile failure merely disables
  the cascade path (`gpu_deferred.rs:1370-1372`). Partial mitigation
  pre-dates the commit: `cascade_lighting_shader_is_valid_and_declares_its_uniforms`
  (`gpu_deferred.rs:4292-4346`) uses the real generator and substring-checks
  `u_cascade_shadow_map`/`u_cascade_view`/`u_cascade_texel`/`u_cascade_bias`
  usages and the `SINGLE_SHADOW_FACTOR` replacement — but not splits/light_vp
  body usages or the call site. Both tests pass (see §4).
- **Minimal fix:** make `cascade_lighting_fragment()` `pub(crate)` and audit
  its actual output against `GPU_LIGHTING_SET_UNIFORMS +
  GPU_CASCADE_LIGHTING_EXTRA_UNIFORMS`; keep the textual declaration
  extraction only as a cross-check that the generator still injects them.

### F4 — Low — `merge_gamepad` sanitises sticks/triggers but not `look_dt` or pre-poisoned look fields
- **Where:** `prologue/src/input.rs:69-116`, esp. `:103-105`.
- **Evidence:** external probe against the public API:
  `look_dt=NaN, rx=1` → `look_yaw=NaN, look_pitch=NaN`;
  `look_dt=inf, rx=0` → both NaN (`0 * inf`);
  `look_dt=-inf, rx=1` → `look_yaw=inf`;
  pre-set `out.look_yaw=NaN` with `rx=0` → stays NaN. A negative finite
  `look_dt` silently reverses stick look. Mitigating in-tree:
  `CameraRig::apply_look` ignores non-finite deltas and repairs poisoned
  yaw/pitch (`prologue/src/camera.rs:766-782`), and the sole in-tree caller
  passes `FIXED_DT * steps` (`app.rs:638`). Related residual: `set_sensitivity`
  (`input.rs:202-207`) accepts any finite magnitude (e.g. 1e38), after which
  `mdx * sens` can overflow to inf in `sample` (`input.rs:231-234`); settings
  loading clamps to 0.05..10 (`crates/platform/src/settings.rs:203`), so this
  is API-surface only.
- **Minimal fix:** at `merge_gamepad` entry, `let look_dt = if look_dt.is_finite() { look_dt.max(0.0) } else { 0.0 };`
  and reset non-finite `out.look_yaw/look_pitch` to 0.0 before adding.

### F5 — Low — "sum back to exactly" is bit-false for 3/5-step frames; test only covers 4
- **Where:** `prologue/src/app.rs:1413-1432` (doc `:1418`, share `:1428`);
  test `app.rs:1736-1775`.
- **Evidence:** §2 measurements: steps 3/5 differ from the frame delta by
  ≤6e-8 rad in 33%/22% of random f32 inputs (1/3 and 1/5 are inexact in
  binary). Impact is negligible, but the comment asserts exactness and the
  test pins only the (exact) power-of-two case with 1e-6 tolerance.
- **Minimal fix:** either soften the doc to "sum back to the frame delta
  (bit-exact for power-of-two step counts)" or compute the last step as the
  remainder (`total - sum_of_previous_shares`) if bit-exactness for all
  counts is wanted. Add a 3-step tolerance case.

### F6 — Low — CLI `=` forms accept empty path values; space form rejects missing/flag values
- **Where:** `prologue/src/main.rs:98-105` (`--assets=`, `--screenshot=`,
  `--shot-prefix=` take `v` verbatim, including `""`) vs `next_value`
  (`main.rs:121-130`, rejects missing and `--…` values). `next_value` also
  accepts single-dash values, so `--assets -h` sets the asset root to `-h`.
- **Evidence:** `--assets=` yields `Some(PathBuf::from(""))`, which
  `AssetRoots::resolve` then treats as a cwd-relative root instead of an
  error; `--screenshot=` yields an empty path that fails later at capture
  time (or writes nothing diagnosable). Dimension/frame `=` forms correctly
  reject empty via parse failure — paths are the inconsistent ones.
- **Minimal fix:** route `=` path values through a `parse_path_value(flag, v)`
  that rejects empty (and, for symmetry, values starting with `--` only in
  the space form, which `next_value` already handles).

### F7 — Low — smoke validation checks finiteness but not value ranges
- **Where:** `prologue/src/smoke.rs:53-70` (added by `a7fba75`).
- **Evidence:** `wall_seconds`, `elapsed`, `accuracy` are checked with
  `is_finite()` only. A hand-built `SmokeReport` (all fields pub,
  `smoke.rs:23-34`) with `accuracy = 99.0`, `elapsed = -5.0` or negative
  `wall_seconds` passes those checks (and `summary()` would print
  `acc=9900%`). The real flow derives stats internally in `observe`
  (`smoke.rs:586-594`), so this needs a rogue in-code caller, not hostile
  input — hence Low.
- **Minimal fix:** also require `wall_seconds >= 0.0`, `elapsed >= 0.0`,
  `0.0 <= accuracy <= 1.0` in `validate()`.

### F8 — Low — "lists every shipped program" test is tautological for additions
- **Where:** `crates/render/src/shader.rs:1970-1995`.
- **Evidence:** the expected list is a literal in the same test module as
  `gpu_deferred_programs()` (`shader.rs:1769-1815`). Removing an entry from
  the audit list fails the test (the stated historical bug), but **adding**
  a new `GlProgram::from_source*` call in `gpu_deferred.rs` (currently 10
  sites + the cascade site at `gpu_deferred.rs:2666`) without extending the
  audit does not — the test cannot see `gpu_deferred.rs` at all. The cascade
  program is likewise covered only by F3's separate test, not by enumeration.
- **Minimal fix:** derive the expected program set from `gpu_deferred.rs`
  source text (e.g. count/`_FRAGMENT` const names used in
  `from_source_with_attribs` calls) and compare against the audited names, or
  at minimum assert the count of `GlProgram::from_source` occurrences.

### F9 — Low — `--frames 0` doc overstates: splash still presents a frame
- **Where:** `prologue/src/app.rs:47-52` ("runs no frames at all") vs
  `app.rs:320-325` (splash draws the title card, `swap_buffers()`, sleeps
  700 ms — before the loop and before the budget check at `:338`).
- **Evidence:** `--frames 0 --splash` (non-smoke) still shows/sleeps the
  title card. The simulation/final-screenshot claims are correct; only the
  splash presentation contradicts "no frames at all".
- **Minimal fix:** skip the splash when `opts.frames == Some(0)`, or amend
  the doc to "runs no simulation frames (the splash card still shows)".

**Observation (not counted):** `MAX_WINDOW_DIM` bounds each dimension
(`prologue/src/main.rs:139-145`) but not the pixel product, so
16384×16384 is accepted by the CLI and relies on Win32/driver window
creation to reject or clamp (`app.rs:171`). This is a trusted local
operator input, not hostile data; noted for completeness only.

---

## 4. Verification log (targeted only; no workspace-wide build)

| Command | Result |
|---|---|
| `cargo test -p ferge-prologue --lib skinned::` | **33 passed** (real Mixamo assets present, §1b) |
| `cargo test -p ow-asset --lib loader::` | 8 passed |
| `cargo test -p ow-render --lib cascade_lighting` | 2 passed (incl. the F3 test) |
| `cargo test -p ow-render --lib gpu_deferred_audit` | 1 passed |
| `cargo test -p ferge-prologue --lib input::` | 13 passed |
| `cargo test -p ferge-prologue --lib app::tests::a_multi_step_frame_rotates_the_camera_once` | 1 passed |
| `cargo test -p ferge-prologue --lib loading_bindings_does_not_leak` (`8b31fe9` menu test) | 1 passed |
| `cargo test -p ferge-prologue --lib smoke::` | 7 passed |
| `cargo test -p ferge-prologue --bin ferge-prologue` | 8 passed |
| `cargo test -p ferge-prologue --test mission_tests` | 18 passed |
| `cargo test -p ferge-prologue --test level_tests ground_probe` | 1 passed |
| External loader probe (cases A–F, §1a) | outputs in table |
| External `merge_gamepad` probe (F4) | NaN/inf outputs in F4 |
| f32 look-split simulation (§2) | exact for 2/4 steps; ≤6e-8 rad for 3/5 |

## 5. Per-commit notes (areas checked, no finding)

- **`fb1a2f1` (integration tests):** `play()`/Harness now mirror the app
  order (`update` then `tick_script`, `app.rs:496-499`); the
  `step_without_script` counterfactual genuinely isolates the beat;
  `ground_probe` expectations match `Level::ground_height_with_step`
  (`prologue/src/level.rs:541-558`). One stale comment (says the `(x,z)`
  `ground_height` spelling is "retired", `level_tests.rs:319-320`) while the
  overload still exists (`level.rs:533-538`) — documentation only, not
  counted. All 18 mission tests + ground-probe pass.
- **`8b31fe9` menu re-arm:** `arm_edges_from_held` uses the *new* bindings
  against `prev.held` (`menu.rs:1441-1454`), applied after the new map is
  installed (`menu.rs:1354`) — correct direction; the new test passes.
  Rumble/sensitivity non-finite handling is sound in isolation (F4 covers
  the unsanitised neighbours).
- **`a7fba75` CLI/smoke:** dimension cap, flag-swallowing rejection, u64
  frame parsing, saturating screenshot fallback (`smoke.rs:569`) and
  `run_exit_code` truncation guard (`main.rs:56-58`) all behave as tested;
  `--width 0` → app default is honoured (`app.rs:168`).
- **`88d23a7` copy program:** `GPU_COPY_SET_UNIFORMS = ["u_source"]`
  (`shader.rs:1612`) matches `COPY_FRAGMENT` and the sole resolve at
  `gpu_deferred.rs:1617`; adding it to the audit list is correct.

## 6. External failures / labels

- **EXTERNAL (tree churn during review):** uncommitted changes by other
  owners appeared mid-review (`README.md`, `prologue/src/assets.rs`,
  `prologue/src/render.rs` modified; assorted untracked review files).
  Neither file is touched by the reviewed range. One external probe compile
  transiently failed against a half-edited `assets.rs`; re-running after the
  edit settled passed (probe outputs above), and in-tree targeted tests
  recompiled and passed afterwards. Findings cite HEAD `2209574` content.
- **Tooling artifact (not a test failure):** PowerShell `Select-Object`
  pipelines reported shell exit code 1 (`NativeCommandError` on cargo's
  stderr) while the cargo output itself read `test result: ok`. All pass
  counts above are from the cargo output lines.
- No other external failures: every targeted filter named in §4 passed.
