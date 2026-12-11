# QA — Asset pipeline: `ped_assembler.rs` & `ptfx.rs`

Read-only adversarial review. No source files were modified; this report is the only file written in the repo. Probes were built out-of-tree in `%TEMP%\opencode\qa-probe` and run in release mode unless stated.

## Method

- Read `crates/asset/src/ped_assembler.rs` (1552 lines) and `crates/asset/src/ptfx.rs` (1794 lines) in full.
- `cargo test -p ow-asset --lib -- ped_assembler ptfx` → **73 passed**; full `cargo test -p ow-asset` → **210 passed**.
- Out-of-tree probe binary exercising public APIs with crafted degenerate/NaN/out-of-range inputs (ped) and crafted name/float images (ptfx).
- Deterministic fuzz: 3000 xorshift buffers (≤4 KiB, some name/float-sprinkled) through `scan_ptfx_name_pool`, `detect_keyframe_runs`, `detect_vector_keyframe_runs` (components 0,1,2,3,4,5,`usize::MAX`), `PtfxDictionary::from_image`, and `PtfxDictionary::parse`, each under `catch_unwind` → **0 panics**, ~330 ms release.

## Summary

| # | Area | Severity | Finding |
|---|------|----------|---------|
| 1 | ptfx | Medium | Anchored vector scan accepts denormal garbage from misaligned phases; wins over the true curve and suppresses real scalar runs |
| 2 | ptfx | Medium | `assemble_effects`: stale `pending` rule — a curve clears/misattaches scalar runs that are disjoint from it |
| 3 | ptfx | Low | `decode_channel_curves` ignores emitter precedence: `velocity_emitter` anchors a curve |
| 4 | ptfx | Low | Name-suffix scan has a large linear amplification factor on crafted long runs |
| 5 | ped | Medium | `has_valid_triangle` only checks index bounds: degenerate/NaN/partial parts still suppress fallbacks and report complete |
| 6 | ped | Medium | Unreferenced (“orphan”) vertices are appended/exported: poison bounds or fail the whole export |
| 7 | ped | Low | NaN/zero normals and colours (and, for hand-built peds, NaN UVs) are exported unchecked |
| 8 | ped | Medium | A material-only `decl` part is discarded: custom decl texture lost, anatomy validation fails |
| 9 | ped | Low | UV-rect sanitisation collapses fully-out-of-range rects to a point; single-axis NaN discards the valid axis |
| 10 | ped+ptfx | Low | Saturating/unchecked `u32`/`usize` arithmetic at extremes (no reachable panic found on 64-bit; silent saturation in ped bindings) |

No panic from malformed bytes, unbounded loop, export-header/buffer count mismatch, or curve scan past a name window was found (see “Verified clean”).

---

## Findings

### 1. ptfx — misaligned-phase denormal curves beat the real curve and suppress scalar runs

- **Where:** `crates/asset/src/ptfx.rs:824-833` (phase-major search), `:732-739`, `:748` (plausibility), `:722` (first-time range).
- **Severity:** Medium.

`decode_channel_curves` tries alignment phases 0..4 as the *outer* loop and breaks out entirely (`break 'phases`) on the first phase that yields any valid run anywhere in the window. `vector_run_at` requires only: first time in `[0, 1e-3]`, times finite/increasing, values finite with `|v| ≤ 1e6` (`:732`, `:748`). Byte-shifted floats (phase 1–3 reads intentionally re-interpret bytes at +1/+2/+3) very often decode as *denormals* (~1e-39), which pass every check: tiny positive “times” are `> previous` and `≤ 600s` apart, tiny values pass the magnitude bound. Such a garbage run in an early phase therefore beats the true aligned curve in a later phase, and its claimed byte range then causes the scalar runs overlapping it to be dropped in `from_image` (`:402-408`).

**Evidence (probe):** image = `velocity\0` + padding + scalar pairs A `(0,1),(0.1,1),(0.2,1)` + scalar pairs B `(0,2),(0.1,2),(0.2,2)` + true 3-component velocity records C `(0,[0,1,0]),(0.5,[0,2,0]),(1,[0,3,0])`.

- `detect_keyframe_runs` (independent) finds A and B.
- `PtfxDictionary::from_image` reports **no scalar keyframes at all** and one curve whose times are `[5.72e-39, 5.83e-39, 5.88e-39]` with denormal values — not C. C is never reported.
- Control with C alone (`velocity` + C, no preceding scalar segment) correctly finds C with times `[0.0, 0.5, 1.0]`, so the failure is triggered by ordinary neighbouring scalar data in the same anchor window, not by exotic input.

**Fix:**

1. Reject denormal-as-data: require each subsequent time and each value to be either exactly `0.0` or `≥ f32::MIN_POSITIVE` (or a practical floor like `1e-30`). Denormal seconds/velocities/colours are never meaningful keyframes.
2. Make phase selection offset-major or collect candidates from all phases and pick the earliest offset (then longest run, then aligned phase). A phase is an alignment hypothesis, not a priority ranking.

---

### 2. ptfx — stale `pending` rule in `assemble_effects` clears disjoint scalar runs

- **Where:** `crates/asset/src/ptfx.rs:951-969` (scalar attach / new-rule branch), `:976-985` (curve attach).
- **Severity:** Medium.

When a scalar run cannot reuse the pending rule (it already has keyframes), a new unnamed rule is pushed at `:962-969` **but `pending` is not updated to point at it**. A later curve therefore attaches to the *original* pending rule and executes `target.keyframes.clear()` (`:982`), even when the curve’s bytes are disjoint from that rule’s scalar run. The comment at `:980-981` assumes same-window scalar data is “another interpretation of the same neighbourhood”, but `from_image` already filters genuinely overlapping scalar runs (`:408`); what remains reaching assembly can be legitimately disjoint.

**Evidence (probe, `FF` gap separates segments so finding 1 does not confound):**

- A + gap + C: dictionary has one rule `velocity` with `kf_vals=[]`, `curves=1` (times `[0.0,0.5,1.0]`). The scalar run A exists (`detect_keyframe_runs` finds 1 run) and is disjoint from C, yet is silently cleared.
- A + B + gap + C: rule 0 `velocity` has the curve and **no** keyframes (A lost); rule 1 (unnamed) keeps B `[2.0,2.0,2.0]`. The curve chronologically follows B but is attached to rule 0 — the stale-pending trace exactly as predicted by `:951-985`.

**Fix:** when `:962` creates a new rule for a scalar run, set `pending = Some((effect, emitter, new_rule))`. More fundamentally, only clear/replace scalar samples whose byte ranges actually overlap the curve’s range: pass run/curve offsets and lengths into `assemble_effects` and compare ranges instead of clearing unconditionally, or drop the clearing entirely and rely on the existing `from_image` overlap filter.

---

### 3. ptfx — emitter names anchor channel curves despite documented precedence

- **Where:** `crates/asset/src/ptfx.rs:804` vs `:228-237` (`classify_ptfx_name`), module docs `:30-35`.
- **Severity:** Low.

`classify_ptfx_name` gives emitter names precedence over channel words (`velocity_emitter` → `Emitter`), but `decode_channel_curves` calls `PtfxChannel::from_rule_name(name)` directly and never checks `is_emitter_name`. An emitter name containing a multi-component channel word therefore anchors a vector-curve scan in its window.

**Evidence (probe):** `classify_ptfx_name("velocity_emitter") == Emitter`, yet an image `velocity_emitter\0` + padding + velocity records yields `curves=1` attached to an unnamed rule under that emitter. Any scalar run overlapping the claimed bytes is also suppressed by the `:408` filter.

**Fix:** in `decode_channel_curves`, skip names where `classify_ptfx_name(name)` is `Emitter` (i.e. derive the channel from the classification `Rule(channel)` arm), so anchoring and assembly agree on roles.

---

### 4. ptfx — name-suffix scan amplification on crafted long runs

- **Where:** `crates/asset/src/ptfx.rs:625-633` (suffix loop), `:548-559` (`is_ptfx_name` two passes).
- **Severity:** Low (bounded linear scan; no unbounded loop).

For a maximal name run longer than 64 bytes, every suffix length 64..3 is tested with `is_ptfx_name`, which makes two full passes (all-bytes check, then doubled-underscore windows check, `:548-559`). A run crafted so each suffix fails only on the doubled underscore near its end forces ~62 × ~125 byte visits per 65 input bytes (~120× amplification) before failing.

**Evidence (probe):** 2000 × (62×`a` + `__a` + `0xFF`) plus a trailing NUL (132,001 bytes, one NUL-terminated chunk) → `scan_ptfx_name_pool` takes 6.7 ms in release and returns 0 names. Extrapolated to the 256 MiB decompressed cap on the `parse` path (`rage.rs:78,180`) that is ~13 s of CPU in release (more in debug) from a highly compressible crafted file. The direct `scan_*`/`detect_*` APIs have no size cap of their own. The loop is nevertheless linear and always terminates; note the trailing NUL is required to trigger it at all (`:576-578` breaks on an unterminated chunk).

**Fix:** check doubled underscores in the same single pass as the byte-class check, and precompute the last `__` position in the run once: a valid suffix must start after it, which eliminates nearly all suffix tests instead of rescanning each suffix.

---

### 5. ped — incomplete parts still suppress fallbacks

- **Where:** `crates/asset/src/ped_assembler.rs:266-272` (`has_valid_triangle`), `:261-263` (`is_empty`), `:457-468` (provided branch), `:402-418` (`validate_anatomy` uses the same predicate via `effective_part` `:394-399`).
- **Severity:** Medium.

A part counts as renderable when *any one* complete triangle references in-range indices. Nothing checks that the triangle is non-degenerate, that its positions are finite, or that the rest of the part is usable. `append_part` drops out-of-range triangles (`:596-610`) but the slot is still reported `Provided`, `missing` stays empty, `is_complete()` returns true, and `validate_anatomy` passes.

**Evidence (probe, all other required slots valid quads):**

- Head with the single degenerate triangle `[0,0,0]`: `missing=[]`, `is_complete=true`, head `index_count=3`, source `Provided`. No fallback.
- Head whose valid triangle has NaN positions: `missing=[]`, source `Provided`; `bounds()` silently skips those vertices, and `export_ferge_bin` then fails the *whole* ped with `"non-finite vertex position"` — the fallback skeleton that would have exported fine was suppressed.
- Head with 3 triangles of which 2 reference index 9: `missing=[]`, `index_count=3` (only the valid triangle written) — a part that is two-thirds garbage is reported fully provided with no signal anywhere.

**Fix:** strengthen the predicate used by `effective_part` (or filter in `append_part` and have `assemble_complete` fall back when nothing usable was written): at least one triangle with three distinct in-range indices, finite positions, and non-zero area (cross-product magnitude > 0, with a scale-aware epsilon). Preferably surface dropped-triangle counts rather than silently reporting a partial part as complete. Add tests for `[0,0,0]`, collinear, and NaN-position heads.

---

### 6. ped — orphan vertices leak into output, bounds, and export

- **Where:** `crates/asset/src/ped_assembler.rs:584-593` (all vertices pushed) before triangle filtering `:596-610`; export bounds `:635-646`.
- **Severity:** Medium.

`append_part` pushes *every* vertex of a part, including vertices no kept triangle references. The `assemble()` doc (`:425-427`) claims skipping non-renderable parts prevents orphan leaks, but orphans *within* a renderable part leak. Consequences: an unreferenced NaN vertex makes export reject an otherwise-valid ped; an unreferenced far finite vertex inflates the exported header bounds.

**Evidence (probe):**

- Valid quad head + one unreferenced NaN vertex: assembled `verts=29` (28 expected + 1 orphan), export → `Err("non-finite vertex position")`.
- Valid quad head + one unreferenced vertex at `x=999`: export `Ok`, header `bmax.x = 999` (read back from the file bytes at offset 32).
- Hand-built `AssembledPed` with an orphan at `(5,5,5)`: header vertex count 4 matches the buffer (so counts are internally consistent), but the orphan is in the bounds and payload despite no triangle referencing it.

**Fix:** compact referenced vertices in `append_part`: collect the set of indices used by kept triangles, push only those vertices (preserving order), and remap indices through the old→new table. This also removes the NaN-orphan export failure and bounds poisoning in one place.

---

### 7. ped — normals/colours (and hand-built UVs) exported without finiteness checks

- **Where:** `crates/asset/src/ped_assembler.rs:665-681` (vertex serialisation), `:637-639` (only positions are validated).
- **Severity:** Low.

`write_ferge_mesh` rejects non-finite *positions* but copies normals, UVs, and colours verbatim. Parts assembled through `PedAssembler` get sanitised UVs (`:584-591`) but untouched normals/colours; a manually constructed `AssembledPed` gets no sanitisation at all.

**Evidence (probe):** head vertices with `Vec3(NaN, Inf, 0)` normals and `Vec4(NaN,0,0,1)` colours assemble as `Provided` (`missing=[]`) and export `Ok(())`; the output file contains 6 occurrences of the NaN `f32` byte pattern. Zero-length normals pass the same way.

**Fix:** validate in `write_ferge_mesh` that normals/UVs/colours are finite (returning the same style of error as positions), or sanitise at append time (replace non-finite/zero normals with `UP`, colours with `ONE`). Export-time validation is the safer net because it also covers hand-built `AssembledPed` values.

---

### 8. ped — material-only `decl` parts are discarded

- **Where:** `crates/asset/src/ped_assembler.rs:394-399` (`effective_part` requires non-empty geometry for every slot), `:457-490` (assembly), `:405` (validation).
- **Severity:** Medium.

The module docs (`:11-14`) state a decl “carries no geometry of its own” and the missing-decl fallback is material-only (`index_count=0`, `:481-489`). But a *provided* decl with no geometry is always `is_empty()` (`:261-263`), so `effective_part(Decl)` returns `None`: `validate_anatomy` reports decl missing, `assemble_complete` substitutes the decl fallback bound to the *head* texture, and the provided decl’s own texture/drawable are lost. A decl only satisfies the slot if the caller adds a dummy triangle.

**Evidence (probe):** complete ped whose decl is `PedPartMesh::new(Decl, "custom_decl", [], [], rect).with_texture("custom_decl_tex")` → `validate_anatomy()` = `Err(... missing components ["decl"])`; assembled decl binding is `drawable="decl_fallback"`, `texture="head_tex"` (the head’s), source `Fallback`. The custom decl texture never appears.

**Fix:** special-case `Decl` in `effective_part`-based logic: a provided decl part (even geometry-empty) satisfies the slot materially — bind its texture/drawable with `index_count=0`, `source=Provided`, and no `missing` entry; if it does carry a valid triangle, append geometry as today.

---

### 9. ped — UV-rect sanitisation edge semantics

- **Where:** `crates/asset/src/ped_assembler.rs:542-551` (`sanitize_uv_rect`), `:526-534` (`wrap_uv`), `:588-591` (remap+clamp).
- **Severity:** Low. No panic: sanitised rects are finite with `min ≤ max`, so the `clamp(u_min, u_max)` calls cannot panic; inverted rects are ordered, out-of-range rects clamped, NaN vertex UVs map to 0 — all verified by probe and existing tests (`:1372-1422`).

Residual surprises, all silent:

- A rect entirely outside `[0,1]` collapses to a **point**: `[2,2,3,3]` → binding `[1,1,1,1]`, every UV `(1,1)`; `[-2,-2,-1,-1]` → `[0,0,0,0]`, every UV `(0,0)`. The texture contribution of the part is destroyed with no signal (probe P7). A degenerate in-range rect `[0.5,0.5,0.5,0.5]` is likewise preserved as a point (enshrined by the test at `:1425-1436`).
- One non-finite component discards the *whole* rect including valid axes: `[NaN, 0.25, 0.5, 0.75]` → `[0,0,1,1]`, losing the valid v-range `[0.25,0.75]` (documented at `:538-539`, but per-axis handling would preserve it).
- Inverted rects are re-ordered (`[0.75,1.0,0.25,0.5]` → `[0.25,0.5,0.75,1.0]`), so a caller intending a flip loses it; vertex `(0,0)` maps to the rect minimum. This is documented normalisation, noted here only because the flip-loss is silent.

**Fix:** after ordering+clamping, if an axis has zero span *because the rect lay entirely outside the unit square or was degenerate*, expand that axis to `[0,1]` (consistent with the non-finite policy); handle non-finite components per-axis so the valid axis survives. Keep ordering, but document/test the outside-unit cases explicitly.

---

### 10. ped+ptfx — overflow arithmetic: hardened in the hot paths, silent elsewhere

- **Severity:** Low (hardening; no reachable panic demonstrated).

What is already correct:

- ptfx `f32_at` uses `checked_add` + `get` (`ptfx.rs:638-642`); `overlaps_any` saturates (`:766-771`); `PtfxCurve::byte_len` saturates (`:283-288`, tested at `:1747-1761`); `vector_record_size` range-checks before multiplying (`:530-536`, `usize::MAX` → 0, tested).
- ped index offsetting uses `checked_add` per index and drops the triangle on overflow (`ped_assembler.rs:601-607`); export converts counts with `try_from` before writing any bytes (`:627-630`). Probe with index `u32::MAX` → part treated empty → fallback, no panic.

Residual issues:

- ped `append_part`: `first_index` saturates to `u32::MAX` (`:569`, and decl `:486`), and `written.saturating_add(3)` (`:609`) can under-report `index_count` relative to indices actually appended, so `first_index + index_count` can overflow in consumers. When `base_idx` conversion fails the part returns `binding(0)` *without appending vertices* (`:580-582`) yet still counts as `Provided` (finding 5’s pathway). The fallback helpers use unchecked `as u32`/addition (`append_cube :804,814`; `append_uv_sphere :857-859`) — safe today only because callers pass tiny hardcoded geometry (`:703-779`).
- ptfx unchecked adds that are safe only by caller invariant: `name_end = *offset + name.len() + 1` (`:809`), `name_end + phase` (`:825`), `cursor + record_size` (`:826`), `offset + record_size` (`:728`), `offset + 4 + component*4` (`:744`), `offset + 8`/`offset + 4` (`:669-670`). For names/offsets derived from a real slice these cannot approach `usize::MAX`; a hand-built name table (as in the internal test at `:1621-1624`) with a hostile offset would panic in debug / wrap in release.

Reaching the ped saturations needs >4 billion vertices / >16 GiB of indices already in memory, so this is not practically triggerable on 64-bit; it is reported because the failure mode is *silent wrong bindings* rather than an error, and `assemble_complete`/`from_image` have no `Result` channel to report it.

**Fix:** use `checked_add`/`saturating_add` for the ptfx cursor arithmetic (and slice-then-read with the `end` bound in `vector_run_at` instead of relying on the loop condition); in ped, treat base-conversion failure as “part not provided” and use `try_from` with saturation only as a last resort inside `append_cube`/`append_uv_sphere`, keeping the existing `checked_add` triangle guard.

---

## Verified clean (no finding)

- **Export header vs buffers.** `write_ferge_mesh` recomputes counts from the slices (`ped_assembler.rs:627-630`), validates index range (`:624`), multiple-of-3 (`:621`), non-empty (`:618`) *before* creating directories or the file (`:688-690`); header is 44 bytes (`:653-662`), 48 bytes/vertex, 4 bytes/index. Existing test `export_writes_a_ferge_mesh_header` (`:1280-1299`) and probe P13 (hand-built ped, header `vc=4 ic=3`, file length `44 + 4*48 + 3*4 = 248`) confirm counts match buffers. Validation failures leave no file (tests `:1302-1319`, `:1472-1507`). Bare filename export works (`create_dir_all("")` is `Ok`); empty path returns a graceful `Err`, no panic.
- **Curve scans vs name window.** `window_end` is clamped to the next recovered name, `name_end + 1024`, and `bytes.len()` (`ptfx.rs:814-816`); `vector_run_at` clamps `end` to the slice (`:717`) and its loop condition guarantees component reads stay within the record, hence within `end` (`:728`, `:744`). The internal test `channel_curve_scan_stops_at_the_next_name` (`:1613-1632`) passes. Residual heuristic limitation (not a bounds bug): the window ends at the next *recovered* name, so data after a rejected name candidate can be consumed, and a run truncated by the window at ≥3 records is reported as complete.
- **Double-reporting in `from_image`.** Claimed-range filtering (`:402-409`), `dedup_curves` (`:777-789`), and scan advancement past accepted runs (`:694-695`, `:520`) prevent the same bytes being reported as both scalar and vector in the dictionary (existing tests `:1536-1556`, `:1726-1744` pass; probe T3/T9 controls behave). Note the standalone `detect_keyframe_runs`/`detect_vector_keyframe_runs` APIs *do* both interpret the same bytes (probe T6: 2 scalar + 2 vector runs on one image) — expected for separate heuristic detectors, but callers must not merge their outputs without dedup.
- **No panics / unbounded loops on malformed bytes.** All scan loops strictly progress (cursor advances by ≥1, or past an accepted run; run lengths capped at `KEYFRAME_MAX_PAIRS = 4096`, `:78`; anchor window capped at 1024 bytes, `:83`; suffix loop bounded to 62 lengths). `assemble_effects` consumes one name/run/curve per iteration (`:909-1004`). `is_ptfx_name` indexes only after the length guard (`:540-544`). 1 MiB of zeros: scalar scan 14.4 ms, name scan 3.5 ms (release). Fuzz (above): 0 panics. The `parse` entry point is additionally bounded by the 256 MiB decompressed-image cap in `RageImage::decode` (`rage.rs:78`); the standalone scan APIs are uncapped but linear (except finding 4’s constant factor).
- **UV remap safety.** `wrap_uv` maps non-finite → 0 and preserves exact `1.0` (`:526-534`); sanitised rects are finite and ordered, so remap `clamp` cannot panic (`:588-591`). Inverted/degenerate/NaN rects and NaN vertex UVs are all handled without panic (existing tests `:1372-1436`; probe P7). Remaining issues are semantic only (finding 9).
- **Index extremes.** Part index `u32::MAX` → `is_empty` → fallback substituted, no panic (probe P12). Out-of-range triangles are dropped per-triangle with `checked_add` offsetting (`:596-610`).

## Probe index (for reproduction)

Out-of-tree crate at `%TEMP%\opencode\qa-probe` (`cargo run --release`, `--bin probe2`, `--bin probe3`):

- P1 degenerate `[0,0,0]` head; P2 NaN-position head; P3 orphan NaN / far vertices; P4 NaN normal+colour export; P5 material-only decl; P6 partial-invalid head; P7 UV rects; P10 bare/empty export paths; P12 `u32::MAX` index; P13 hand-built export header check.
- T1 `velocity_emitter` anchoring; T3 colour curve vs scalar; T6/T7/T8/T9 velocity+scalar+vector images (denormal curve); T10/T11 gap-separated A(+B)+C (stale pending); suffix-amplification timing; 3000-iteration fuzz; timing on 1 MiB zeros.
