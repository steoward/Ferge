# Wave 28 triage - the next ranked backlog after the wave-24/25/26/27 sweeps

**Package:** `wave28-triage`
**Date:** 2026-12-20
**Tree:** evidence was read at HEAD `7899178` ("ecs: model-check the world
against an independent reference"), working tree clean (`git status --short`
empty). Every line number below is a HEAD anchor at that commit, not a stable
address: line numbers move with every commit, so each claim also names its
symbol or test where one exists.
**Scope:** this file only (`docs/reviews/wave-28-triage.md`).
**No build was run**, per the brief. The brief states the workspace gate is
green at `7899178`; that statement is repeated as given, never as a
measurement of this report. Test figures below are `#[test]`/`#[ignore]`
attribute counts, never passing counts.

## 0. Method and evidence rules

- Read end to end: `git log --oneline -80`, `docs/ROADMAP.md`, the wave-27
  records that exist (`wave-27-triage.md`, `wave-27-gpu-gate.md`,
  `wave-27-verification.md`), wave-26's records (`wave-26-triage.md`,
  `wave-26-merges.md`, `wave-26-cpu-benchmark.md`), the wave-24/25 triage and
  merge records, the GPU gate policy (`gpu-gate-policy.md`), performance and
  its re-audit (`performance.md`, `performance-reaudit.md`), the render parity
  record (`render-parity.md`), the TAA review (`qa-taa.md`), the item-21
  re-audit (`qa-item21-reaudit.md`), the water re-review
  (`qa-prologue-water2.md`), the HLSL design (`docs/design/hlsl-shader-path.md`),
  the net authentication design (`docs/design/net-authentication.md`),
  `README.md`, the shader inventory (`shaders/generated/`, `shaders/hlsl/`,
  `crates/shader/src/shipped.rs`) and the current code.
- **There is no `docs/reviews/wave-27-merges.md` in the tree.**
  `git ls-tree --name-only HEAD docs/reviews/` lists only
  `wave-27-gpu-gate.md`, `wave-27-triage.md` and `wave-27-verification.md` for
  wave 27. The merge record is therefore a remaining item (W28-06), not a
  source I could read.
- Every claim about current behaviour was re-grepped at `7899178` before it
  was written. Absence claims name the grep that establishes them.
- Re-measured at HEAD (attributes only, not passes): **4,438 `#[test]`
  matches = 4,433 attributes** (`git grep -o '#\[test\]' HEAD -- '*.rs'`;
  `crates/` 2,833 matches / 2,828 attributes, `prologue/` 1,425, root
  `src/`+`tests/` 180; five matches are prose: `crates/asset/src/rpf.rs:2391`,
  `crates/gameplay/tests/script_vm_fuzz.rs:5`, `crates/net/tests/fuzz_decoders.rs:4`,
  `crates/net/tests/session_fuzz.rs:6`, `crates/render/src/gpu_deferred.rs:11517`)
  and **24 raw `#[ignore` matches = 22 attributes + 2 prose**
  (`crates/shader/tests/pipeline.rs:7`, `prologue/tests/smoke_render.rs:4`).
  Attributes by file: `gpu_deferred.rs` 12, `prologue/src/render.rs` 4,
  `smoke_render.rs` 2, `cloth.rs` 2, `rasterizer.rs` 1, `benchmark.rs` 1.
- Tags: **[MISSING]** no subsystem, **[SHALLOW]** exists but narrower than the
  product needs, **[NOT WIRED]** the engine has it but the game does not use
  it, **[EXTERNAL]** blocked by data the clean-room posture cannot obtain,
  **[ROBUSTNESS]** correct for shipped input but a hostile or degenerate input
  is unpinned, **[DOC]** a record that no longer matches the tree,
  **[owner]** a product decision an agent cannot make.
- Standing rule respected throughout: **no frame-rate, parity or performance
  claim is made against GTA V (RAGE)**.

## 1. What just landed and must not be re-opened

The brief states wave 27 is complete. The wave-27 triage proposed 21 packages
(`wave-27-triage.md:144-508`); their required artifacts are all present in the
tree, though the id-to-commit mapping has no merge record yet. Evidence below
is the pin or record, not the commit subject alone.

| Area | Package(s) | Pin / evidence at HEAD |
|---|---|---|
| Software deferred CPU cost: persistent band pool | W27-11 | `POOL.get_or_init(|| BandPool::new(worker_bands()))` (`crates/render/src/deferred.rs:710`), `parallel_bands` at `:955`; pin `parallel_bands_reuses_pool_workers_and_keeps_the_split` (`:9930`) |
| Vertex-layout rebind cache | W27-16 | pin `vertex_layout_cache_skips_repeats_and_rewrites_changes` (`crates/render/src/gpu_deferred.rs:13983`); one palette upload scratch (`:4474`) |
| EPA expansion scratch | W27-08 | scratch comment (`crates/physics/src/gjk.rs:682`); pin `steady_state_expand_reuses_scratch_without_allocating` (`:2366`) |
| Cloth per-collider index | W27-09 | pin `collider_index_reduces_candidate_tests_on_a_wide_sparse_set` (`crates/physics/src/cloth.rs:1883`) |
| Process-wide read pool | W27-10 | `shared_read_pool` / `ReadPool` (`prologue/src/assets.rs:1950-1962`); pin `read_many_reuses_the_process_wide_streamer` (`:3229`) |
| Cash spend path: bribe wired | W27-12 | `wanted.try_bribe(...)` call (`prologue/src/app.rs:1084`) |
| Autosave checkpoints | W27-17 | `autosave_if_due` (`prologue/src/app.rs:3848`); pin `a_checkpoint_autosaves_once_with_the_manual_payload` (`:7965`) |
| Inventory screen in the pause flow | W27-21 | `FrontScreen::Inventory => MenuScreen::Inventory` (`prologue/src/menu.rs:1680`) |
| `ListEndGuard` context gate | W27-13 | `if gl::context_is_current()` in its `Drop` (`crates/platform/src/window.rs:3634-3642`) |
| Moving-overlay bounds tied to the run | W27-19 | pin `moving_overlay_bounds_match_the_committed_gpu_gate_record` (`crates/render/src/gpu_deferred.rs:11428`) |
| Sky-dome HLSL arm live | W27-20 | `HLSL_SKY_DOME_ARM_ENABLED: bool = true` (`crates/render/src/shader.rs:1111`); oracle in `wave-27-gpu-gate.md:630-652` |
| GPU gate run: all 21 attributes at `bdfda42` have a row, every one passed | W27-18 | `docs/reviews/wave-27-gpu-gate.md` (rows `:38-611`, summary `:623-628`) |
| W26-10 mutation proof and repeated runs | W27-15 | `docs/reviews/wave-27-verification.md:17-88` (mutation), `:90-126` (10 runs) |

The later commits in this range (`dc56a2e` net packet-planner model check,
`9c03b7a` render root exports, `c6172b0` worker-band proof and reused shadow
scratch, `ba38d22` map-screen pin and NaN-stable checkpoint compare, `8df5a9d`
`ThreadPool::drop` doc, `a188d20` bench label, `7899178` ECS model check) are
in the same landed set. None is re-opened below.

## 2. Remaining gaps, ranked

### 2.1 Technical work

Ranking question: what most improves the product, or most protects it from a
silent wrong answer, per unit of effort. Severity is this triage's judgement,
not a test result. Owner-gated rows are ranked with their gate named; no
package below claims to answer one.

| # | Gap | Tag | Evidence at `7899178` | Why this rank | Packages |
|---|---|---|---|---|---|
| T1 | The records that describe the current state are stale again after wave 27 | DOC | ROADMAP "In flight" still says wave 27 is the next backlog (`docs/ROADMAP.md:531-533`) and "both arms are live" (`:534-540`); its anchors are 4,393 matches / 20 ignore attributes at `41298f9` (`:559-568`) vs 4,438 / 4,433 attributes / 22 now; README repeats 4,393/20 (`README.md:170-182`); the GPU policy record enumerates 20 at `41298f9` (`gpu-gate-policy.md:187-192`); the performance re-audit still lists rows 2, 6, 9, 22, 24 open (`performance-reaudit.md:313-320`); the HLSL design says two live arms (`docs/design/hlsl-shader-path.md:6`) vs three (`shader.rs:787,1041,1111`); `qa-taa.md:383` cites `gpu_deferred.rs:14544-14546`, which is now the box-filter loop (`create_taa_target` is at `:14822`); `qa-prologue-water2.md:45` still calls F11 open though the wheel has been closed and mirrored on both faces since `85babc07` (`prologue/src/vehicles.rs:1267-1288`) | Cheapest work in the tree, and stale records directly cause fixed items to be re-fixed and drifted cites to be trusted | W28-01 ... W28-09 |
| T2 | Item 21's 24 "CLOSED" findings rest on pins that were never executed | ROBUSTNESS | The re-audit says so itself: "No test was executed for this audit. The pins below are static evidence ... not observed pass/fail" (`qa-item21-reaudit.md:23-27`) | A pin that was never run is a hypothesis; one filtered run turns 24 rows into observed passes for the cost of an afternoon | W28-10 |
| T3 | Hostile input is swept for RPF and RAGE but not for YCD or the glTF/GLB loader - the two readers the game actually loads content through | ROBUSTNESS | RPF has a deterministic in-tree sweep (`crates/asset/src/rpf.rs:2385-2392`, runner `:3198-3331`); RAGE has fuzz-robustness vectors and a seeded xorshift (`crates/asset/src/rage.rs:4491,5292`); `git grep -n 'fuzz\|hostile' -- crates/asset/src/ycd.rs` returns nothing; `loader.rs` has hostile unit cases only (`:601,927,1489,1735`) | Malformed content is the one input class a player can produce without touching the engine; the pattern and its mutation discipline already exist to copy | W28-11, W28-12 |
| T4 | Audio and animation are the two large subsystems with no independent-reference model | ROBUSTNESS | `git grep -l 'model_check\|reference model\|independent reference\|oracle' HEAD -- '*.rs'` covers asset, ecs, gameplay, net, physics, render, world and prologue - no audio or animation file. Audio has 35 pins in `master_bus.rs`, animation 41 in `state_machine.rs`; both are self-referential | The house pattern (an independent reference plus a mutation harness) has already caught real defects in render, physics and world; these two crates are the remaining blind spots | W28-13, W28-14 |
| T5 | Performance row 23 (particle build / skinning allocate per call) has no disposition | SHALLOW | `ParticleSystem::build_vertices` allocates (`crates/render/src/particles.rs:557-561`); `apply_skinning` allocates two vectors (`crates/animation/src/skinning.rs:261-272`); the only non-test caller of `apply_skinning` is the benchmark (`src/bin/benchmark.rs:5750`), and `build_vertices` has no non-test caller (`git grep -n 'build_vertices()'` matches tests only) | Small: either a caller needs the out-parameter form, or the row closes as by-design with evidence | W28-15 |
| T6 | Two GPU parity residuals are recorded with no disposition | ROBUSTNESS / DOC | TAA-resolved concave SSAO interior max 0.3345, MAE 0.0098 (`docs/ROADMAP.md:1144`, origin `wave-23-merges.md:455-460`); the fog scenes count 1 missing + 1 extra pixel on the GPU (`wave-27-gpu-gate.md:522,531,540`) | The GPU record now exists, so both can be re-measured against it; neither changes a threshold | W28-16 |
| T7 | The net "#8 post-compromise" records disagree with each other | DOC | `docs/ROADMAP.md:65-68` says post-compromise recovery is absent and open; `docs/design/net-authentication.md:242-246` says it is "still absent and still the open decision"; the same document's D13 (`:411-414`) says it is resolved by removal because rotation is a re-handshake with fresh ephemerals, which "has the forward secrecy a fresh-DH rekey was wanted for" | A security row that says both "open" and "resolved" is worse than either; one careful paragraph fixes it | W28-17 |
| T8 | The HLSL path has three live arms of 25 ports; the next arm is gated on owner #12 | owner | 25 generated GLSL, 25 HLSL sources, `SHIPPED_GOLDENS` rows (`crates/shader/src/shipped.rs:178`); three `*_ARM_ENABLED = true` (`shader.rs:787,1041,1111`); the house rule is "at most one shipped pass per wave ... only after the GPU oracle speaks" (`docs/ROADMAP.md:142-143`) | High product value (a portability program) but it needs the owner's strategy decision and a desktop oracle per pass | W28-18, §4 #12 |
| T9 | No CI configuration exists, so nothing enforces the CPU gate between waves | MISSING | `git ls-tree -r --name-only HEAD` has no `.github/`, `.gitlab-ci.yml`, `azure-pipelines.yml`, `.circleci/` or `Jenkinsfile`; the policy record notes the same absence (`gpu-gate-policy.md:124-131`) | The gate is currently a person; a CPU-only workflow is cheap and cannot weaken it. Hosting is an infrastructure choice the Lead can veto | W28-19 |
| T10 | Multiplayer is two peers with no server loop, matchmaking, relay or NAT traversal | SHALLOW / owner | Limits stated in the module: "Two peers only. There is no server loop, no matchmaking and no relay" (`prologue/src/netplay.rs:102`), "No NAT traversal" (`:123`) | The highest-impact multiplayer slice needs scope decision #3; a headless authoritative host is the smallest piece that does not pre-empt matchmaking/NAT | W28-20, §4 #3 |
| T11 | No localisation layer | MISSING / owner | `git grep -in 'localis\|localiz\|i18n\|gettext' HEAD -- prologue/src crates/platform/src` returns only mesh-localisation helpers (`prologue/src/actors.rs:2056`), never a string layer | The owner's working language is Arabic; extraction is the prerequisite for any language choice, but language selection is #6 | W28-21, §4 #6 |
| T12 | Content is two missions, two activities, no shop screen | SHALLOW / owner | Registry: `CHASE_MISSION_ID`, `STEALTH_MISSION_ID` (`prologue/src/missions/mod.rs:940-941`); `STREET_RACE_MISSION_ID`, `DELIVERY_MISSION_ID` (`prologue/src/activities/mod.rs:54-56`); the front screens are MainMenu, MissionSelect, Map, Slots and Inventory (`menu.rs:1675-1680`) - no shop/economy screen; `shop` appears only as an interior portal in a test level (`prologue/src/app.rs:9579-9613`) | This is the product itself, and it is exactly what decision #2 sets | W28-22, §4 #2 |
| T13 | Client identity is designed, not implemented | MISSING / owner | `docs/ROADMAP.md:1373-1378`: v5 CONFIRM-attested identity only when a product feature and key custody exist; `docs/design/net-client-identity.md` | Needs both a product reason and key custody | W28-23, §4 #21 |
| T14 | The remaining owner decisions (map source, art, platforms, tone, scripting, performance target, legal, materials, TAA, GPU gate, skinning, software path, half-float, QA funding, nearest-first, VAO) | owner | §4, each row with its current state | No package can answer them, and several would waste work if started early | §4 |

### 2.2 Owner decisions

T8, T10-T14 are not technical tasks. They are collected with their current
state in §4; no package below claims to answer one. Since wave 27 the only
decision whose state changed is #19 (nearest-first): the tree ships it
(`SelectionPolicy` doc "Only [`Self::NearestFirst`] is the shipped contract",
`crates/render/src/deferred.rs:6330`) and still has no recorded owner
confirmation.

### 2.3 Routed follow-ups and residual notes, checked

From `wave-26-merges.md` §"Routed follow-ups" (`:441-467`) and the wave-25
routed items (`wave-25-merges.md:303-309`), each checked at HEAD rather than
assumed:

| Routed item | State at `7899178` | Evidence |
|---|---|---|
| Context-gated `Drop`s | CLOSED | `ListEndGuard` is now gated too (`crates/platform/src/window.rs:3634-3642`, `6d41206`); the owner types were closed by `48d9149` (`render-parity.md:18,25`) |
| Ortho `view_depth` reconstruction | CLOSED | `45f72cd`, `b24408e`; pins `ortho_view_depth_is_exact_up_to_the_near_plane` (`gpu_deferred.rs:8209`) and `view_depth_in_projection_is_the_true_camera_distance` (`:8274`) |
| Nearest-first light culling | IMPLEMENTED, owner confirmation pending (#19) | `deferred.rs:6330` |
| GPU ignored set unrun | CLOSED as a run; **policy still open** | `wave-27-gpu-gate.md` (every row passed); policy question `gpu-gate-policy.md:276-282` |
| W26-10 mutation proof and repeated runs | CLOSED | `wave-27-verification.md:17-88,90-126` |
| Moving-overlay policy rests on a doc comment | CLOSED as a record tie | `gpu_deferred.rs:11425-11516` reads the committed record |
| W26-06 GPU policy question | OPEN | owner #14, `gpu-gate-policy.md:276-282` |
| W26-17 nine performance rows | 5, 8, 10 closed earlier; 2, 6, 9, 22, 24 closed in wave 27 (`deferred.rs:9930`, `gpu_deferred.rs:13983`, `gjk.rs:2366`, `assets.rs:3229`, `cloth.rs:1883`); **23 OPEN** | `performance-reaudit.md:313-320` still lists them at `41298f9`; W28-15 is row 23 |
| TAA-05 / TAA-07 remainders | Recorded; owner decision #13 | `qa-taa.md:176,277` |
| Two failing GPU oracles routed in wave 25 | CLOSED - both pass | `wave-27-gpu-gate.md` rows 3, 4 and 16 |
| CPU rasteriser benchmark not run | CLOSED - ran | `wave-27-gpu-gate.md` row 15 |
| `ListEndGuard`, render-parity 4.2 | CLOSED except the documented runtime `-1` setter no-op and the VAO choice (#20) | `render-parity.md:25` |

No other follow-up from the wave-24/25 records was found open: the wave-24
merge record's "cross-scope" lines are informational, not routed items.

## 3. Proposed packages

Twenty-three packages in four parallel batches. Within one batch no two
packages own the same file, so the batch can run at once; a package may depend
on one in an earlier batch but never on one in its own. Sizes: **S** ~ half a
day, **M** ~ a day, **L** ~ two days for one agent. `DoD` is what a reviewer
can check, not what the implementation hopes.

### Batch 1 - records (9 packages, all independent documents)

#### W28-01 `roadmap-wave-28-sync` (S)
**Scope.** Re-sync the living sections of `docs/ROADMAP.md` to `7899178`.
"In flight at the 2026-12-20 sync" (`:518-545`) becomes a dated 2026-12-20
(later) sync: waves 24-27 are complete, wave 27's records are
`wave-27-triage.md`, `wave-27-gpu-gate.md` and `wave-27-verification.md` (and
the merge record is still to be written, W28-06), wave 28 is the next backlog
with this file as its triage; the "both arms are live" paragraph (`:534-540`)
becomes three arms (`shader.rs:787,1041,1111`) with the sky dome's oracle
citing `wave-27-gpu-gate.md:630-652`; the GPU paragraph (`:541-545`) may now
point at the committed run. "Session baseline" (`:546-577`): the mechanical
anchors (`:559-568`) become 4,438 matches = 4,433 attributes and 22 ignore
attributes with the same per-path split and the same "attributes are not
passing counts" caveat; the 4,393/20 figure is marked superseded, not deleted;
the recorded 4,260-pass gate paragraph keeps its history and gains the green
gate at `7899178` as the brief states it (labelled as given, not re-run here).
**Files owned.** `docs/ROADMAP.md`.
**DoD.** Every changed number is reproducible by the exact grep quoted beside
it; no Done row is deleted; every superseded figure is replaced or marked
superseded; no row outside the named sections changes.
**Depends on.** -

#### W28-02 `readme-anchor-refresh` (S)
**Scope.** The README **Tests** section (`README.md:168-199`) leads with the
2026-12-20 anchors (4,393 matches / 4,389 attributes / 20 ignore attributes).
Add a later 2026-12-20 paragraph with the HEAD anchors: 4,438 matches = 4,433
attributes (`crates/` 2,833/2,828, `prologue/` 1,425, root `src/`+`tests/`
180; five prose matches listed in §0) and 22 ignore attributes (`gpu_deferred.rs`
12, `prologue/src/render.rs` 4, `smoke_render.rs` 2, `cloth.rs` 2,
`rasterizer.rs` 1, `benchmark.rs` 1). Keep the machine-local caveat, the
`gta_extract` note and the "run `cargo test --workspace` for your machine"
sentence; mark the older figures superseded instead of replacing the history.
**Files owned.** `README.md`.
**DoD.** The counts match §0's greps exactly; no pass count is claimed that
was not run; no earlier figure is silently dropped.
**Depends on.** -

#### W28-03 `gpu-policy-record-2` (S)
**Scope.** `gpu-gate-policy.md` §8 enumerates 20 attributes at `41298f9`
(`:187-192`) and quotes only older results. At HEAD there are 22: add the
sky-dome pass oracle (`prologue/src/render.rs:7262`, from `de4f136`) and
`cloth::tests::collider_index_before_after`
(`cloth.rs:1810`, from `f1b187a`). Replace each "last recorded result" with the
committed row of `docs/reviews/wave-27-gpu-gate.md` that ran it (21 rows at
`bdfda42`; the cloth index is row 2; the sky dome is the addendum at
`:630-652`), and keep the policy question (`:276-282`) unanswered and
restated.
**Files owned.** `docs/reviews/gpu-gate-policy.md`.
**DoD.** The list matches `git grep -n '#\[ignore' HEAD -- '*.rs'` exactly
(prose hits called out); every row keeps file:line, test name, class, last
recorded result (now with the record row) and "in any gate: no"; no ignored
test is claimed to pass beyond what the record shows; the policy question is
unchanged.
**Depends on.** -

#### W28-04 `performance-records-3` (S)
**Scope.** The `41298f9` addendum (`performance-reaudit.md:295-323`) still
lists rows 2, 6, 9, 22 and 24 as STILL OPEN. Wave 27 fixed each one: row 2
persistent band pool (`deferred.rs:710`, pin `:9930`, `bdfda42`); row 6
vertex-layout cache (`gpu_deferred.rs:13983`, `5af194f`/`c6172b0`) and palette
scratch (`:4474`); row 9 EPA scratch (`gjk.rs:682`, pin `:2366`, `602dc0e`);
row 22 process-wide read pool (`assets.rs:1957`, pin `:3229`, `40ee216`);
row 24 per-collider cloth index (`cloth.rs:1883`, `f1b187a`). Add a dated
`7899178` addendum marking those five FIXED with commit + pin, keep row 23
open with its current evidence (W28-15 owns the audit), and keep the
"timing is unmeasurable - no benchmark was run" rule.
**Files owned.** `docs/reviews/performance.md`,
`docs/reviews/performance-reaudit.md`.
**DoD.** Each changed verdict cites a commit and a `file:line` pin; no row is
deleted; no benchmark or timing is claimed.
**Depends on.** -

#### W28-05 `hlsl-path-record` (S)
**Scope.** `docs/design/hlsl-shader-path.md` still says there are "two live
arms" (`:3-6`). Three are live now: ground shadow (`shader.rs:787`), bloom
downsample (`:1041`) and sky dome (`:1111`, `de4f136`), each with a
zero-difference pass oracle (sky dome: `wave-27-gpu-gate.md:630-652`). Update
the status line and every arm-count sentence, keep the honest limits
(interface equivalence is not pixel equivalence), and cite the oracle record
instead of restating numbers.
**Files owned.** `docs/design/hlsl-shader-path.md`.
**DoD.** Every arm count matches the three constants; no GPU result beyond the
record is claimed; the corrected text names the record and the constant.
**Depends on.** -

#### W28-06 `wave-27-merge-record` (M)
**Scope.** Write `docs/reviews/wave-27-merges.md` in the wave-24/25/26 style.
It does not exist (see §0). Cover the 21 packages of `wave-27-triage.md`
(`:144-508`) with, per package: landed evidence (commit range from
`git log 99f44f0..7899178`, owned files, the pin or record it produced),
cross-scope seams (several packages share `app.rs`, `gpu_deferred.rs` and
`render.rs`), what is rejected or not claimed (no per-package counts, no GPU
number beyond `wave-27-gpu-gate.md`), the routed follow-ups table, and the gate
status. The Lead owns the merge record and commits; this package drafts it.
**Files owned.** `docs/reviews/wave-27-merges.md` (new).
**DoD.** Every W27 id has an entry or a stated reason; every cited commit
exists in `git log 99f44f0..7899178`; no test count or GPU number is invented;
the record does not rewrite the triage.
**Depends on.** -

#### W28-07 `render-parity-reaudit-3` (S)
**Scope.** `render-parity.md` was refreshed by W27-03 at `41298f9`
(`:18,25,28`). Re-verify its "still open in part" halves at HEAD and add one
dated note: `ListEndGuard` is now context-gated (`window.rs:3634-3642`,
`6d41206`), so the Drop item has no exception left; the remaining halves are
the runtime `-1` uniform setter no-op (documented and audited at test time,
`render-parity.md:25`) and the VAO/core-profile choice (owner #20,
`gpu_deferred.rs:16-35`); the material-parameter convention stays owner #11
(`pbr_pipeline.rs:996`, `deferred.rs:3370`). Historical rows 1.1-5.2 are not
rewritten.
**Files owned.** `docs/reviews/render-parity.md`.
**DoD.** Every edited row carries a date and a `file:line` or commit; no row is
deleted; no half is rounded up to "fixed".
**Depends on.** -

#### W28-08 `taa-record-reanchor` (S)
**Scope.** `qa-taa.md:383` now cites a dead range: `gpu_deferred.rs:14544-14546`
is the box-filter loop, and `create_taa_target` - the note's named anchor - is
at `:14822`, not `:14549`. Re-anchor that note by **symbol** (`create_taa_target`,
`taa_half_history_stall_is_bounded`, `sanitize3`) with their current lines
(the stall pin is at `:8646`; `sanitize3` is cited at `:1510` in the note - re-check
it), and state which locators are dead. Do not change a finding verdict.
**Files owned.** `docs/reviews/qa-taa.md`.
**DoD.** Every locator in the edited note resolves at `7899178` to the named
symbol, or is explicitly marked dead with the symbol's current line; the
TAA-05/TAA-07 verdicts are unchanged.
**Depends on.** -

#### W28-09 `water-record-close` (S)
**Scope.** `qa-prologue-water2.md:45` lists F11 as Open ("spokes on one side
only, open tyre annulus"). At HEAD the wheel is "a treaded cylinder closed on
both sidewalls, hub caps and crossed spokes on each face" (`vehicles.rs:1252-1253`;
discs `:1269-1272`, spokes on both faces `:1275-1288`), fixed by `85babc07`
(`git blame`). Add a dated note closing F11 with that evidence; leave F12 and
the other rows as they are.
**Files owned.** `docs/reviews/qa-prologue-water2.md`.
**DoD.** The row keeps its original text; the note cites the symbol, the commit
and the current lines; no other verdict changes.
**Depends on.** -

### Batch 2 - verification and sweeps (6 packages)

#### W28-10 `item21-observed-runs` (M)
**Scope.** Convert `qa-item21-reaudit.md`'s static evidence into observed
results. For each of the 24 findings, take the named pin from the table
(`:33-58`) and run the owning test (a filtered `cargo test -p ferge-prologue
-j 2 <pin>` where the name is unique; otherwise the module in one run).
Append a dated observed-run table: finding, pin, exact command, result. A
failure is recorded with its output and routed, never hidden. No source file
changes.
**Files owned.** `docs/reviews/qa-item21-reaudit.md`.
**DoD.** All 24 findings have a row with an observed result or "not run and
why"; output is quoted verbatim with HEAD and date; the audit header's
"no test was executed" sentence is updated to point at the new table.
**Depends on.** -

#### W28-11 `ycd-hostile-sweep` (M)
**Scope.** Add the RPF-style deterministic hostile-input sweep to the `.ycd`
reader. `ycd.rs` has hardening tests but no sweep (`git grep -n 'fuzz\|hostile'
-- crates/asset/src/ycd.rs` is empty), while `rpf.rs:2385-2392` explains the
pattern ("a normal `#[test]`, not a `cargo-fuzz` target") and
`:3198-3331` is its generator/runner with a hang timeout. Generate a corpus
from valid in-tree YCD seeds by seeded xorshift bit flips, truncations and
field extremes; parse each with the existing typed errors; assert no panic,
bounded allocation and a stated time budget; print how many parsed and how
many were rejected.
**Files owned.** `crates/asset/src/ycd.rs`.
**DoD.** The sweep runs in the normal suite under a stated budget; removing one bounds check makes it fail (mutation shown in the package report); no GTA V asset is read (seeds are in-tree/synthetic); `cargo test -p ow-asset -j 2` and clippy clean.
**Depends on.** -

#### W28-12 `glb-loader-sweep` (M)
**Scope.** The same sweep for the glTF/GLB loader: it has hostile unit cases
(`loader.rs:601` contract, `:927` hostile count, `:1489` accessor count,
`:1735` truncating names) but no corpus sweep. Sweep the loader entry points:
every truncation offset of one valid GLB, buffer-length lies, accessor/count
extremes, sparse/extension abuse; assert a typed `LoadError`, bounded
allocation and no panic.
**Files owned.** `crates/asset/src/loader.rs`.
**DoD.** As W28-11: stated budget, a mutation (for example the count
pre-allocation guard at `:927`) shown to be caught, no GTA V asset read,
`cargo test -p ow-asset -j 2` and clippy clean.
**Depends on.** -

#### W28-13 `audio-model-check` (M)
**Scope.** Audio is one of the crates with no independent reference model
(§2.1 T4). Build a scalar reference for the master bus signal path in
`master_bus.rs` - the 3-band biquad EQ, the compressor and the soft limiter -
written from the formulas without calling the production code; compare it to
production over a corpus that reuses the hostile sweeps of `55461bb`/`33e8b2c`
settings; then run a mutation harness (coefficient sign, gain staging,
attack/release swap, limiter guard at `1.0 - 1e-6`) and require each mutation
to be caught by a named test. The existing 35 pins stay.
**Files owned.** `crates/audio/src/master_bus.rs`.
**DoD.** The reference is independent (it does not call production); the
comparison uses a stated tolerance and reports the worst deviation; every
mutation is caught or documented as an equivalent mutant; `cargo test -p
ow-audio -j 2` and clippy clean.
**Depends on.** -

#### W28-14 `animation-state-model-check` (M)
**Scope.** The layered state machine has 41 pins (`state_machine.rs`) but no
independent reference. Model it: an explicit reference for state selection
(declaration-order priority, wildcard self-transitions, event timing) and for
layer compositing (masks, weights, additive) on a scripted corpus; step the
reference and production together and compare; then mutate production
(transition guard, priority tie, mask order, event clamp) and require each
mutation to be caught.
**Files owned.** `crates/animation/src/state_machine.rs`.
**DoD.** The reference is independent; every mutation is caught or documented
as equivalent; existing pins unchanged; `cargo test -p ow-animation -j 2` and
clippy clean.
**Depends on.** -

#### W28-15 `particle-skinning-alloc-audit` (S)
**Scope.** Close or fix performance row 23. The allocating wrappers are
`ParticleSystem::build_vertices` (`particles.rs:557-561`) and `apply_skinning`
(`skinning.rs:261-272`). At HEAD `apply_skinning` has one non-test caller, the
benchmark (`src/bin/benchmark.rs:5750`), and `build_vertices` has none
(`git grep -n 'build_vertices()'` matches tests only). Audit: if a production
caller needs them, keep the wrapper and add an out-parameter path at that
caller; if none does, record the row as by-design with the wrapper docs
stating the allocation (add `#[must_use]` where missing). Then append the
outcome to `performance.md` (depends on W28-04).
**Files owned.** `crates/render/src/particles.rs`,
`crates/animation/src/skinning.rs`, `docs/reviews/performance.md`.
**DoD.** Every caller is named in the report; if code changes, the `_into`
pins stay green; if not, the row cites the empty caller grep; `cargo test -p
ow-render -j 2`, `cargo test -p ow-animation -j 2` and clippy clean.
**Depends on.** W28-04 (same `performance.md`).

### Batch 3 - render, net and infrastructure (4 packages)

#### W28-16 `parity-residual-reconciliation` (M, GPU, Lead-run)
**Scope.** Give two recorded residuals a disposition against the committed GPU
record. (a) The TAA-resolved concave-SSAO residual (interior max 0.3345 at
(435,219), MAE 0.0098, `wave-23-merges.md:455-460`; carried at
`ROADMAP.md:1144`) - locate the variant that produced it (the concave-SSAO
scene is `benchmark.rs:5200`, registered at `:6848`), re-run it if it exists
and record whether it reproduces; if it does, print the failing bound and
route it; if it does not, mark the roadmap sentence superseded. (b) The 1
missing + 1 extra pixel in the three fog scenes (`wave-27-gpu-gate.md:522,531,540`)
- identify the pixel and classify it (a D24/f32 tie like the recorded SSAO
residual at `ROADMAP.md:1142`, or a real coverage gap).
**Files owned.** `src/bin/benchmark.rs`.
**DoD.** Real output is quoted; no threshold is relaxed; no number is copied
from a doc comment; each residual ends CLOSED or ROUTED with a named package
and evidence.
**Depends on.** -

#### W28-17 `net-compromise-record` (S)
**Scope.** Reconcile the three statements about net "#8 post-compromise".
`ROADMAP.md:65-68` says absent and open; `net-authentication.md:242-246` says
"still absent and still the open decision"; D13 in the same document
(`:411-414`) says resolved by removal because rotation is a re-handshake with
fresh ephemerals, which has the forward secrecy a fresh-DH rekey was wanted
for. Rotation is caller-driven (`ROADMAP.md:42-68`; the in-band path was
deleted in wave 21). Write the shipped answer in the design doc: a
re-handshake is the recovery path and yields fresh DH; in-band rotation does
not exist; #8 narrows to "if in-band rotation ever returns". Correct the
roadmap row to match. No code change unless the owner asks for in-band
rotation.
**Files owned.** `docs/design/net-authentication.md`, `docs/ROADMAP.md`.
**DoD.** The three sentences agree; every claim cites code or the design; #8
is either closed or narrowed with a named trigger; no other roadmap row
changes.
**Depends on.** W28-01 (same `ROADMAP.md`).

#### W28-18 `hlsl-next-arm` (M)
**Scope.** Switch exactly one more shipped pass to its HLSL program, following
the house rule (`ROADMAP.md:142-143`). There are 25 ports, 25 goldens and
three live arms (`shader.rs:787,1041,1111`). Choose the pass whose pass-level
oracle can run on the owner's desktop (the sky dome's is the model:
`wave-27-gpu-gate.md:630-652`), add the oracle if missing, flip exactly one
`*_ARM_ENABLED`, keep the Rust constant as the pre-GL-4.5 fallback, and quote
the oracle's MAE/coverage.
**Files owned.** `crates/render/src/shader.rs`, `prologue/src/render.rs`.
**DoD.** Exactly one arm flips; its GPU oracle output is quoted and passes; the
other two constants are unchanged; `cargo test -p ow-render --lib -j 2`,
`cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** owner #12.

#### W28-19 `ci-cpu-gate` (S)
**Scope.** No CI configuration exists (§2.1 T9). Add a CPU-only workflow at
`.github/workflows/gate.yml`: on push and pull request, cache cargo, then run
`cargo test --workspace --no-fail-fast -j 2` and
`cargo clippy --workspace --all-targets -j 2 -- -D warnings`. It must not pass
`--ignored` (the GPU set stays manual, `gpu-gate-policy.md:124-131`) and must
need no GTA V assets (the suite falls back to the synthetic RPF generator,
`README.md:81`). Hosting/cost is the Lead's call; if CI is not connected, the
file is committed as unverified with that stated.
**Files owned.** `.github/workflows/gate.yml` (new).
**DoD.** The workflow parses; it runs exactly those two commands; it never
runs an ignored test; the local dry-run of both commands is recorded or the
file states it was not connected.
**Depends on.** -

### Batch 4 - owner-gated product (4 packages)

Each of these is **conditional**: it starts only after the named decision is
recorded. The scope is the smallest slice that does not pre-empt the rest of
the decision.

#### W28-20 `netplay-server-loop` (L)
**Scope.** The smallest multiplayer slice that is not matchmaking or NAT: a
headless authoritative host loop on the existing authenticated session and
host/join driver (`NetplayDriver`, `prologue/src/app.rs:377-418`, with
`--netplay` wiring at `:1916`), pinned by a test where a
host runs N fixed ticks without a render window and a joining peer converges.
The limits at `netplay.rs:102,123` stay stated until #3 decides more.
**Files owned.** `prologue/src/netplay.rs`.
**DoD.** The host loop is headless and pinned; two-peer convergence tests stay
green; no new dependency; the limits list changes only where it is no longer
true; `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** owner #3.

#### W28-21 `localisation-layer` (L)
**Scope.** Build the language-neutral string layer: one catalog with a stable
id per user-facing string, an identity English catalog, and a look-up used by
every UI draw site (HUD, pause menu, front screens - the front set is
`menu.rs:1675-1680`). No Arabic is authored until #6 chooses languages; the
layer must not hard-code English into draw calls.
**Files owned.** `prologue/src/menu.rs`, `prologue/src/hud.rs` and a new
catalog module (the exact module path is the implementer's, declared before
work starts).
**DoD.** Every front-screen and HUD string resolves through the catalog
(counted); a missing id is a compile error or a loud fallback; the English
output is byte-identical to today; `cargo test -p ferge-prologue -j 2` and
clippy clean.
**Depends on.** owner #6.

#### W28-22 `third-mission` (L)
**Scope.** Add one mission as a new file plus one registry line
(`missions/mod.rs:940-941`), reusing the director and the existing stage
patterns. The content brief (which mission, how long) is #2's; the package
implements whatever the owner names and stops there. Activities are not
touched (`activities/mod.rs:54-56`).
**Files owned.** `prologue/src/missions/mod.rs`, one new
`prologue/src/missions/<name>.rs`.
**DoD.** The mission registers, starts and reaches Passed in a unit/integration
test; the registry test at `:1811-1814` is updated; the full-mission smoke
stays green (Lead); `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** owner #2.

#### W28-23 `client-identity-v5` (L)
**Scope.** Implement the designed v5 CONFIRM-attested client identity
(`docs/ROADMAP.md:1373-1378`, `docs/design/net-client-identity.md`): a v5
version constant, an attested identity field in CONFIRM, a verifier under the
existing pin policy, and refusal tests. Key custody and the product feature
that justifies it stay the owner's (#21).
**Files owned.** `crates/net/src/auth.rs` (and the version constant it
defines), `prologue/src/app.rs`.
**DoD.** v4 and v2 peers keep working; a forged or absent attestation is
refused with a typed error; the design's pins exist; `cargo test -p ow-net -j
2`, `cargo test -p ferge-prologue -j 2` and clippy clean.
**Depends on.** owner #21 (client identity, and key custody).

### Batch summary

| Batch | Packages | Parallel because |
|---|---|---|
| 1 | W28-01 ... W28-09 | nine different documents |
| 2 | W28-10 ... W28-15 | `qa-item21-reaudit.md`, `ycd.rs`, `loader.rs`, `master_bus.rs`, `state_machine.rs`, `particles.rs`+`skinning.rs` are disjoint; W28-15 waits for W28-04 |
| 3 | W28-16 ... W28-19 | `benchmark.rs`, the design doc+`ROADMAP.md` (after W28-01), `shader.rs`+`render.rs`, the CI file are disjoint |
| 4 | W28-20 ... W28-23 | `netplay.rs`, `menu.rs`+`hud.rs`, `missions/`, net auth+`app.rs` are disjoint; each needs an owner decision |

## 4. Product decisions for the owner

These are not technical tasks; an agent cannot choose them. Rows 1-20 are the
wave-27 list (`wave-27-triage.md:517-538`; itself the wave-24/wave-26 lists);
none has a recorded decision. The "state" column is re-verified at `7899178`.

| # | Decision | Current state in the tree | Packages it gates |
|---|---|---|---|
| 1 | Map source - import/assemble GTA V's world or author an original city | unchanged; legal and distribution consequences | content packages |
| 2 | Content scale - campaign length, mission count, district count, activities, shops | two missions (`missions/mod.rs:940-941`), two activity kinds (`activities/mod.rs:54-56`), no shop screen (`menu.rs:1675-1680` has no Shop) | W28-22 |
| 3 | Multiplayer scope - core or side feature; authority/identity/anti-cheat; server loop, matchmaking, NAT | authenticated two-peer host/join is wired; "two peers only", no server loop/matchmaking/relay (`netplay.rs:102`), no NAT traversal (`:123`) | W28-20 |
| 4 | Art direction - photoreal, stylised or import-heavy | procedural placeholders today | art/content |
| 5 | Platform targets - Windows-x64 + OpenGL is the only working combination | unchanged | platform work |
| 6 | Audio and localisation - original vs licensed music, voice, English vs Arabic text | no localisation layer (grep in §2.1 T11) | W28-21 |
| 7 | Tone and rating | unchanged | content |
| 8 | Scripting strategy - the synthetic VM or real `.ysc` | real YSC blocked by packed binaries (`ROADMAP.md:1396-1402`) | VM work |
| 21 | Client identity (the roadmap's `security-net` #8) - v5 attested identity and key custody | designed, not implemented (`ROADMAP.md:1373-1378`) | W28-23 |
| 9 | Performance target - resolution, hardware floor, frame budget | no target recorded; render/reaudit timings are historical | W28-15, W28-16, §2.1 perf rows |
| 10 | Legal posture - read user-owned GTA files at runtime or wholly original assets | unchanged | distribution |
| 11 | Material semantics - gloss mask (forward) or packed roughness/metallic (deferred), one rule or two documented paths | two conventions pinned (`pbr_pipeline.rs:996`; contract `deferred.rs:3370`) | W28-07 |
| 12 | HLSL strategy - portability program or authoring experiment | 25 ports, 25 goldens, 25 HLSL sources, three live arms (`shader.rs:787,1041,1111`) | W28-18 |
| 13 | TAA budget and default - shipping feature, quality toggle or test instrument | off by default (`menu.rs:1307`), overlay-in-HDR on (`:1309`) | W28-08, W28-16 |
| 14 | GPU gate policy - are ignored GPU tests part of done, and must their numbers be committed | 22 attributes; a full committed run exists (`wave-27-gpu-gate.md`); no policy (`gpu-gate-policy.md:276-282`) | W28-03, W28-19 |
| 15 | Skinning weight policy - renormalise on the GPU or stop in software | renormalised everywhere (`skinning.rs:163`; GPU mirror `gpu_deferred.rs:13146-13196`), pending confirmation | - |
| 16 | Software deferred path status - supported reference or headless fallback | parity work still treats it as a reference | W28-16 |
| 17 | Half-float TAA history - keep RGBA16F (recorded) or overrule for RGBA32F | rationale at `gpu_deferred.rs:1355` and `:3328-3332` | W28-08 |
| 18 | How much untraced QA to fund | this triage proposes sweeps and observed runs | W28-10 ... W28-14 |
| 19 | **Nearest-first light selection** - confirm the shipped contract or reverse it | ships `SelectionPolicy::NearestFirst` (`deferred.rs:6330`) with no recorded decision | W28-16 |
| 20 | **VAO / core profile** - stay on the documented compatibility profile or adopt VAO-per-mesh | documented choice (`gpu_deferred.rs:16-35`) | W28-07 |

## 5. What this triage deliberately does not do

- It does not claim GTA V parity for any row and gives no frame-rate,
  performance or visual-parity comparison against it.
- It does not re-open work a wave-24/25/26/27 package landed with a pin (§1);
  it names the pin instead.
- It does not treat commit subjects as evidence: the 25-port claim is checked
  against the 25 goldens, the 25 HLSL files and the shipped table, not the
  message.
- It does not run the workspace suite, any GPU `#[ignore]` test or any
  benchmark. Every number quoted from a record is labelled with the HEAD it
  was recorded at.
- It does not decide any owner question; §4 lists them with the packages each
  gates.
- It does not write `wave-27-merges.md` itself; W28-06 does, because the Lead
  owns the merge record.
