# Next-list re-audit — HEAD `c06b705` (2026-12-12)

Re-audit of every item in `docs/ROADMAP.md` "Next (ranked)" (27 items, as of
sync at `dd03c84`) against HEAD `c06b705a09f23a0fce59ec1c570b320cb8274d22`.
Exclusive ownership honoured: only `docs/ROADMAP.md` and this report were
written. No mutating git command, no deletions, no test-suite run.

Method, per item: read the cited file:line at HEAD (refs in the old list
were frequently stale), ran `git log --oneline -- <cited file>` looking for
the fixing commit in `dd03c84..HEAD` (67 commits, measured with
`git rev-list --count`), and classified RESOLVED / PARTIAL / STILL OPEN /
EXTERNAL-BLOCKED from HEAD code plus the commit. Wave-11..15 QA reports
(`qa-wave11-merges.md` … `qa-wave15-merges.md`, archived in `bf6d1e8`,
`cabb522`, `de8cccf`) were used as pointers only; every verdict below was
rechecked in code at HEAD. Absence claims are grep/glob-backed and named
as such.

## Counts

- **RESOLVED: 5** — items 3, 5, 9, 15, 18 (pruned in Next, grouped in Done).
- **PARTIAL: 21** — items 1, 2, 4, 6, 7, 10, 11, 12, 13, 14, 16, 17, 19, 20,
  21, 22, 23, 24, 25, 26, 27 (headline/subset fixed; named remainder
  verified still present at HEAD).
- **STILL OPEN: 1** — item 8.
- **EXTERNAL/BLOCKED: 0** in the Next list. The separate
  "Blocked or out of scope" section is externally blocked and was left
  byte-identical (verified below).

## Per-item verdicts (old claim -> verdict -> evidence)

### 1. GLB loader residuals (wave8 L1–L5) — PARTIAL
Old: validator `uri` gate disagrees with decoder (L1); second uri-less
buffer loads but undecodable (L2); document keeps understated
`buffers[0].byteLength` (L3); test pins bound not tail/boundary (L4);
duplicated comment (L5); headline bound itself done in
`2209574`/`20fa163`.
Verdict: L1 and L5 resolved by `0a599f6`; L2/L3/L4 remain; one new Low.
Evidence: validator bounds buffer 0 by payload regardless of `uri`
(`crates/asset/src/loader.rs:506-510`), decoder ignores `uri` likewise
(`:703-710`); new test `:961-984`. L2: non-zero buffers still take the
declared length in the validator (`:508-510`) while the decoder returns
`None` for `buffer != 0` (`:705-706`). L3: `byteLength` parsed at `:119`,
never rewritten. L4: tests `:935-958,961-984` read the head only; the
`44 == 44` case (`:1171-1191`) is a view boundary, not a buffer-0 tail.
New wave-15 F4: `uri` buffer 0 now vetoes the whole load (`:506-520`)
where other buffers degrade per-accessor.

### 2. Net TOFU residual (wave6 F1 High; NET-AUTH-F1; wave5 L6) — PARTIAL
Old: lowercase-only `known_host.` prefix drops hand-edited pins to
first-use trust; no production Ed25519 identity; L6 reportable-HELLO
blind spot to re-audit against `245d128`.
Verdict: case-fold and Ed25519 resolved; L6 still open.
Evidence: `57530ce` + `bade86b` — `eq_ignore_ascii_case` prefix match
(`crates/platform/src/settings.rs:324-331`), UTF-8-safe `.get(..)` slice
(`:326-331`), regression test `:1075-1082` (`KNOWN_HOST.`/`Known_Host.`).
`8bc7efd` — production `Ed25519Identity`
(`crates/net/src/rustcrypto.rs:220,227,232,245`; seam note
`crates/net/src/auth.rs:24-31`). L6 at HEAD: `handle_with_failures`
(`crates/net/src/session.rs:1180-1186`) reports only non-`WelcomeSent`
failures (`:1215-1222`); derived-id-0 returns empty (`:1224-1226`),
collision (`:1228-1229`) and table-full (`:1238-1242`) drops are silent.

### 3. PTFX anchored-curve mirror (wave3 M1, Medium) — RESOLVED
Old: start-order demotion lets a false Vec3 curve starting one float
before a genuine scalar run swallow that run.
Verdict: resolved by `32b5da8`.
Evidence: `scalar_run_demotes` now uses containment
(`crates/asset/src/ptfx.rs:863-880`, rationale `:838-862`); phase search
keeps scanning past colliding runs (`:951-975`); shifted-layout test
`curve_anchoring_prefers_a_clean_run_over_a_scalar_run_behind_one_float`
(`:2110-2163`) and mirror unit test (`:2167-2182`).

### 4. GL state restore (wave6 F3 + wave3 M2 Medium; L8 Low) — PARTIAL
Old: guard restores only `GL_CULL_FACE`; draws through caller VAO corrupt
it; FBO/viewport/program/blend/depth/clear leaked; cascade setup before
guard; `with_depth_readback` happy-path only; unchecked point-face read.
Verdict: VAO/attrib half resolved by `32ecdb2`; the rest remains.
Evidence: capture/restore guard (`crates/render/src/gpu_deferred.rs:2099-2109`),
`VertexArrayState` (`:5549-5603`). Still: no element-buffer capture —
`VertexArrayState` has no EBO field and the file binds no element buffer,
while draws pass host pointers (`:2133-2138`) through the caller's EBO
(wave-14 F1, Medium); guard restores cull+VAO only (`:2100-2109`) against
frame state at `:2115-2123`; `ensure_cascade_targets` at `:2070-2072`
precedes the guard (`:2089`) and binds/leaves FBO 0 (`:2755,2780,2795`);
`with_depth_readback` (`:5475-5506`) restores only after `read()` returns
(`:5501-5504`); `read_point_shadow_face` (`:2979-2996`) validates neither
face nor coordinates.

### 5. byteStride blindness + texture rect overflow (wave3 M3/M4) — RESOLVED
Old: loader ignores `bufferView.byteStride`; `fill_rect`/`blend_rect`/BMP
index overflow `u32` on hostile dims.
Verdict: both resolved.
Evidence: `0a599f6` — strided-footprint validation
(`crates/asset/src/loader.rs:541-581`, span via `checked_span`), decoder
stride (`:710`, `AccessorLayout` `:657-693`), tests `:1037-1220`.
`234318e` — saturating rect ends (`crates/asset/src/texture.rs:139-158`),
saturating `draw_text` (`:203-221`), `usize` BMP offset (`:47-49`) with
up-front dimension/length validation (`:229-246`).

### 6. Script-VM wait residuals (wave4 VM-W1/W2 Medium; W3 Low) — PARTIAL
Old: restore into a live fiber loses the wait (W1); nonzero `run()` clears
and resumes past retained waits (W2); snapshot validation accepts
impossible waits and rejects the saturated counter (W3).
Verdict: W1/W2 resolved by `63f11c9`; W3 remains.
Evidence: `ScriptFiber::restore_vm_snapshot` resyncs `wait_condition`
(`crates/gameplay/src/script.rs:149-175`); fiber tick adopts the VM wait
(`:187-201`); `execute` polls the retained wait first (`:1638-1644`,
`poll_retained_wait` `:1585-1623`). W3: `validate_snapshot`
(`:2159-2206`) contains no `Seconds`-finite/`Frames>0` check; restore
clones the wait unsanitised (`:2047`); bare-VM `Seconds(inf)` never
elapses (`:1599-1606`); saturated counter rejected (`:2081-2085`, pinned
`:3766`) though the live counter saturates (`:1657`).

### 7. Prologue vehicle residuals (wave4 VEH-1/VEH-2 Medium; VEH-3–6 Low) — PARTIAL
Old: wreck branch returns before yaw/kerb sync (VEH-1); `ground_y` moves
only light pool/siren (VEH-2); lows: wrecked-sync timing, unbounded
handling read, NaN pedals/odometer, per-frame unused wheel mesh.
Verdict: VEH-1/VEH-2 and three lows resolved; wheel-mesh low remains.
Evidence: `98ea09e` — destroyed branch falls through to shared
`settle_step` (`prologue/src/vehicles.rs:459-476,544-569`, test `:1690`).
`d7bc175` — anchor at `ground_y` for body/wheels/overlays
(`:691-715,724-730`); capped read (`prologue/src/handling.rs:104-130`,
tests `:207,220`); NaN-safe pedals/odometer (`vehicles.rs:452-458,481-483,533-542`);
wrecked sync at update start (`:1117-1122`). Remaining: `wheel_mesh`
built every `append_wheels` call (`:966-968`, no cache field exists) and
built before the all-attached skip (`:980-982`); odometer still `f32`
(`:371`).

### 8. NG archive plaintext edge (wave5 F2, Medium) — STILL OPEN
Old: crafted NG archive with root word `0x7FFFFF00`, or `entry_count=0`,
parses `Ok` with fabricated entries; fix is an early
`UnsupportedEncryption` return.
Verdict: still open, unchanged. `crates/asset/src/rpf.rs` has no commit
in `dd03c84..HEAD` (`git log` empty for the file).
Evidence: encryption parsed at `crates/asset/src/rpf.rs:367`; no early
return before TOC validation (`:371-382`) and parse (`:414-472`); the
only encryption branch is inside non-empty + root-not-directory checks
(`:476-487`); `Ok(archive)` at `:592`; listing via `entries()` `:601-603`.
Directory-ident comparison at `:421`.

### 9. Weapon inventory residuals (wave10 I1/I2, Medium) — RESOLVED
Old: I1 mode-asymmetric trigger re-base (Auto fires on held trigger;
Semi first press eaten); I2 zero-grant pickup consumed with
`Pickup { ammo: 0 }`.
Verdict: both resolved.
Evidence: `944c449` — `reset_trigger_for_switch(held)`/
`sync_trigger(held)` set latch and block from the held state
(`prologue/src/weapons.rs:626-648`); Auto gated by the block (`:590-593`);
Semi latch semantics (`:578-589`); tests
`held_trigger_through_a_switch_is_not_a_fresh_press` (`:2534`) and
`held_trigger_through_a_switch_does_not_fire_auto` (`:2554`).
I2: `c06b705` — `granted == 0 && ammo > 0` returns `None` before
consuming (`:1163-1169`), test `a_saturated_pickup_is_not_consumed`.
Wiring sub-findings (wave11 M1–M3) closed by `3ed0362` (item 21).

### 10. HUD extras residual (qa-hud High residual; wave6 F7, wave5 M-01) — PARTIAL
Old: `wanted_exact` cast from integer wanted; hit markers carry no
headshot flag; `push_blip` validates source not anchor/difference;
"allocates nothing per frame" false at the command layer.
Verdict: blips/projection parts done; the four named residuals remain.
Evidence: `mission_blips` live feed (`prologue/src/app.rs:1252-1291`,
unchanged claim pruned previously); `ddbb701` projection/clamp
(`prologue/src/hud.rs:851-916`). Remaining: `app.rs:1316`
(`mission.wanted as f32`, `mission.rs:255` `wanted: u32`);
`app.rs:1319-1324` (`hits.hit(false)`, "no headshot flag" comment);
`push_blip` `app.rs:1240-1244` (position-only check; downstream
`project_offset` zeroes non-finite offsets, `hud.rs:851-860`);
allocation claim `hud.rs:3-7` vs retained-text clones
(`prologue/src/ui.rs:1855,1920,1933-1934,1941`; `ui.rs` untouched in
range). qa-hud F-06/F-09–F-19 and wave2 F8 not traced (see Could not
verify).

### 11. CSM residuals (wave7 F3 Medium, F8 Low; CSM-5/7/8–17) — PARTIAL
Old: headline CSM-1–4 done; audit validates a hybrid program (F3);
"lists every shipped program" tautological (F8); re-audit CSM-5/7/8–17.
Verdict: CSM-7 resolved by `1500435`; F3/F8 remain verbatim.
Evidence: `MAX_CASCADES` cap (`crates/render/src/shadow_map.rs:181,189-196,315,543`),
test `:1088-1105`. F3: test applies one `replacen`
(`crates/render/src/shader.rs:2118-2125`) vs generator's three replaces
(`crates/render/src/gpu_deferred.rs:671-680`). F8: audited list derived
from `gpu_deferred_programs()` (`shader.rs:2061-2066`); hard-coded
expectation (`:2068-2080`) catches list edits, not an unlisted new
program. `shader.rs` untouched in `dd03c84..HEAD` (per-file log).

### 12. Network round-3/security-net beyond item 2 — PARTIAL
Old: zombie HELLO, auth v2, sequence latch done; remaining stateless
HELLO cookie/rate-limit, qa-net3 F2–F9, latch extraction, security-net
lows (#13 zeroization, #14 fallible wrappers, fuzz), wave9 L5.
Verdict: crypto/identity sub-items landed; cookie, L5, fuzz remain.
Evidence: `8bc7efd` Ed25519 (item 2); `055b8e3` required
`forget_secret` (`crates/net/src/crypto.rs:160-217`); `e36563d` typed
transcript; `3874082` quantization; `78d3b2a` snapshot pins. No
cookie/rate-limit symbol in `crates/net/src` (grep: cookie|rate-limit =
0 hits outside unrelated words); HELLO admission at
`crates/net/src/session.rs:1198-1248` inserts on `WelcomeSent` (`:1247`).
L5: `crates/net/src/snapshot.rs:304-322` (jumps `>= 2^31` ignored,
`:307-309`), raw ticks `:350-362`; no production `BaselineHistory`
caller (grep: export `lib.rs:37` + tests only). No `fuzz/` tree exists
(glob `**/fuzz/**` empty). qa-net3/latch items untraced.

### 13. Script-VM v2 lows (VM2-06/09–14) — PARTIAL
Old: headline VM2-01–05 done in `9f982ad`; re-audit lows/spec decisions.
Verdict: headline stays done; the lows are unchanged documented
semantics — still queued as decisions, not fixed by the range.
Evidence: only `script.rs` commit in range is `63f11c9` (W1/W2, item 6).
Decision points at HEAD: VM2-12 no fingerprint (`script.rs:1262`),
VM2-10 indefinite `WaitUntil` (`:29-31`), VM2-11 counting (`:1457-1460`),
VM2-06 (`:1971`), VM2-09 (`:2229`). VM2-13/14 from the report were not
separately re-verified (see Could not verify).

### 14. RAGE reader + GTA assembly residuals (incl. wave9 M7/L4) — PARTIAL
Old: re-audit F4–F14 / GTA QA remainder; RSC7 duplicate-pointer memory
amplification (M7); `to_indices` padding heuristic (L4).
Verdict: VFS/JSON/rage-pointer sub-items resolved; M7/L4 remain.
Evidence: `234318e` VFS colon/ADS rejection (`crates/asset/src/vfs.rs:211-239`,
test `:461`); `07395b1` JSON `as_f32` range check
(`crates/asset/src/json.rs:96-103`); `a00e631` either-arena pointers
(`crates/asset/src/rage.rs:227-229`). M7: `bounded_entry_count`
(`crates/asset/src/rsc7.rs:853-856`) bounds iterations only;
`parse_lod_tier` (`:884-894`) re-parses duplicate pointers;
`parse_geometry` copies via `to_vec` (`:934-946`) — no dedup/budget.
L4: widest-fit heuristic (`:539-553`). `rsc7.rs`/`gta.rs` untouched in
range (per-file log empty).

### 15. Asset pipeline QA remainder (ptfx #3–4, ped #5–10) — RESOLVED
Old: ptfx emitter-name anchoring (#3, Low) and suffix-scan amplification
(#4, Low); ped index-only validity (#5), orphan vertices (#6),
material-only decl discard (#8) Mediums; #7/#9/#10 Lows.
Verdict: all verified fixed at HEAD (fixes pre-date `dd03c84`; this
audit traced them individually rather than carrying them as untraced).
Evidence: `2177434` (per `git log -S`) — emitter names skipped via the
`Rule(channel)` arm (`crates/asset/src/ptfx.rs:918-923`), suffix scan
pruned after last `__` (`:640-666`, test `:2231`), stale-pending overlap
logic (`:1110-1143`); ped: usable-triangle predicate
(`crates/asset/src/ped_assembler.rs:413-445`), orphan compaction
(`:776-868`, `used`/remap), decl exception (`:568-573`), per-axis UV
rect (`:739-755`), export finiteness for normal/uv/colour (`:890-903`),
checked append bounds (`:809-830`). Mirror defect is item 3 (`32b5da8`).

### 16. Prologue water residuals (qa-prologue-water F3–F14; water2 R3–R7) — PARTIAL
Old: re-audit remainder against `0ddbd84`/`605ad3f`; wave8 L10 stale
comment/redundant PACK reset/duplicate mipmap in the upload block.
Verdict: L10 resolved; umbrella remainder untraced.
Evidence: `ed634db` removed the duplicate block
(`prologue/src/render.rs:836-841` comment now accurate) into the single
validated upload (`prologue/src/assets.rs:1537-1588`: one
`generate_mipmap` `:1580`, unpack restore `:1556,1585-1587`).
`321595b` f64 wave extents (`crates/world/src/water.rs:104-160`).
Prologue water surface logic itself untouched in range (per-file log:
`render.rs` touches are upload/lifetime only).

### 17. Animation state machine + ped animator — PARTIAL
Old: re-audit mediums/lows incl. ped-animator F14 production wiring.
Verdict: persistence/retarget sub-items landed; F14 and one Low remain.
Evidence: `f3f1bf2` persisted machines (`prologue/src/skinned.rs:1358-1359`,
equivalence test `:3364`); `9a72912` retarget ranking. F14: grep for
`PedAnimator` under `prologue/src` hits only `skinned.rs` definitions
and tests — still no production caller. Wave-14 F5: required joints
(`prologue/src/gta_rig.rs:24-39`) contain neither spine nor neck, gated
at `:82-86`. Report mediums/lows untraced.

### 18. Vehicle v2 re-audit (QA2-V01–V10) — RESOLVED
Old: recheck V01/V02 Highs and V03–V10 against `211a54a` before treating
any as open; previous sync asserted none individually.
Verdict: all ten verified fixed at HEAD by `211a54a` (pre-`dd03c84`;
this audit traced each). `crates/gameplay/src/handling.rs` untouched
since (only `handling_data.rs` BOM in `f91bc3f`).
Evidence (named test sections in `crates/gameplay/src/handling.rs`):
V01 implicit-Newton wheel solve `:767-823` (section `:1886`); V02
brake-to-stop pin `:900-922` (test `:2028`); V03 static-load corners
`:1056-1077` (test `:2053`); V04 reverse drive direction `:418-430`
(test `:2120`); V05 per-update sanitisation `:410` (test `:2155`);
V06 ABS excludes handbrake `:714-725` (test `:2182`); V07 zero-drag
bound `MAX_LINEAR_SPEED` `:134-138,893-894` (test `:2216`); V08 TC flag
`:286` (test `:2233`); V09 gear-ratio force `gear_torque_factor`
`:357-362` (test `:2298`); V10 integrated-slip reporting `:628-631,827`
(test `:2358`).

### 19. Prologue camera residuals (qa-camera C09–C18; render L1/L2; orbit F5) — PARTIAL
Old: C08 documented library-only; C09–C18 lows; wave5 L1 zero-width
viewport, L2 unprojection edges; orbit F5 escape not rechecked;
`TimeOfDay::total_seconds` overflow Low.
Verdict: L1/L2 and clock fixed; F5 and rail hard-cut remain.
Evidence: `49e1e09` — aspect fallback (`crates/render/src/camera.rs:24-29`),
unproject guards (`:194-220`), tests `:274,340,468`. `dd78952` —
f64 saturating clock (`crates/world/src/environment.rs:88-103`, test
`:567`). `b92e1ac` — mission-driven rails/look-at (production wiring).
Remaining: escape distance `+1e-4`/`max(min_distance)` without recheck
(`crates/world/src/camera.rs:263`; walk probes `containing_exit` only,
`:235-248`); release hard-cut (`prologue/src/mission.rs:1911-1916` →
`stop_rail`, `prologue/src/camera.rs:617-625`; wave-14 F6). Yaw wrap
(`world/camera.rs:118-133`) already bounds the yaw-sum Low. C09–C18
untraced.

### 20. Master-bus + audio residuals (F5–F10; AV2 lows; wave3 F8/F9; L-09) — PARTIAL
Old: re-audit master-bus/audio-v2 lows; `u32` id counters wrap (F9);
paused radio bed spawns a second voice (L-09).
Verdict: clamp/validation sub-items landed; F9 and L-09 remain verbatim.
Evidence: `5b39f22` pan/channel clamps, `c69ac04` WAV/reverb,
`fe50e70` listener/sound bounds. F9: plain `+= 1` at
`crates/audio/src/audio_system.rs:186,374,838` (counters `:79-81`).
L-09: `start_radio` gates on `is_sound_playing`
(`prologue/src/audio.rs:988-999`) whose contract excludes paused voices
(`audio_system.rs:651-661`, "A paused voice is not playing" `:655`).
Both files untouched in range. F5–F10/AV2 untraced.

### 21. Mission/weapons residuals (qa-mission-weapons, qa-weapons, qa-prologue-v2) — PARTIAL
Old: re-audit F/W lows against `f1f3552`/`33fba0f`/`a387b4d`; inventory
wiring seams from `bf89fea` (subject/stat only at last sync).
Verdict: wave-11 M1–M3 and contract edges landed; L1 remains.
Evidence: `3ed0362` — owned-pickup persistence, reload-preserving ammo
pickups (`prologue/src/mission.rs:1796-1842`, test
`ammo_pickups_do_not_switch_or_cancel_a_reload` `:3329`), aggregated
shots. `c06b705` — saturated pickup, hostile respawn, switch-cooldown
partition independence, finite LOS (tests in `weapons.rs`).
Remaining L1 (wave-11, Low): `cycle_weapon` uses non-cancelling
`next_weapon` (`mission.rs:1769-1774`) vs cancelling hotkey path
(`:1760-1761`); results discarded at `prologue/src/app.rs:1093-1098`.
F/W report lows untraced.

### 22. Foundations/math-platform/world-physics residuals (wave9 H1/M1/M2/L6 etc.) — PARTIAL
Old: wave9 H1 `get_symbol` safe transmute; M1/M2 capture/cursor;
plus re-audits of math-platform F3–F15, world-physics V2-03+, foundations
L1–L9, wave3 F3 u64 panics, performance also-rans.
Verdict: H1 resolved; M2/L6 substantially resolved; M1 narrow residual;
re-audits untraced despite many touches in range.
Evidence: H1 — `pub unsafe fn get_symbol` with safety contract
(`crates/platform/src/library.rs:55-69`, `53a5f37`/`bade86b`). M2/L6 —
per-thread hide owner (`crates/platform/src/window.rs:384-388`), Drop
balances/releases (`:1417-1435`), capture-guarded release
(`:1155-1165`, `55716eb`). F3 — documented exhaustion panics
(`crates/core/src/scene.rs:138-146`, `resource.rs:50-54`,
`event.rs:45-55`, pinned tests). M1 residual: `unsafe impl Send + Sync`
(`window.rs:393-394`) over per-window bools (`:380-383`);
`ClipCursor(null)` unconditional at `:1163` once the window's own flag
was set. Range touches (`321595b`, `f5608c3`, `b625d17`, `f1598d4`,
`9567bf7`, `d5513d3`, `cc4d09a`, `d4b6d2a`, `bede7f7`, `e2d6e63`,
`d43bfe8`) were not traced finding-by-finding.

### 23. Render residuals beyond CSM/TAA/post (wave6 F2, wave9 M3–M5/L1–L2, wave8 L7/L8, wave10 S1/B1/B2, soft/TAA/render-final) — PARTIAL
Old: F2 epsilon both-reject + S1 shadow twin; B1 unbounded exclusion,
B2 per-pixel readback; M3 pub-field light sanitizer bypass; M4 GLSL
bone-index int-before-clamp; M5 `non_negative(+inf)`; L7/L8 detail
scalars never authored/unsanitised.
Verdict: F2/S1 and B1/B2 resolved; M3/M4/M5 and L7/L8 (direct-API path)
remain.
Evidence: `686ed19` term-scaled tolerance
(`crates/render/src/deferred.rs:2347-2396`,
`crates/render/src/rasterizer.rs:1460-1477`, large-coordinate test
`rasterizer.rs:3892`). `c543f6b` 1% bound
(`src/bin/benchmark.rs:1844-1868`), candidate-only probes
(`:1647-1650,1775-1811`, test `:3502-3517`). `fb4a23d` wave15 F1
bitangent handedness. Remaining: pub `Light` fields
(`crates/render/src/light.rs:49-63`), builders only (`:84+`), no
consumer re-sanitizer found by grep (only shadow direction,
`crates/render/src/shadow_map.rs:549,704`); `pbr_pipeline.rs:71-74`
(int conversion precedes clamp); `:180-182` (`+inf` passes);
GPU setters raw (`crates/render/src/gpu_deferred.rs:2305-2307`, defaults
`:892-893`) vs prologue-boundary sanitisation
(`prologue/src/render.rs:1746-1755`) and hard-coded defaults
(`prologue/src/render.rs:801-802`). soft-deferred/TAA/render-final
leftovers untraced. `pbr_pipeline.rs`/`light.rs` untouched in range.

### 24. Terrain-integration residuals (qa-terrain F6–F14; wave6 F6 cover) — PARTIAL
Old: `GroundField::cell_covered` unchecked `ix+1`/`iz+1` (wave6 F6 Low);
re-audit F6 raycast units, F7 LOS staleness, F8 marching, F9–F14.
Verdict: cover-overflow fixed; umbrella remainder untraced.
Evidence: `1532317` — saturating corner adds
(`prologue/src/level.rs:440-448`), `grid_valid` (`:404-408`), checked
row arithmetic (`:388-395`). `level.rs` range log is that single
10-line touch; F6–F14 findings were not individually re-traced.

### 25. Input/rebinding residuals (wave7 F4/F5/F9; wave4 IN-1) — PARTIAL
Old: F4 `merge_gamepad` ignores `look_dt`/poisoned look fields; F5
"sum back to exactly" bit-false + `--frames 0` splash; IN-1 modifiers
ignore device scope.
Verdict: F4 resolved by `5644046`; F5 and IN-1 remain verbatim.
Evidence: `input.rs:100-132` (look_dt clamped `:106`, poisoned-field
merge `:125-132`, test `:444`); `55716eb` XInput sanitisation. F5:
wording at `prologue/src/app.rs:1487` with share split `:1496-1500`;
splash presented at `:347-352` before the budget check `:363-365`.
IN-1: `modifiers_match` precedes scope checks
(`crates/input/src/input_system.rs:666` vs `:678,688`).
`qa-rebinding.md`/`qa-input.md` remainders untraced.

### 26. World remainders (population/nav/RPF-IO/YCD; wave9 M6/L3) — PARTIAL
Old: NAV/RPF headlines done; population F11/F12/F16/F18, nav/RPF/YCD
lows queued; smart-streamer M6 (Y-distorted ranking) and L3 (thrash).
Verdict: M6 resolved by `2fe28f6`; L3 remains; rest untraced.
Evidence: XZ ranking (`crates/asset/src/smart_streamer.rs:99-125`
`horizontal_offset`, used `:232-248`, test `:342`); strict top-budget
keep set with no incumbency (`:252-273`). `dd78952` population spawn
clearance. `navigation.rs`/`rpf.rs`/`ycd.rs` have no commits in range
(per-file log); item 8 is the rpf.rs NG edge.

### 27. Lower queue (.ycd YCD-8–13; 2-peer multiplayer; docs/tooling; wave7 F6/F7; wave8 L9/L11) — PARTIAL
Old: `.ycd` remainder, multiplayer after net auth, render-bmp
provenance, converter lows, plugin JS lows; CLI `=` empty paths (F6);
smoke range validation (F7); L9 upload failure path, L11 recorder
modelling.
Verdict: L9 resolved by `ed634db`; F6/F7 and the untouched-file queues
remain.
Evidence: L9 guards (`prologue/src/assets.rs:1537-1563`: zero/overflow
dims, short data, gen-0 return before any bind). F6:
`prologue/src/main.rs:98-105` (`=` forms take `v` verbatim) and
`next_value` (`:121-130`, accepts `-h`-style values). F7:
`prologue/src/smoke.rs:62-70` (finite-only checks). No commits in range
for `ycd.rs`, `convert_gta_xml.rs`, `.opencode/plugins/ferge-routing/index.js`,
`prologue/src/main.rs` or `prologue/src/smoke.rs` (per-file log); no
multiplayer/peer hits under `prologue/src` (grep = 0). L11 not
re-verified beyond the upload trait surface (`assets.rs:1445-1503`).

## ROADMAP changes made

- **Done**: one grouped post-`dd03c84` re-audit bullet (items 3, 5, 9,
  15, 18) with real hashes `32b5da8`, `0a599f6`, `234318e`, `944c449`,
  `3ed0362`, `c06b705`, `73cec61`, `2177434`, `211a54a` (the last two
  pre-date `dd03c84` and are flagged as verified-now in the bullet).
- **Next intro**: new audit date (2026-12-12), HEAD `c06b705`, 67-commit
  range, counts, pruned list.
- **Next items**: 3/5/9/15/18 replaced by one-line PRUNED stubs
  (numbering 1–27 retained); the other 22 rewritten as PARTIAL
  (item 8 STILL OPEN) with HEAD file:line refs and fixing commits.
- **Blocked section**: byte-identical (see Verification).
- In flight / Session baseline sections were left as written at
  `dd03c84` — outside this task's enumerated edits.

## Could not verify / left untraced

- **No test suite or benchmark was run.** Verdicts rest on HEAD code
  reads, per-file git logs, commit stats/diffs, and in-tree test
  presence — not on re-executing tests. Existing in-tree tests were
  cited by location only.
- **Untraced umbrella remainders** (kept queued as PARTIAL, not asserted
  open or closed finding-by-finding): item 10 qa-hud F-06/F-09–F-19 +
  wave2 F8; item 11 CSM-5/CSM-8–17; item 12 qa-net3 F2–F9 + security-net
  lows + latch extraction; item 13 VM2-13/14 individually; item 14
  rage-reader F4–F14 + GTA QA remainder; item 16 water F3–F14/R3–R7;
  item 17 animation report mediums/lows; item 19 qa-camera C09–C18;
  item 20 master-bus F5–F10 + AV2 lows; item 21 mission-weapons/weapons/
  prologue-v2 report lows; item 22 math-platform/world-physics/
  foundations remainders; item 23 soft-deferred/TAA/render-final
  leftovers; item 24 terrain F6–F14; item 25 rebinding/input remainders;
  item 26 population/nav/RPF/YCD lows; item 27 L11 recorder modelling
  beyond the trait surface.
- **Live-GL behaviour** (item 4 element-buffer draw, item 23 GLSL
  conversions) is reasoned from code and prior wave reports; no GL
  context was exercised in this audit.
- Item 15/18 fixes pre-date `dd03c84` (`2177434`, `73cec61`, `211a54a`):
  verified at HEAD by reading the current code and tests, with fixing
  commits attributed via `git log -S` / subject history.

## Verification performed after editing

- Blocked section: suffix from `## Blocked or out of scope` to EOF is
  byte-identical between `HEAD:docs/ROADMAP.md` and the edited file
  (scripted comparison: identical, 2622 chars).
- Next numbering reads back as sequential 1–27 with exactly 5 PRUNED
  stubs (items 3, 5, 9, 15, 18).
- Hash check: 256 unique backticked 7-hex hashes in the edited
  ROADMAP, 0 unresolved against `git rev-parse --verify <hash>^{commit}`.
- `git status --short` after editing: only this sync's files
  (`M docs/ROADMAP.md`, `?? docs/reviews/next-reaudit.md`).
