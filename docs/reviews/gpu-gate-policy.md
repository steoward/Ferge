# GPU/desktop `#[ignore]` policy record (W26-06)

- **HEAD:** `114df66` (`git rev-parse --short HEAD`).
- **Date:** 2026-12-19.
- **Desktop checked:** `Radeon RX 580 Series`, driver `31.0.21924.61`
  (`Get-CimInstance Win32_VideoController`) - the same GPU and driver as
  `docs/reviews/wave-25-gpu-gate.md:5`.
- **This is a record, not a gate.** No test was run for this package; every
  result below is quoted from a committed record at an older HEAD. Nothing here
  proves a test passes at `114df66`.

## 1. Enumeration

Command:

```text
git grep -n '#\[ignore' HEAD -- '*.rs'
```

**19 hits = 17 `#[ignore]` attributes + 2 doc-comment prose hits.** By file
(attributes): `crates/render/src/gpu_deferred.rs` 11,
`prologue/src/render.rs` 2, `prologue/tests/smoke_render.rs` 2,
`src/bin/benchmark.rs` 1, `crates/render/src/rasterizer.rs` 1.

The two prose hits are comments, not attributes:

- `crates/shader/tests/pipeline.rs:7` - "there is no `#[ignore]` anywhere".
- `prologue/tests/smoke_render.rs:4` - "so it is `#[ignore]`d by default".

### Why the counts disagree

| source | count | evidence |
|---|---|---|
| `docs/reviews/wave-25-gpu-gate.md:14` | 16 attributes at `7437a73` | `git grep -c '#\[ignore' 7437a73 -- '*.rs'`: gpu_deferred 10, rasterizer 1, prologue render 2, smoke_render 3 (2 attributes + 1 prose), benchmark 1, pipeline.rs 1 (prose) |
| this record, `7195a6d` baseline and `114df66` | **17 attributes** | same command at HEAD: gpu_deferred 11, rasterizer 1, prologue render 2, smoke_render 3 (2 + prose), benchmark 1, pipeline.rs 1 (prose) |
| `docs/ROADMAP.md:550-552` | 18 attributes | a different sync; it does not match the grep at HEAD. ROADMAP is W26-07's file (cross-scope) |

The 16 -> 17 delta is `overlays_join_the_taa_history_instead_of_crawling`:
`c7c6739` introduced it (`git log -S`), and it is absent from
`git show 7437a73:crates/render/src/gpu_deferred.rs`.

## 2. The 17 attributes

Class: **G** = needs a GPU and a desktop session; **B** = GPU parity benchmark;
**C** = CPU performance benchmark (no GPU). The command ID (`R1`-`R5`) resolves
in §2.1. "Runnable here" means the Lead's desktop has what the test needs - see
§5; it does not mean the test was run.

| # | file:line | test | class / cmd | runnable here | last recorded result | in any gate |
|---|---|---|---|---|---|---|
| 1 | `crates/render/src/gpu_deferred.rs:8560` | `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant` | G / R1 | yes | passed at `7437a73` (`wave-25-gpu-gate.md:68-79`) | no |
| 2 | `crates/render/src/gpu_deferred.rs:8839` | `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` | G / R1 | yes | **FAILED** at `7437a73` (GL `0x501`, `:81-100`); passed at `9752b35` (`:527-557`) | no |
| 3 | `crates/render/src/gpu_deferred.rs:9060` | `gpu_deferred::tests::taa_resolves_jittered_frames` | G / R1 | yes | passed at `7437a73` (`:102-116`) | no |
| 4 | `crates/render/src/gpu_deferred.rs:9723` | `gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling` | G / R1 | yes | passed at `9752b35` (`:574-590`) - its only recorded run | no |
| 5 | `crates/render/src/gpu_deferred.rs:10002` | `gpu_deferred::tests::lighting_samples_the_point_shadow_cube` | G / R1 | yes | passed at `7437a73` (`:118-125`) | no |
| 6 | `crates/render/src/gpu_deferred.rs:10105` | `gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` | G / R1 | yes | passed at `7437a73` (`:127-135`) | no |
| 7 | `crates/render/src/gpu_deferred.rs:10502` | `gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range` | G / R1 | yes | passed at `7437a73` (`:137-146`) | no |
| 8 | `crates/render/src/gpu_deferred.rs:11165` | `gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin` | G / R1 | yes | passed at `7437a73` (`:148-155`) | no |
| 9 | `crates/render/src/gpu_deferred.rs:11356` | `gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output` | G / R1 | yes | passed at `7437a73` (`:157-164`) | no |
| 10 | `crates/render/src/gpu_deferred.rs:11433` | `gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw` | G / R1 | yes | passed at `7437a73` (`:166-173`) | no |
| 11 | `crates/render/src/gpu_deferred.rs:11458` | `gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity` | G / R1 | yes | passed at `7437a73` (`:175-182`) | no |
| 12 | `crates/render/src/rasterizer.rs:3494` | `rasterizer::tests::bench_rasterizer_640x480` | C / R5 | yes (release build; no GPU needed) | **not run** in any committed record (`wave-25-gpu-gate.md:449-454`) | no |
| 13 | `prologue/src/render.rs:6285` | `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | G / R2 | yes | **FAILED** at `7437a73` (GL `0x501`, `:186-206`); passed at `9752b35` (`:559-572`) | no |
| 14 | `prologue/src/render.rs:6443` | `render::tests::deferred_district_submits_one_instanced_draw_per_batch` | G / R2 | yes | passed at `7437a73` (`:208-215`) | no |
| 15 | `prologue/tests/smoke_render.rs:48` | `the_game_renders_a_frame_with_geometry_in_it` | G / R3 | yes | passed at `7437a73` (`:217-229`) | no |
| 16 | `prologue/tests/smoke_render.rs:118` | `the_full_mission_passes_in_the_real_binary` | G / R3 | yes | passed at `7437a73`, 723.75 s (`:217-229`) | no |
| 17 | `src/bin/benchmark.rs:4074` | `gpu_deferred_parity` | B / R4 | yes | passed at `7437a73`, 54.93 s (`:231-427`) | no |

The two `FAILED` rows are not parity regressions: the numbers were exact and the
failure was a GL-error drain caused by a two-argument `glGetUniformiv` shim,
fixed in `045150d`; both oracles then passed at `9752b35`
(`wave-25-gpu-gate.md:468-515,527-571`).

### 2.1 Exact commands

Each row's command is the template with `<test>` replaced by the full test path
in the table. One test at a time, so GPU contexts never overlap:

```text
R1  cargo test -p ow-render --lib -j 2 -- --ignored --nocapture --exact gpu_deferred::tests::<test>
R2  cargo test -p ferge-prologue --lib -j 2 -- --ignored --nocapture --exact render::tests::<test>
R3  cargo test -p ferge-prologue --test smoke_render -j 2 -- --ignored --nocapture
R4  cargo test -p ferge --bin benchmark -j 2 -- --ignored --nocapture --exact gpu_deferred_parity
R5  cargo test -p ow-render --lib --release -j 2 -- --ignored --nocapture --exact rasterizer::tests::bench_rasterizer_640x480
```

Rows 1-11 use R1, rows 13-14 use R2, rows 15-16 use R3, row 17 uses R4, row 12
uses R5. With `--exact`, libtest compares the full path: the bare test name
selects nothing (`wave-25-gpu-gate.md:529-547`).

## 3. Cross-check against `wave-25-gpu-gate.md`

That record was captured at `7437a73` (16 attributes), corrected at `045150d`,
and re-captured at `9752b35`. **Its line numbers are at an older HEAD**; the
record says so itself (`:515`). Mapping of its locations to the attributes at
`114df66`:

| `wave-25-gpu-gate.md` location | HEAD `114df66` |
|---|---|
| `gpu_deferred.rs:8511` | `:8560` |
| `:8790` | `:8839` |
| `:9011` | `:9060` |
| `:9651` | `:10002` |
| `:9754` | `:10105` |
| `:10151` | `:10502` |
| `:10814` | `:11165` |
| `:11005` | `:11356` |
| `:11082` | `:11433` |
| `:11107` | `:11458` |
| `rasterizer.rs:3494` | `:3494` (unchanged) |
| `prologue/src/render.rs:6189` | `:6285` |
| `:6347` | `:6443` |
| `smoke_render.rs:48` | `:48` (unchanged) |
| `:118` | `:118` (unchanged) |
| `benchmark.rs:4074` | `:4074` (unchanged) |
| `gpu_deferred.rs:9724` (overlay pin, re-capture `:574-590`; the fn line) | `:9723` (the attribute; fn at `:9724`) |

The record's table has 16 rows and no overlay pin; the re-capture ran it.
Everything else in the record (commands, results, the two repaired oracles)
still describes the same tests, only at older line numbers.

## 4. Gate status

**None of the 17 is in any gate.** There is no CI configuration in the tree at
HEAD (no `.github/` or other CI files: `git ls-tree -r --name-only HEAD` has no
match), and the only `--ignored` invocations in the tree are documentation:
`prologue/README.md:200,344`, `prologue/tests/smoke_render.rs:8` and
`src/bin/benchmark.rs:4072`. The workspace gate quoted in
`docs/ROADMAP.md:543-545` is `cargo test --workspace --no-fail-fast -j 2`, which
skips every `#[ignore]` test. A plain `cargo test` therefore never runs any row
above; they run only when a person passes `--ignored`.

## 5. Can the Lead run each one on this desktop?

All 17 are runnable in principle on this machine:

- The desktop has the same GPU and driver as the wave-25 record
  (RX 580 / `31.0.21924.61`), and that record shows 15 of the 16 GPU-context
  tests actually ran at `7437a73` and the 16th at `9752b35`. Rows 1-11, 13-17
  need that desktop session (Win32 + WGL); the rasterizer benchmark (row 12)
  needs only a release CPU build.
- Costs differ: `gpu_deferred_parity` took 54.93 s, the two smoke tests 723.75 s
  together (the mission test launches the binary with `--frames 3600` and its
  run took ~720 s), and the rest are sub-second to a few seconds each.
- Caveats: nothing has been re-run at `114df66`, so "can run" is not "passes
  now"; the smoke mission needs the real prologue binary and its assets; run one
  GPU test at a time.

## 6. Policy question (owner)

Restated from `docs/reviews/wave-25-merges.md:420-421` and
`docs/reviews/wave-26-triage.md` §4 item 14, `:479` (G20), **without a chosen
answer**:

> Are the ignored GPU tests part of "done" on the owner's desktop, and must
> their numbers be committed?

The sub-questions a policy has to answer:

1. Is a GPU run part of the definition of done for a wave, or is it an optional
   extra?
2. Must every `#[ignore]` test have a committed last result, and must it be
   re-recorded whenever HEAD moves (the current record is already several
   commits old)?
3. Is the record blocking (a gate) or advisory?
4. Which set is authoritative: the grep at HEAD (17), the ROADMAP anchor (18)
   or the last record (16)?
5. Are the two benchmark-class rows (GPU parity, CPU rasteriser) part of the
   same policy as the 15 correctness tests?

## 7. What this record does not prove

- It does not prove any of the 17 passes or fails at `114df66`; none was run.
- It does not re-derive the wave-25 numbers; they are quoted from the record.
- It does not change any test, threshold or `#[ignore]`.

## 8. Addendum 2026-12-20: re-enumeration at `99f44f0` and HEAD `41298f9` (W27-04)

§1-§7 above are the `114df66` snapshot and stay as written. This addendum
re-runs the same enumeration at `99f44f0` (the package's head) and again at the
current HEAD, `41298f9`; the two lists are identical, so every locator below is
a HEAD locator.

- **HEAD:** `41298f9` (`git rev-parse --short HEAD`).
- **Date:** 2026-12-20.
- **Command:** `git grep -n '#[ignore' HEAD -- '*.rs'`.
- **Result:** **22 hits = 20 `#[ignore]` attributes + 2 doc-comment prose
  hits.** By file (attributes): `crates/render/src/gpu_deferred.rs` 12,
  `prologue/src/render.rs` 3, `prologue/tests/smoke_render.rs` 2,
  `crates/physics/src/cloth.rs` 1, `crates/render/src/rasterizer.rs` 1,
  `src/bin/benchmark.rs` 1. The two prose hits are unchanged:
  `crates/shader/tests/pipeline.rs:7` and `prologue/tests/smoke_render.rs:4`.
- **No test was run for this package.** Every "last recorded result" below is
  quoted from a committed record at an older HEAD; none of the 20 is claimed
  to pass at `41298f9`.

### 8.1 The 20 attributes at `41298f9`

Row numbers 1-17 keep their §2 identity; 18-20 are the three added since.
Class and command IDs are the §2 definitions (`R6` is added in §8.4).
"Runnable here" repeats §5's desktop statement; it is not a result.

| # | file:line | test | class / cmd | runnable here | last recorded result | in any gate |
|---|---|---|---|---|---|---|
| 1 | `crates/render/src/gpu_deferred.rs:9707` | `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant` | G / R1 | yes | passed at `7437a73` (`wave-25-gpu-gate.md:68-79`) | no |
| 2 | `crates/render/src/gpu_deferred.rs:9986` | `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` | G / R1 | yes | **FAILED** at `7437a73` (GL `0x501`, `:81-100`); passed at `9752b35` (`:527-557`) | no |
| 3 | `crates/render/src/gpu_deferred.rs:10207` | `gpu_deferred::tests::taa_resolves_jittered_frames` | G / R1 | yes | passed at `7437a73` (`:102-116`) | no |
| 4 | `crates/render/src/gpu_deferred.rs:10915` | `gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling` | G / R1 | yes | passed at `9752b35` (`:574-590`) - its only recorded run | no |
| 5 | `crates/render/src/gpu_deferred.rs:11390` | `gpu_deferred::tests::lighting_samples_the_point_shadow_cube` | G / R1 | yes | passed at `7437a73` (`:118-125`) | no |
| 6 | `crates/render/src/gpu_deferred.rs:11493` | `gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` | G / R1 | yes | passed at `7437a73` (`:127-135`) | no |
| 7 | `crates/render/src/gpu_deferred.rs:11890` | `gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range` | G / R1 | yes | passed at `7437a73` (`:137-146`) | no |
| 8 | `crates/render/src/gpu_deferred.rs:12553` | `gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin` | G / R1 | yes | passed at `7437a73` (`:148-155`) | no |
| 9 | `crates/render/src/gpu_deferred.rs:12744` | `gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output` | G / R1 | yes | passed at `7437a73` (`:157-164`) | no |
| 10 | `crates/render/src/gpu_deferred.rs:12821` | `gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw` | G / R1 | yes | passed at `7437a73` (`:166-173`) | no |
| 11 | `crates/render/src/gpu_deferred.rs:12846` | `gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity` | G / R1 | yes | passed at `7437a73` (`:175-182`) | no |
| 12 | `crates/render/src/rasterizer.rs:3494` | `rasterizer::tests::bench_rasterizer_640x480` | C / R5 | yes (release build; no GPU needed) | **not run** in any committed record (`wave-25-gpu-gate.md:449-454`) | no |
| 13 | `prologue/src/render.rs:6893` | `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | G / R2 | yes | **FAILED** at `7437a73` (GL `0x501`, `:186-206`); passed at `9752b35` (`:559-572`) | no |
| 14 | `prologue/src/render.rs:7051` | `render::tests::deferred_district_submits_one_instanced_draw_per_batch` | G / R2 | yes | passed at `7437a73` (`:208-215`) | no |
| 15 | `prologue/tests/smoke_render.rs:48` | `the_game_renders_a_frame_with_geometry_in_it` | G / R3 | yes | passed at `7437a73` (`:217-229`) | no |
| 16 | `prologue/tests/smoke_render.rs:118` | `the_full_mission_passes_in_the_real_binary` | G / R3 | yes | passed at `7437a73`, 723.75 s (`:217-229`) | no |
| 17 | `src/bin/benchmark.rs:4075` | `gpu_deferred_parity` | B / R4 | yes | passed at `7437a73`, 54.93 s (`:231-427`) | no |
| 18 | `crates/render/src/gpu_deferred.rs:14130` (fn `:14131`) | `gpu_deferred::tests::supersampled_target_resolves_to_the_output_with_a_box_filter` | G / R1 | yes | **not run** in any committed record (`wave-26-merges.md:259-264`: "needs a GPU and is Lead-run") | no |
| 19 | `prologue/src/render.rs:7116` (fn `:7117`) | `render::tests::presenter_failure_covers_the_window_and_forward_path_refuses_supersampling` | G / R2 | yes | **not run** | no |
| 20 | `crates/physics/src/cloth.rs:1338` (fn `:1339`) | `cloth::tests::collider_scan_before_after` | C / R6 | yes (release build; no GPU needed) | **not run**; it asserts nothing about time, and `a16fb3f`'s "1.3x, bit-exact" is a commit-message measurement, not a committed test record | no |

### 8.2 The 17 -> 20 delta, by commit

Re-running the grep at `114df66` still gives 19 raw hits = 17 attributes + 2
prose. Each of the three new attributes was checked by `git blame` at HEAD and
is absent from `git show 114df66:<file>`:

| new attribute | file:line at HEAD | commit | date |
|---|---|---|---|
| `supersampled_target_resolves_to_the_output_with_a_box_filter` | `gpu_deferred.rs:14130` (fn `:14131`) | `98df8bf` | 2026-12-19 |
| `collider_scan_before_after` | `cloth.rs:1338` (fn `:1339`) | `a16fb3f` | 2026-12-19 |
| `presenter_failure_covers_the_window_and_forward_path_refuses_supersampling` | `prologue/src/render.rs:7116` (fn `:7117`) | `99f44f0` | 2026-12-19 |

`wave-26-merges.md:156-163` had already recorded 19 attributes at `48d9149`
(17 + the supersampled pin + the cloth timing); `48d9149` still shows only 2
attributes in `prologue/src/render.rs`, and the presenter-failure pin from
`99f44f0` is the third, giving 20. `114df66` is an ancestor of all three
commits. The package text cites `gpu_deferred.rs:14131`; that is the `fn` line,
and the attribute is `:14130` at both `99f44f0` and HEAD, so the table uses the
attribute locator like §2.

### 8.3 Locator drift for rows 1-17

All 17 are the same tests; 14 attributes moved between `114df66` and
`41298f9`, 3 did not. Unchanged: `rasterizer.rs:3494`,
`smoke_render.rs:48`, `smoke_render.rs:118`. Moved:

- `gpu_deferred.rs`: 8560/8839/9060/9723/10002/10105/10502/11165/11356/11433/11458
  -> 9707/9986/10207/10915/11390/11493/11890/12553/12744/12821/12846.
- `prologue/src/render.rs`: 6285/6443 -> 6893/7051.
- `src/bin/benchmark.rs`: 4074 -> 4075.

### 8.4 Exact command for row 20 (R6)

```text
R6  cargo test -p ow-physics --release -j 2 -- --ignored --nocapture --exact cloth::tests::collider_scan_before_after
```

This is the command in `cloth.rs:1332-1333` with `--exact` added; the module
path is `cloth::tests` (`cloth.rs:757-758`). Rows 18-19 reuse R1 and R2 with
their full test paths.

### 8.5 Gate status re-checked

At `41298f9`, `git ls-tree -r --name-only HEAD` still has no CI configuration
file, and `git grep -- '--ignored'` finds only documentation and doc comments
(`prologue/README.md:200,344`, `prologue/tests/smoke_render.rs:8`,
`src/bin/benchmark.rs:4073`, `crates/physics/src/cloth.rs:1333`) plus the
`#[ignore]` reason strings themselves. So all 20 rows are still **in any gate:
no**; a plain `cargo test` runs none of them.

### 8.6 Policy question, restated unchanged

> Are the ignored GPU tests part of "done" on the owner's desktop, and must
> their numbers be committed?

The five sub-questions in §6 stand; only the count in sub-question 4 has moved
(the HEAD grep is 20, not 17). No answer is chosen here.

### 8.7 What this addendum does not prove

- No test was run; it does not prove that any of the 20 passes or fails at
  `41298f9`.
- It does not re-derive the older results; they are quoted from their records.
- It changes no test, threshold or `#[ignore]`.

## 9. Addendum 2026-12-20: 22 attributes at HEAD, with the wave-27 GPU record (W28-03)

§1-§8 above stay as written. This addendum re-runs the enumeration at the
current HEAD and was written after `docs/reviews/wave-27-gpu-gate.md` landed
with a real run of every ignored test. It supersedes §8's "last recorded
result" column for every row and adds the two attributes that appeared after
`41298f9`. No code changed and no test was run for this package.

- **HEAD:** `ba8d99c` (`git rev-parse --short HEAD` at verification). HEAD
  moves as the Lead commits other packages concurrently, the same condition
  `wave-27-gpu-gate.md:11-16` documents; the enumeration was identical at
  `314990c`, `3dfefb5` and `ba8d99c` (no `.rs` file changed between them).
- **Date:** 2026-12-20.
- **Command:** `git grep -n '#\[ignore' HEAD -- '*.rs'`.
- **Result:** **24 hits = 22 `#[ignore]` attributes + 2 doc-comment prose
  hits.** By file (attributes): `crates/render/src/gpu_deferred.rs` 12,
  `prologue/src/render.rs` 4, `crates/physics/src/cloth.rs` 2,
  `prologue/tests/smoke_render.rs` 2, `crates/render/src/rasterizer.rs` 1,
  `src/bin/benchmark.rs` 1. The two prose hits are unchanged:
  `crates/shader/tests/pipeline.rs:7` and `prologue/tests/smoke_render.rs:4`.
- **The 20 -> 22 delta:** `cloth::tests::collider_index_before_after`
  (`cloth.rs:1810`, fn `:1811`, from `f1b187a` - it appeared while the
  wave-27 run was in progress, `wave-27-gpu-gate.md:34-36`) and
  `render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass`
  (`prologue/src/render.rs:7262`, fn `:7263`, from `de4f136`). Both commits are
  ancestors of HEAD and both attribute lines were confirmed by
  `git blame` at HEAD.
- **Record coverage:** `wave-27-gpu-gate.md` has 21 rows at its final HEAD
  `bdfda42` (23 matching lines = 21 attributes + 2 prose, `:32-36`; every row
  passed, `:623-628`) plus the sky-dome oracle addendum (`:630-652`). That is
  22 recorded tests, one for each attribute here.
- **No test was run for this package.** Every "last recorded result" below is
  the committed row named in it, at the HEAD that row states - not a result at
  the HEAD of this addendum.

### 9.1 The 22 attributes at `ba8d99c`

Row numbers 1-20 keep their §8 identity; 21-22 are the two added since.
Class and command IDs are the §2 definitions (`R6` is in §8.4). "Runnable
here" repeats §5's desktop statement; it is not a result. Each `wave-27`
row states its own HEAD (`ee3102c`..`bdfda42`).

| # | file:line | test | class / cmd | runnable here | last recorded result | in any gate |
|---|---|---|---|---|---|---|
| 1 | `crates/render/src/gpu_deferred.rs:9736` | `gpu_deferred::tests::hlsl_ground_shadow_arm_matches_the_rust_constant` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 3 | no |
| 2 | `crates/render/src/gpu_deferred.rs:10015` | `gpu_deferred::tests::hlsl_downsample_arm_matches_the_rust_constant` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 4 | no |
| 3 | `crates/render/src/gpu_deferred.rs:10236` | `gpu_deferred::tests::taa_resolves_jittered_frames` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 5 | no |
| 4 | `crates/render/src/gpu_deferred.rs:10952` | `gpu_deferred::tests::overlays_join_the_taa_history_instead_of_crawling` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 6 | no |
| 5 | `crates/render/src/gpu_deferred.rs:11532` | `gpu_deferred::tests::lighting_samples_the_point_shadow_cube` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 7 | no |
| 6 | `crates/render/src/gpu_deferred.rs:11635` | `gpu_deferred::tests::gpu_shadow_map_poses_skinned_casters_like_the_software_rasteriser` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 8 | no |
| 7 | `crates/render/src/gpu_deferred.rs:12032` | `gpu_deferred::tests::cascade_layers_shadow_only_their_own_depth_range` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 9 | no |
| 8 | `crates/render/src/gpu_deferred.rs:12695` | `gpu_deferred::tests::wrinkle_gbuffer_matches_the_cpu_twin` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 10 | no |
| 9 | `crates/render/src/gpu_deferred.rs:12886` | `gpu_deferred::tests::instanced_gbuffer_matches_the_per_object_output` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 11 | no |
| 10 | `crates/render/src/gpu_deferred.rs:12963` | `gpu_deferred::tests::a_thousand_instances_submit_as_one_gbuffer_draw` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 12 | no |
| 11 | `crates/render/src/gpu_deferred.rs:12988` | `gpu_deferred::tests::an_object_without_an_instance_buffer_draws_once_with_identity` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 13 | no |
| 12 | `crates/render/src/rasterizer.rs:3494` | `rasterizer::tests::bench_rasterizer_640x480` | C / R5 | yes (release build; no GPU needed) | pass - `wave-27-gpu-gate.md` row 15 | no |
| 13 | `prologue/src/render.rs:7009` | `render::tests::hlsl_ground_shadow_arm_matches_the_rust_constant_through_the_pass` | G / R2 | yes | pass - `wave-27-gpu-gate.md` row 16 | no |
| 14 | `prologue/src/render.rs:7429` | `render::tests::deferred_district_submits_one_instanced_draw_per_batch` | G / R2 | yes | pass - `wave-27-gpu-gate.md` row 17 | no |
| 15 | `prologue/tests/smoke_render.rs:48` | `the_game_renders_a_frame_with_geometry_in_it` | G / R3 | yes | pass, 56.78 s - `wave-27-gpu-gate.md` row 19 | no |
| 16 | `prologue/tests/smoke_render.rs:118` | `the_full_mission_passes_in_the_real_binary` | G / R3 | yes | pass, 702.40 s - `wave-27-gpu-gate.md` row 20 | no |
| 17 | `src/bin/benchmark.rs:4075` | `gpu_deferred_parity` | B / R4 | yes | pass, 168.16 s - `wave-27-gpu-gate.md` row 21 | no |
| 18 | `crates/render/src/gpu_deferred.rs:14403` (fn `:14404`) | `gpu_deferred::tests::supersampled_target_resolves_to_the_output_with_a_box_filter` | G / R1 | yes | pass - `wave-27-gpu-gate.md` row 14 | no |
| 19 | `prologue/src/render.rs:7494` (fn `:7495`) | `render::tests::presenter_failure_covers_the_window_and_forward_path_refuses_supersampling` | G / R2 | yes | pass - `wave-27-gpu-gate.md` row 18 | no |
| 20 | `crates/physics/src/cloth.rs:1790` (fn `:1791`) | `cloth::tests::collider_scan_before_after` | C / R6 | yes (release build; no GPU needed) | pass - `wave-27-gpu-gate.md` row 1 | no |
| 21 | `crates/physics/src/cloth.rs:1810` (fn `:1811`) | `cloth::tests::collider_index_before_after` | C / R6 | yes (release build; no GPU needed) | pass - `wave-27-gpu-gate.md` row 2 | no |
| 22 | `prologue/src/render.rs:7262` (fn `:7263`) | `render::tests::hlsl_sky_dome_arm_matches_the_rust_constant_through_the_pass` | G / R2 | yes | pass - sky-dome addendum `:630-652` (MAE 0.000000, 0/65536 differing px per mode) | no |

### 9.2 Locator drift, §8 (`41298f9`) -> §9 (`ba8d99c`)

Re-grepping at `41298f9` reproduces §8 exactly (22 hits = 20 attributes + 2
prose). At HEAD, 16 of the 20 moved and 4 did not:

- `gpu_deferred.rs` (12): 9707/9986/10207/10915/11390/11493/11890/12553/12744/12821/12846/14130
  -> 9736/10015/10236/10952/11532/11635/12032/12695/12886/12963/12988/14403.
- `prologue/src/render.rs` (3): 6893/7051/7116 -> 7009/7429/7494; the sky dome
  is new at 7262.
- `crates/physics/src/cloth.rs` (1): 1338 -> 1790; the cloth index is new at 1810.
- Unchanged: `crates/render/src/rasterizer.rs:3494`,
  `prologue/tests/smoke_render.rs:48`, `prologue/tests/smoke_render.rs:118`,
  `src/bin/benchmark.rs:4075`.

### 9.3 Exact commands

Rows 1-19 keep §2.1's `R1`-`R5` (rows 18-19 reuse R1 and R2, as §8.4 says);
the cloth rows 20-21 use §8.4's `R6` with `<test>` replaced
(`collider_scan_before_after` / `collider_index_before_after`), and row 22
uses `R2` with its full path. The wave-27 record's exact command
lines are its rows 1-2 (`:42`, `:59`) and the sky-dome addendum (`:634`); it
used the same `--ignored --exact <name> --nocapture` form.

### 9.4 Gate status re-checked at `ba8d99c`

There is still no CI configuration in the tree (`git ls-tree -r --name-only
HEAD` has no match), and every `--ignored` occurrence in tracked files is
documentation, a doc comment, or an `#[ignore]` reason string
(`prologue/README.md:200,344`, `prologue/tests/smoke_render.rs:8`,
`src/bin/benchmark.rs:4073`, `crates/physics/src/cloth.rs:1785,1807`, plus the
reviews). So all 22 rows are still **in any gate: no**; a plain `cargo test`
runs none of them.

### 9.5 Policy question, restated unchanged

> Are the ignored GPU tests part of "done" on the owner's desktop, and must
> their numbers be committed?

No answer is chosen here. The five sub-questions in §6 stand; sub-question 4's
grep candidate is now 22 (it was 17 in §6 and 20 in §8.6), and the last
committed record now covers 22 as well (21 rows + the sky-dome addendum). The
ROADMAP anchor remains cross-scope (`docs/ROADMAP.md`, W28-01 owns it).

### 9.6 What this addendum does not prove

- No test was run for this package, so it does not prove that any of the 22
  passes or fails at `ba8d99c`.
- The wave-27 results are quoted from that record at the HEADs it states
  (`ee3102c`..`bdfda42`, and `de4f136` for the sky dome); they are not
  re-derived here.
- It changes no test, threshold or `#[ignore]`.
