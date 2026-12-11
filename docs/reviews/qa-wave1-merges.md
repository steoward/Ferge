# QA review — wave-1 merges (daf1667, a8baa9b, 9702a27)

Read-only review of three commits on `main`. Production code was not modified;
this report is the only file written.

- Reviewed: `daf1667` (YCD clip-name error split),
  `a8baa9b` (math contract tests), `9702a27` (ped layer-fade hold).
- HEAD at review time: `ca0e581` (one commit on top of `9702a27`, touching only
  `crates/animation`, out of scope; it does not touch any file reviewed here,
  so line numbers below are HEAD line numbers).
- Method: `git show <hash>` for every hunk, `git show <hash>^:<path>` for
  parent behaviour, workspace-wide grep for `YcdError::` match sites, and a
  frame-by-frame trace of the fade state machine.

## Summary

| Severity | Count |
| --- | --- |
| High | 0 |
| Medium | 2 |
| Low | 3 |

No High findings. The two Mediums are a public-API reachability defect in the
YCD change (F1) and a math test that does not exercise the branch it claims
to pin (F2). The Low findings are test-quality issues (F3–F5).

## Findings

### F1 — Medium — `BadClipNameEncoding` is unreachable through the public YCD API

- Where: `crates/asset/src/ycd.rs:283-291` (error discarded),
  `crates/asset/src/ycd.rs:706-716` (new variant produced),
  `crates/asset/src/ycd.rs:701-705` (doc claims the faults "stay
  distinguishable during corrupted-image triage").
- Evidence: `read_clip_name` now correctly maps a terminated-but-invalid-UTF-8
  name to `BadClipNameEncoding` (line 716) and a missing terminator to
  `BadClipName` (line 713). But the only production caller,
  `parse_clip`, is invoked from `YcdDictionary::parse` as
  `parse_clip(image, entry.target).ok().map(...)` (line 284): **every**
  `parse_clip` error — encoding, missing NUL, bad pointer — is discarded, the
  candidate is skipped as a "phantom scan hit" (lines 288-291), and the
  dictionary then fails at the count gate with
  `ClipCountMismatch { recovered: 0, .. }` (line 311). Concrete failing
  input: the synthetic image from the new tests (name byte `0xFF` + NUL,
  `crates/asset/src/ycd.rs:1407-1414`) fed to the public
  `YcdDictionary::parse` / `from_rpf_path` returns `ClipCountMismatch`, not
  `BadClipNameEncoding`. The new variant is observable only from the private
  `parse_clip` in unit tests, so the stated triage benefit does not exist at
  the API boundary. Parsing still fails safe (no bad dictionary is accepted),
  hence Medium, not High.
- Minimal fix: keep the phantom-tolerance, but record the first `parse_clip`
  error for a vftable-matching candidate and, when the final clip count
  cannot resolve (`resolve_clip_count` at line 311), return that recorded
  error instead of `ClipCountMismatch`. Alternatively, retract the doc claim
  at lines 701-705 — but then the public variant is dead surface and should
  not ship.

### F2 — Medium — math `w == 0` test subcase never reaches `w == 0` (tautological)

- Where: `crates/math/src/mat.rs:597-601` (test),
  `crates/math/src/mat.rs:12-21` (`IDENTITY`, `m[15] = 1.0` at line 18),
  `crates/math/src/mat.rs:242-252` (`transform_point` branch at line 248).
- Evidence: the subcase sets only `m[11] = 1.0` on `Mat4::IDENTITY` and
  claims "w = z" (line 599). `IDENTITY` leaves `m[15] = 1.0`, so actually
  `w = z + 1`; with the test point `(1.0, 2.0, 0.0)`, `w == 1.0` and the
  *divide-by-one* path is taken, not the `w == 0` path. The expected result
  `(1, 2, 0)` is what both the `w == 1` branch and an always-divide
  implementation produce, so this subcase passes even if the documented
  `w == 0` undivided-return contract (`crates/math/src/mat.rs:238-239`) is
  deleted. It also passes on the parent code (the whole commit is test-only),
  so it pins nothing about `w == 0`.
- Minimal fix: clear `m[15]` in the test matrix (`on_camera_plane.m[15] = 0.0;`)
  so `w = z` really holds, or use point `(1.0, 2.0, -1.0)` against the
  current matrix and expect the undivided `(1, 2, -1)`.

### F3 — Low — fade test's "resumes" assertion passes even if the fade stalls

- Where: `prologue/src/skinned.rs:3347-3365`.
- Evidence: after the hold frame the test asserts only
  `next <= flipped + 1.0e-6`. Equality (`next == flipped`, i.e. no progress
  at all on the following frame) satisfies this, contradicting the comment
  "The fade then resumes toward the aim state". A regression that re-held the
  pose for a second frame, or never advanced `fade_progress`, would pass.
  The test also never asserts the fade *completes* at the aim pose.
- Minimal fix: assert strict movement with margin, e.g.
  `next < flipped - 1.0e-3`, and step until progress reaches 1, asserting the
  pose equals the aim state's sampled pose.

### F4 — Low — new unit-normal tests silently vanish in release builds

- Where: `crates/math/src/vec.rs:571-586` (`#[cfg(debug_assertions)]` on both
  tests), impl asserts at `crates/math/src/vec.rs:147-150` and `:211-214`,
  `Cargo.toml:27-30` (`[profile.release]` does not enable debug assertions).
- Evidence: verified locally — `cargo test -p ow-math --release --lib -- --list`
  lists `mat::tests::transform_point_divides_only_for_projective_matrices`
  but **no** `*_debug_asserts_unit_normal` tests. In a release test run the
  coverage disappears with no failure and no warning; the tests only ever run
  in the dev profile. (Same pre-existing pattern as the `refract` tests at
  `crates/math/src/vec.rs:560-569`; this commit extends it.)
- Minimal fix: run the release job with
  `--config profile.release.debug-assertions=true` for `ow-math`, or add an
  always-compiled test that at least documents/asserts the cfg state so the
  absence is loud in release.

### F5 — Low — duplicated characterization tests; one name overclaims what it checks

- Where:
  - `crates/asset/src/ycd.rs:1394-1423` (`clip_name_faults_map_to_distinct_error_variants`)
    repeats, byte-for-byte in setup, the pre-existing
    `rejects_clip_name_that_is_not_utf8` (`:1309-1320`) and
    `rejects_overlong_clip_name` (`:1322-1330`, cf. `:1416-1422`).
  - `crates/asset/src/ycd.rs:1725-1739`
    (`rpf_open_validates_toc_claims_before_allocating`) duplicates the
    pre-existing, better-placed test in `crates/asset/src/rpf.rs:1326-1341`
    (same 10M-entry claim through the same public entry point, minus the
    `u32::MAX` case), and lives in the wrong module's test suite. Its name
    also overclaims: it asserts only the `InvalidTOC` variant, so it cannot
    detect a regression that allocated the ~160 MiB TOC before validating
    (the validation-before-allocation *code* at
    `crates/asset/src/rpf.rs:317-330` is correct; the test just doesn't prove
    the ordering in its name).
  - `crates/asset/src/ycd.rs:1524` re-asserts
    `expected_frame_count(1e30) == None`, already asserted at `:1493`.
- Evidence: all duplicated assertions exercise identical inputs through
  identical paths; they add runtime and a second place to update, no new
  coverage. (The genuinely new boundary coverage in this commit —
  exact-cap name at `:1496-1513`, stale index at `:1527-1538` — is fine and
  should stay.)
- Minimal fix: delete the duplicated subcases (keep the distinct-pointer
  subcase of `clip_name_faults_map...` by folding it into the existing
  tests), delete `rpf_open_validates_toc_claims_before_allocating` from
  `ycd.rs` (the `rpf.rs` original already covers it, including `u32::MAX`),
  and drop the duplicate `expected_frame_count(1e30)` assert.

## Do the new tests fail on the old code? (per-commit audit)

Determined from the diffs: a commit whose non-test hunks don't touch a code
path cannot make a test on that path fail on its parent.

### daf1667 (ycd.rs only: enum + Display + one `map_err` + tests)

| New/changed test | Fails on parent `daf1667^`? |
| --- | --- |
| `rejects_clip_name_that_is_not_utf8` (now expects `BadClipNameEncoding`, `:1310-1320`) | **Yes** — parent returned `BadClipName` (and the new variant doesn't compile against parent). Genuine regression test for the change, but see F1 (private path only). |
| `clip_name_faults_map_to_distinct_error_variants` (`:1394-1423`) | Partially — encoding subcase yes; unresolvable-pointer and overlong subcases pass on parent (same `resolve_system`/window code). Duplicates existing tests (F5). |
| `rejects_name_pointer_with_nonzero_high_bits` (`:1357-1364`) | No — `resolve_system` high-bits check (`:878-881`) unchanged by this commit. Characterization pin. |
| `hash_entry_pointer_with_nonzero_high_bits_is_not_accepted` (`:1366-1380`) | No — scan check `pointer >> 32 != 0` (`:596`) unchanged. Pin. |
| `clip_name_length_cap_is_exact` (`:1496-1513`) | No — window construction (`:709`) unchanged; passes on parent. Valuable boundary pin (exactly 1024 accepted, 1025 rejected). |
| `rejects_huge_duration_with_a_typed_malformed_error` (`:1515-1525`) | No — `expected_frame_count` → `None` → `Malformed` path (`:664-666`) unchanged. Pin; second assert duplicates `:1493` (F5). |
| `clip_by_hash_tolerates_a_stale_private_index` (`:1527-1538`) | No — `.get(index)` lookup (`:346`) unchanged. Pin. |
| `rpf_open_validates_toc_claims_before_allocating` (`:1725-1739`) | No — `rpf.rs` untouched by this commit. Duplicate pin (F5). |

### a8baa9b (test-only: mat.rs +19, vec.rs +17, no impl hunks)

| New test | Fails on parent `a8baa9b^`? |
| --- | --- |
| `transform_point_divides_only_for_projective_matrices` (`mat.rs:585-602`) | No — `transform_point` is byte-identical in parent. The projective subcase is **not** tautological: the guard `via_vec4.w != 1.0 && via_vec4.w != 0.0` (`:594`, actual `w = -3` for the chosen perspective/point) ensures the divide branch is exercised, and removing the divide breaks the `:595` assertion by a wide margin. The `w == 0` subcase **is** ineffective (F2). |
| `reflect_debug_asserts_unit_normal` / `project_on_plane_debug_asserts_unit_normal` (`vec.rs:571-586`) | No — the `debug_assert!`s already existed in parent (`vec.rs:147-150`, `:211-214`). Mutation-effective in dev profile (delete the assert → `should_panic` fails), absent in release (F4). |

### 9702a27 (skinned.rs: impl + test)

`interrupted_fade_does_not_step_toward_the_abandoned_state`
(`prologue/src/skinned.rs:3268-3366`) **does fail on the parent**: the parent
switch frame blended `cross_fade(last_shown, source_pose, dt/fade)` with
progress `1/60 / 0.12 ≈ 0.139` toward the fire pose (x ≈ 0.20 vs held
x ≈ 0.15, a ≈ 0.006 step, well over the test's `1.0e-6` tolerance), while
the new code returns the held pose exactly. This is a genuine regression
test; only its second assertion is weak (F3).

## Fade-hold analysis: can it stall forever or skip the target pose?

Traced `advance_layer` (`prologue/src/skinned.rs:1681-1772`) frame by frame.
**No permanent stall and no skipped target pose in reachable production
sequences:**

- An honored switch stores `fade_from = last_pose` and resets
  `fade_progress = 0` (`:1731-1736`), then the new branch holds that pose for
  the switch frame (`:1748-1755`). The machine returns the just-left state's
  pose on a switch frame (`crates/animation/src/state_machine.rs:520-526`),
  so holding instead of blending toward it is the correct anti-step.
- Honored switches cannot repeat on consecutive frames: the dwell guard
  (`:1698`) compares against `playback.time` *before* the update, and a
  switch resets it to `0.0` (`:1733`). The next frame's candidate switch is
  therefore necessarily suppressed (`switched = false`), which takes the
  else-branch and **advances** `fade_progress` by `dt / fade_duration`
  (`:1757-1758`) toward the current target state's pose. With `dt > 0` the
  fade always advances between honored switches; the only frozen case is a
  caller passing `dt = 0` sustainedly, which freezes time by definition
  (pre-existing semantics, not introduced here). `PedAnimator::update`
  clamps `dt` to `0.1` (`:1441-1446`) but that doesn't matter: even
  `dt = 0.1 > MIN_STATE_DWELL = 0.08` (`:1186-1193`) cannot produce
  back-to-back honored switches, because the guard reads the pre-update
  clock.
- Target reached: after the one hold frame, progress increments each frame
  and reaches `1.0` after `ceil(fade_duration / dt)` progress frames, where
  `cross_fade(from, pose, 1.0)` returns that frame's pose from the target
  state (entered fresh each frame at `:1692`, clock accumulated from 0 at
  `:1733`/`:1738`, loop-wrapped at `:1741-1743`). Effective fade time is
  therefore `fade_duration + 1 frame` — a small, intentional-looking delay,
  not a skip.
- The `fade_from = None` corner (hold branch skipped because
  `last_pose` was `None` at `:1735`) is unreachable in production: an honored
  switch requires `playback.time >= 0.08`, which requires at least one prior
  `advance_layer` call, and every call unconditionally sets
  `last_pose = Some(pose)` (`:1765`).

## Verified sound (checked, no defect)

- **New variant handled everywhere it is matched in-workspace.** Workspace
  grep for `YcdError::` finds match sites only in `crates/asset/src/ycd.rs`:
  the exhaustive `Display` match now handles `BadClipNameEncoding`
  (`:508-511`, compiler-enforced, no wildcard), and `Error::source()`
  (`:553-560`) falls through `_ => None`, correct for a leaf variant. The
  sole external consumer, `src/main.rs:1097-1099`, uses a non-exhaustive
  `let Ok(..) else { continue }`, so it compiles and behaves unchanged.
  (Adding a variant to a public, non-`#[non_exhaustive]` enum is a breaking
  change for *external* exhaustive matches; within this workspace there are
  none, and such a break surfaces as a compile error, not silent misbehaviour.)
- **Cap semantics correct:** window is `MAX_CLIP_NAME_LEN + 1` bytes
  (`:709`), so a 1024-byte name + NUL is accepted and 1025 bytes is
  `BadClipName`; a 1024-byte invalid-UTF-8 name + NUL correctly maps to the
  new encoding variant.
- **Math projective subcase is a real pin** (see audit table): cross-checks
  two independent code paths (`Mat4 * Vec4` loop vs `transform_point`) under
  a guard that the divide branch actually ran.
- **`reflect`/`project_on_plane` tests are mutation-effective in dev**: the
  `2.0×` normal gives `length_squared = 4`, far outside the `1e-3` tolerance,
  and the expected panic substrings match the assert messages.

## Test runs

Run on the current (dirty, see below) tree at HEAD `ca0e581`. All targeted
suites pass; exit-code noise in the harness came from PowerShell treating
cargo's stderr as errors — the `test result: ok` lines are the evidence.

| Command | Result |
| --- | --- |
| `cargo test -p ow-asset --lib ycd::` | **46 passed, 0 failed** (247 filtered out) |
| `cargo test -p ow-math` | **57 passed, 0 failed** (lib) + 0 doc-tests |
| `cargo test -p ferge-prologue --lib skinned::` | **33 passed, 0 failed** (349 filtered out), incl. `interrupted_fade_does_not_step_toward_the_abandoned_state` |
| `cargo test -p ow-math --release --lib -- --list` (extra, for F4) | `transform_point_divides...` listed; **no** `*_debug_asserts_unit_normal` tests listed |

No workspace-wide build was run, per instructions.

## External / unrelated failures and caveats

- **No test failures attributable to unrelated files.** The working tree was
  dirty at review time with modifications outside these commits (e.g.
  `crates/asset/src/ptfx.rs`, `crates/asset/src/rage.rs`,
  `prologue/src/camera.rs`, `crates/net/*`, `crates/physics/*`,
  `crates/render/src/rasterizer.rs`, `docs/agent-dispatch.md`, plus many
  untracked files). The three targeted suites above still pass on that tree.
  One external warning appeared during the prologue build: unused doc comment
  at `prologue/src/camera.rs:1563` (in a dirty file, unrelated to these
  commits). The four files under review (`ycd.rs`, `mat.rs`, `vec.rs`,
  `skinned.rs`) were clean (`git status`/`git diff` empty) throughout.
