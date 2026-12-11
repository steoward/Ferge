# Consolidated QA backlog — Ferge @ HEAD `556d0ed`

Read-only inventory produced by an explorer agent on 2026-12-10. Sources: every
`docs/reviews/*.md` (48 files) and `docs/re/*.md` (5 files). Status of each finding
was checked against the **current code**, not taken from the roadmap or the QA docs.
The explorer had no write tool, so this digest is what the leader persisted; the
full per-item status tables live in the explorer session output.

**Status key:** `fixed` = fix signature present in current code · `open` = defect
signature still present · `partial` = partly fixed · `stale` = superseded or
by-design · `blocked` = external blocker documented in-repo.

**Bottom line:** of ~470 inventoried findings, the large majority are fixed at
HEAD (the post-roadmap wave `47a5dc5..556d0ed` landed CSM wiring, net v2,
rebinding, population, camera, water, HUD convention, master bus, state machine,
ped animator, rage/GTA/ptfx/ped hardening, math/platform/thread fixes). The live
backlog concentrates in the areas listed below.

## Top 20 open findings by severity

1. **NAV-F1 High** — scratch generation reset on growth corrupts reused scratch · `crates/world/src/navigation.rs:827-842` · unmapped
2. **RPF-IO-F1 High** — binary decompression unbounded · `crates/asset/src/rpf.rs:780-792` · unmapped
3. **INVENTORY-F1 High** — ghost discharge after switch/reload-cancel · `prologue/src/weapons.rs:476-482,838-860` · unmapped
4. **POST-PARITY-F1 High** — bright pass wrong texel at 720p/1080p · `crates/render/src/deferred.rs:2485,1672-1678` · unmapped
5. **VM2-01 High** — snapshot after fiber handoff loses the pending wait · `crates/gameplay/src/script.rs:1381-1385,1744` · Next #3
6. **NET-AUTH-F1 High** — no production Ed25519 identity · `crates/net/src/auth.rs:247,285`; `crypto.rs:27-31` · Next #2
7. **NET-AUTH-F2 High** — TOFU pins unpersistable/split-brain · `crates/net/src/auth.rs:106-143` · Next #2
8. **ASYNC-F1 High** — `wait` holds the completions mutex for the whole block · `crates/asset/src/async_streamer.rs:276-288` · unmapped
9. **ASYNC-F2 High** — `shutdown(&mut self)` unreachable concurrently with a parked `wait(&self)` · `crates/asset/src/async_streamer.rs:304-313` · unmapped
10. **QA2-V01 High** — wheel-spin Euler instability · `crates/gameplay/src/handling.rs:658-679` · Next #8
11. **QA2-V02 High** — brake-to-stop creep cycle · `crates/gameplay/src/handling.rs:675-678` · Next #8
12. **V2-01 High** — far-edge heightfield rays miss · `crates/physics/src/heightfield.rs:212-233` · Next #12
13. **HUD-F01 High** — extras widgets unwired in production · `prologue/src/app.rs:760`; `hud.rs:1229-1231` · unmapped
14. **RENDER-FINAL F12 / parity 2.2 Medium** — `GL_CULL_FACE` leak · `crates/render/src/gpu_deferred.rs:2039,2154,2531` · Next #13
15. **RPF-IO-F3 Medium** — binary entries ignore encryption · `crates/asset/src/rpf.rs:598-604` · unmapped
16. **INVENTORY-F9 Medium** — `Inventory` not wired into the mission · `prologue/src/mission.rs` (no `Inventory`)
17. **WATER2-R1 Medium** — foam peaks where alpha=0 · `prologue/src/render.rs:165-172,390-398`
18. **WATER2-R2 Medium** — resize commits dims before the pipeline transaction · `prologue/src/render.rs:665-690`
19. **V2-08 / V2-11 Medium** — plane broadphase O(P×B); events pushed per substep · `crates/physics/src/world.rs:276-285,201-210` · Next #12
20. **VM2-02 / VM2-03 Medium** — snapshot boundary bypass; int/float compare beyond 2^53 · `crates/gameplay/src/script.rs:1753-1759` · Next #3

## Unmapped high-value clusters (need ROADMAP entries)

- Render: post-parity F1–F6 (`deferred.rs`), render-final F12 cull-face leak, F13–F15.
- Asset: RPF binary path F1/F3/F8 (`rpf.rs`), async streamer F1/F2/F4–F10 (`async_streamer.rs`).
- World: navigation F1/F2/F4 (`navigation.rs`), population F11/F12/F16/F18, physics-v2 cross-crate items.
- Prologue: HUD F-01/F-06/F-09–F-19 (`hud.rs`,`app.rs`), inventory F1/F2/F9 (`weapons.rs`,`mission.rs`), water2 R1–R7 (`render.rs`).
- Docs/clean-room: DOC-3/DOC-5–DOC-10 (benchmark counts, RAGE format notes provenance).

## Duplicate clusters (same root cause across reports)

- **ThreadPool/Mat4**: qa-math-platform F1–F5/F19 = qa-math-platform2 F1–F3 = qa-thread-pool TP-1–TP-4/MATH-1/MATH-2 → fixed `12e291d`+`e710259`.
- **Vec3/Quat scale**: qa-math-platform F6–F9 = qa-math-platform2 F5–F7/F14 → fixed.
- **Settings**: qa-math-platform2 F11/F12 = qa-prologue-v2 F1 = qa-prologue-integration 10 → fixed.
- **Bone-mask**: qa-animation F7/F8 = qa-state-machine F4/F5 = qa-ped-animator F1/F2/F9/F10 → fixed.
- **Vehicle**: qa-vehicle V02/V08/V14 = qa-vehicle-v2 V01/V02/V06/V10 (V06 fixed; V01/V02/V10 open).
- **Physics**: qa-world-physics QA-03/09/10/12/13/17/21 = v2 V2-01/03/04/07/08/23.
- **Asset**: qa-asset PTFX/PED = qa-asset-pipeline 1–10; rage2 F3 = GTA-02.
- **Net**: security-net #6/#11/#13 = net-hardening F6 = net3 F7/F8; security-net #2/#5 = net-auth F1/F3/F5; security-net #13 = net-auth F8 (open).
- **Water**: qa-prologue-water F1–F14 = qa-prologue-water2 status table + R1–R7.
- **TAA/render**: TAA-05 = render-final F4; TAA-09 = render-final F3; TAA-06 ≈ render-final F2; soft-deferred F3/F4 = render-final F7/F8; render-parity 3.4 = CSM-4.
- **Input**: qa-input F5 = documented polling contract (stale, not a bug).

## Blocked / out of scope (external)

- NG/AES RPF decryption (`0x0FEFFFFF`): blocks full `player_zero` and ped/multi-clip `.ycd` dictionaries. `docs/re/format-gaps.md`, `ROADMAP.md` Blocked.
- Real YSC / GTA5.exe code: both `.text` sections packed/encrypted (entropy ≈ 8.0). Engine VM is a synthetic subset.
- `.ycd` per-frame packed encoding + hash-map buckets: undecoded; header parser is the ceiling.
- Scaleform/Flash UI runtime (retained UI layer instead).
- GTA5 audio/UI/network/physics/rendering internals: string-level only.
- Net-auth F9 (signing cost before admission) accepted design residual; security-net #8 (no post-compromise recovery) by design.

## Note on the ROADMAP

The roadmap baseline is itself stale (`ROADMAP.md:160-165` still records HEAD
`90fcf58`). 31 commits landed after it. It must be re-synced against this
inventory and the doc-drift report (`docs/reviews/doc-drift.md`) before the next
planning round.
