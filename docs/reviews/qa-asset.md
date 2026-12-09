# QA Report — Asset Work (commit 419974e): PTFX + Ped Assembler

Scope: `crates/asset/src/ptfx.rs`, `crates/asset/src/ped_assembler.rs`,
`crates/asset/src/lib.rs` as merged in `419974e`
("structured PTFX rule decoding and complete ped assembly with material bindings").
Reviewer was read-only for source; the only repo file written is this report.

## Method / evidence base

- Full read of `ptfx.rs` (1502 lines), `ped_assembler.rs` (1219 lines), `lib.rs`
  (84 lines), plus the `RageImage::decode` path that `PtfxDictionary::parse` delegates to.
- Upstream suite: `cargo test -p ow-asset --lib` → **100 passed, 0 failed** (cargo exit 0).
- Adversarial harness written under `%TEMP%\opencode\qa-asset-harness\` (never in the repo),
  built against the workspace crates by path, run in **both release and debug**:
  13 probe sections + a fuzz sweep. Key outputs are quoted inline per finding.
- Fuzz sweep: 1,923 inputs total (pure random buffers of length
  0/1/3/7/15/16/17/64/255/1024/8192 ×120, byte-flip/truncation mutations of a structured
  name+float image ×600, 0x00/0xFF extremes) through `PtfxDictionary::from_image`,
  `scan_ptfx_name_pool`, `detect_keyframe_runs`,
  `detect_vector_keyframe_runs(.., 0|1|2|3|4|5|usize::MAX)` and `PtfxDictionary::parse`.
  **No panic, no hang in debug or release.** (Overflow panics would surface in debug; none did.)

Severity scale: Medium = wrong output/data corruption reachable with plausible malformed
input; Low = wrong output in edge/heuristic cases or API traps. No High (crash/OOM from
bytes) was confirmed inside the three in-scope files; the one Medium inherited issue
(INF-1) is in `rage.rs`, reachable via `PtfxDictionary::parse`.

---

## Confirmed bugs

### PTFX-1 — Vector curve run is not bounded by its anchor window; it crosses the next name
- **Where:** `crates/asset/src/ptfx.rs:706-724` (`decode_channel_curves`), `620-671` (`vector_run_at`)
- **Severity:** Medium · **Status:** Confirmed (byte-level reproduction below)
- **Evidence:** `window_end` (next name, capped at `name_end + CHANNEL_ANCHOR_WINDOW`) only
  bounds where a run may *start* (`while cursor + record_size <= window_end`, line 711).
  `vector_run_at(bytes, cursor, components)` is handed the whole image and runs until
  invalid data / EOF / `KEYFRAME_MAX_PAIRS`, so a run started just before `window_end`
  consumes bytes belonging to subsequent names and structures — contradicting the
  function's own doc comment ("the search stops at the next recovered name", lines 688-689).
  Harness §5 crafted exactly this: `"velocity\0"` at 0, records at 12, and a second valid
  name chunk `"ABcD"` embedded at offset **32** inside a value float
  (`f32::from_le_bytes(*b"ABcD") = 909.03`, finite and ≤1e6; preceding float made subnormal
  so its top byte is `0x00` and terminates the chunk before `A`):

  ```
  name pool = ["velocity", "ABcD"]
  curve channel=Velocity comps=3 records=5 byte_len=80
      times=[0.0, 1.469368e-39, 1.0, 1.5, 2.0]     <- spans bytes 12..92, window_end was 32
  effect Some("ABcD") emitters=0                  <- name bytes were ALSO consumed as curve data
  ```

  Consequences: (a) misattribution — bytes of the next name/effect are reported as curve
  samples; (b) legitimate scalar runs overlapping the over-long claimed range are silently
  dropped by the dedup filter (`ptfx.rs:371-378`); (c) two anchored curves can overlap each
  other (curve-curve dedup does not exist; only scalar-vs-curve is filtered), i.e. double
  reporting of the same bytes; (d) wasted work — up to 4096 records read per channel name
  regardless of window size.
- **Fix:** pass `window_end` into `vector_run_at` (e.g. `vector_run_at(bytes, cursor, comps, window_end)`)
  and stop the run at the window end; additionally clamp `claimed` ranges to the window.
  Add a regression test mirroring §5.

### PTFX-2 — Assembly blindly concatenates runs onto the pending rule (non-monotone times; scalar+vector co-attachment)
- **Where:** `crates/asset/src/ptfx.rs:826-848` (scalar attach), `849-868` (curve attach), `775-875` (`assemble_effects`)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** every scalar run that follows a rule with no intervening name is
  `extend`ed onto that rule's `keyframes` (line 830-832) with no monotonicity check across
  the seam. Each run individually starts at t=0, so the merged "curve" restarts time.
  Harness §4 (`ped_foot_dust` + two disjoint scalar runs, no name between):

  ```
  rule name=None keyframe times=[0.0, 0.5, 1.0, 0.0, 0.5, 1.0]
  ```

  Any consumer assuming the documented strictly-increasing invariant of a keyframe run
  (interpolation, binary search, dt division) gets negative/zero dt at the seam.
  Related (§12): a scalar run *preceding* an anchored vector curve inside the same anchor
  window is not suppressed (it doesn't overlap the curve), so one rule ends up with both
  interpretations of neighbourhood data — `rule Some("velocity") scalar_kf=3 curves=1` —
  even though the scalar bytes are most plausibly unrelated preceding data.
- **Fix:** start a fresh unnamed rule per scalar run instead of extending the pending rule
  (or extend only if the seam continues the run: `first.time > last.time` and gap ≤ limit);
  when a rule receives its first vector curve, drop/ignore scalar keyframes already attached
  from the same window, or attach post-curve scalars only. Document the invariant on
  `PtfxRule::keyframes`.

### PTFX-3 — Anchored vector scan misses records stored immediately after the name (alignment anchoring)
- **Where:** `crates/asset/src/ptfx.rs:701,710` (`name_end`, `align4(name_end)`), `674-676`
- **Severity:** Low · **Status:** Confirmed
- **Evidence:** the anchored scan starts at `align4(offset + name.len() + 1)` and steps by 4,
  and the scalar scanner also only tries absolute 4-aligned offsets (`605-617`). Records
  packed directly after the NUL terminator (no padding) are therefore invisible.
  Harness §6: `"velocity\0"` + records at offset 9 → `curves=0 rules=1 keyframes_per_rule=[0]`;
  identical records padded to offset 12 (control) → `curves=1`.
  The module docs call scalar runs "aligned", but the vector-anchor description (lines 40-46)
  never states the padding requirement, so this is silent data loss for a plausible layout.
- **Fix:** try all four alignment phases in `[name_end, align4(name_end)+4)` as scan starts
  (step 4 within each phase), bounded by `window_end`. Cheap: window is ≤1024 bytes.

### PTFX-4 — Name-pool scan only accepts whole NUL-delimited chunks (prefix byte or >64-byte chunk hides a valid name)
- **Where:** `crates/asset/src/ptfx.rs:535-552` (`scan_names_with_offsets`), `508-532`
- **Severity:** Low · **Status:** Confirmed (heuristic recall)
- **Evidence:** the candidate is the entire chunk between NULs from the previous chunk end.
  A single non-NUL prefix byte (length/hash byte) glued to a name, or a valid name at the
  tail of a >64-byte alphabetic chunk, is rejected wholesale and the cursor jumps past the
  NUL, losing the suffix:
  ```
  pool([0x01]velocity\0) = []        pool(70*'a'+velocity\0) = []
  ```
  (harness §7). In real heap images, name strings are routinely preceded by non-NUL pointer/
  length bytes without an intervening NUL, so anchored curves (PTFX-3's mechanism) never fire.
- **Fix:** scan for maximal `[A-Za-z0-9_]` runs inside each chunk and test each run (and
  suffixes up to `MAX_NAME_LEN`) with `is_ptfx_name`, recording the run's own offset.
  At minimum, also test the chunk suffix starting at the first ASCII letter.

### PTFX-5 — Channel classification priority is order-dependent in surprising ways
- **Where:** `crates/asset/src/ptfx.rs:84-111` (substring priority), `151-158` (first token wins), `205-214` (channel beats emitter)
- **Severity:** Low · **Status:** Confirmed
- **Evidence:** (harness §8)
  ```
  velocity_emitter -> Rule(Velocity)      smoke_emission -> Rule(EmissionRate)
  sizecolour -> Color, coloursize -> Color, emissionvelocity -> Velocity
  ```
  CamelCase compounds let the fixed substring priority in `channel_for_token`
  (lifetime > velocity > emission > colour > size > rotation) override token position, and
  `classify_ptfx_name` lets any channel token beat the `emitter` marker, so an emitter named
  e.g. `velocity_emitter` opens a *rule* on the current emitter instead of a new emitter.
  This is partly documented ("Channel words win", line 203), but the substring priority
  (lines 93-104) is not.
- **Fix:** evaluate the emitter marker before channel words when the name contains
  `emitter`, or document the priority table at `channel_for_token`; for compounds, pick the
  keyword occurring earliest in the token rather than a fixed priority list.

### PED-1 — Atlas UV rect is not sanitized: inverted rect maps UVs outside the atlas, NaN/Inf rect poisons all UVs
- **Where:** `crates/asset/src/ped_assembler.rs:509-517` (`append_part`), `486-494` (`wrap_uv`), `538` (binding rect verbatim)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** span is computed as `(u_max - u_min).abs().max(1e-5)` and applied from
  `u_min`, while the binding reports the rect verbatim. `wrap_uv` sanitizes *vertex* UVs but
  the rect path has no finite/range validation anywhere (`PedPartMesh` fields are pub;
  `new`/`for_component` don't validate either). Harness §1/§2:
  ```
  inverted rect [0.75,0.5,0.25,1.0] uv.x = [0.75, 1.25, 1.25, 0.75]   (>1.0, outside rect [0.25,0.75])
  zero-span rect uv.x = [0.5, 0.50001, ...]                          (exceeds the degenerate rect)
  u_min=NaN  -> all 4 head UVs NaN; binding uv_rect = [NaN, 0.0, 0.5, 0.5]
  u_max=Inf  -> uv.x = [NaN, inf, inf, NaN]                          (0 * Inf = NaN)
  u_max=NaN  -> binding uv_rect contains NaN (vertices silently collapse to 1e-5 span)
  ```
  Inverted rects produce UVs up to `u_min + span` (here 1.25 — bleeding into neighbouring
  atlas tiles), and the recorded `uv_rect` doesn't describe where the vertices actually map.
- **Fix:** normalize once in `append_part` (and ideally in constructors): reject or swap
  inverted spans, replace non-finite rect components with a safe default (e.g. full
  `[0,0,1,1]`), clamp the rect to `[0,1]`, use the *signed* span (no `.abs()`), and store the
  normalized rect in the binding so it always matches the remapped vertices. Clamp final
  UVs into the normalized rect as a belt-and-braces step.

### PED-2 — Partial or fully out-of-range index buffers suppress the fallback and report a "complete" ped
- **Where:** `crates/asset/src/ped_assembler.rs:253-255` (`is_empty`), `366-371` (`effective_part`), `419-431` (provided branch), `522-532` (`chunks_exact` + range drop)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** `is_empty()` is `vertices.is_empty() || indices.is_empty()`. A part with
  vertices and 1–2 indices (incomplete triangle, dropped by `chunks_exact(3)`) or with all
  indices out of range (dropped at line 523-525) counts as "present": `effective_part`
  returns it, `assemble_complete` takes the Provided branch, never pushes the slot to
  `missing`, and never generates the fallback — yet the binding has `index_count = 0`.
  Harness §3 (all other required slots valid quads):
  ```
  single-index vec![0]:  missing=[] is_complete=true head source=Provided index_count=0
  all-OOB vec![9,9,9]:   missing=[] is_complete=true head source=Provided index_count=0
  two-index vec![0,1]:   missing=[] is_complete=true head source=Provided index_count=0
  ```
  So `AssembledPed::is_complete()` (line 280-282) is true for a ped whose head renders
  nothing. Code-traced corollary: such a head still sets `head_texture` (lines 426-428
  unconditional on `index_count`), so a fallback `decl` binds to a texture whose geometry
  contributed zero triangles. Orphan vertices are also pushed (line 518) and pollute
  `bounds()`/export.
- **Fix:** decide Provided-vs-Fallback on *renderable* geometry: pre-check
  `part.indices.chunks_exact(3).any(|t| t.iter().all(|i| (*i as usize) < part.vertices.len()))`
  in `effective_part`/the slot loop (fix `is_empty` to mean "no complete in-range triangle"),
  or make `append_part` report `written` and have the caller substitute the fallback and
  roll back the orphan vertices when `written == 0`.

### PED-3 — NaN vertices: `bounds()` returns NaN/inverted results; `.bin` header can contain ±Inf bounds
- **Where:** `crates/asset/src/ped_assembler.rs:297-310` (`AssembledPed::bounds`), `551-561` (`write_ferge_mesh`)
- **Severity:** Medium · **Status:** Confirmed
- **Evidence:** both use `f32::min/max` accumulation, which silently *ignores* NaN when a
  finite value exists, but degenerates when none does. Harness §11:
  ```
  all-NaN bounds = Some((Vec3{NaN,NaN,NaN}, Vec3{NaN,NaN,NaN}))
  first-NaN-then-finite bounds = Some((1,2,3),(1,2,3))      <- NaN silently ignored
  export header bmin=(inf,inf,inf) bmax=(-inf,-inf,-inf)    <- inverted, written to file
  ```
  The exported `FERGEMSH` header (lines 563-574) then carries inverted infinite bounds to
  whatever consumes the `.bin` (frustum culling/extents become NaN). Position finiteness is
  never checked on ingest (`append_part` copies positions verbatim, line 514) — unlike UVs,
  which `wrap_uv` sanitizes.
- **Fix:** skip non-finite positions in both accumulations; if no finite vertex remains,
  `bounds()` returns `None` and `write_ferge_mesh` returns `Err`. Consider sanitizing or
  rejecting non-finite positions/normals/colors in `append_part` for consistency with UVs.

### PED-4 — Fallback `decl` binding shares `first_index` with the next slot; drawable naming is inconsistent
- **Where:** `crates/asset/src/ped_assembler.rs:438-452` (decl fallback), `683-690` (other fallbacks)
- **Severity:** Low · **Status:** Confirmed
- **Evidence:** the material-only decl gets `first_index = indices.len() as u32`,
  `index_count = 0` — the exact offset where the *next* real slot (Teeth) starts writing.
  Harness §9 (empty assembler):
  ```
  Decl  first=288 count=0  src=Fallback tex=ped_head_fallback drawable=empty_decl_fallback
  Teeth first=288 count=36 src=Fallback tex=ped_teef_fallback  drawable=teef_fallback
  ```
  A consumer slicing `indices[first .. first+count]` is fine, but any consumer assuming the
  bindings partition the buffer in order (or asserting strictly increasing `first_index`)
  breaks. Also decl's drawable is `"{character}_decl_fallback"` (line 445) while every other
  fallback is `"{component}_fallback"` (line 685).
- **Fix:** document explicitly that zero-count bindings share the next slot's `first_index`
  (and add a test), or order bindings so the invariant is stated; unify the drawable naming.

### PED-5 — `assemble()` / `PedAssembler::export_ferge_bin` silently diverge from `assemble_complete()`; "last wins" doc is inaccurate for empty parts
- **Where:** `crates/asset/src/ped_assembler.rs:394-406` (`assemble`), `479-482` (export via `assemble`), `355-371` (`part` vs `effective_part`), `408-410` (doc)
- **Severity:** Low · **Status:** Confirmed
- **Evidence:** `assemble()` stitches *every* added part in insertion order (duplicates
  included), and `PedAssembler::export_ferge_bin` uses it; `assemble_complete()` dedups
  last-non-empty-wins and adds fallbacks. Harness §10 (7 required quads + 1 extra head):
  ```
  assemble(): verts=32 indices=48 | assemble_complete(): verts=28 indices=42
  ```
  Same assembler exports two different meshes depending on entry point (`AssembledPed::export_ferge_bin`
  at line 313 uses the complete assembly). Separately, `assemble_complete`'s doc says
  "last one wins" but an empty last part does **not** win (`effective_part` skips empties,
  lines 366-371) while `part()` (lines 355-360) returns that empty part — so
  `assembler.part(Head).name` can name a drawable that no binding/geometry came from
  (upstream test at lines 998-1000 enshrines this divergence without flagging it in docs).
- **Fix:** make `PedAssembler::export_ferge_bin` export `assemble_complete()` (or rename
  `assemble()` to `assemble_all_parts` and warn loudly); correct the doc comment to
  "last *non-empty* part wins" and note `part()` vs `effective_part()` divergence.

---

## Inherited issue (reachable via PTFX, not in the 419974e diff)

### INF-1 — Unbounded decompression in `PtfxDictionary::parse` (decompression bomb), both inflate attempts always run
- **Where:** `crates/asset/src/ptfx.rs:362-365` → `crates/asset/src/rage.rs:294-326` (`inflate_resource_body`, lines 297-298)
- **Severity:** Medium · **Status:** Confirmed by code inspection (not executed — would OOM the test host)
- **Evidence:** `RageImage::decode` calls `miniz_oxide::inflate::decompress_to_vec(body)`
  **and** `decompress_to_vec_zlib(body)` with no output cap, keeping both allocations when
  both succeed, and only *after* full inflation checks the page-size multiple
  (`rage.rs:317-324`). A small crafted RSC7 with a highly compressible body expands without
  bound before any limit is consulted; `PtfxDictionary::parse` inherits this unchanged.
  (`rage.rs` was not touched by 419974e — the diff is only the three in-scope files.)
- **Fix:** use a limited/streaming inflate (e.g. miniz_oxide's limit-aware or incremental
  decompressor) with a sane ceiling for RAGE images, try the zlib fallback only if raw
  DEFLATE fails, and reject oversize output before allocating the second candidate.

---

## Hardening ideas (not confirmed reachable from malformed bytes today)

### H-1 — u32 truncation/overflow in ped stitching and export header (ped_assembler.rs:507, 521/530, 567-568)
`base_idx = out_verts.len() as u32` (507), `base_idx + triangle[i]` (527-529, panics in debug /
wraps in release), `written += 3` (530), and header counts `verts.len() as u32` /
`indices.len() as u32` (567-568) all truncate or wrap past 2^32. Reaching this needs ≥2^32
vertices (≈192 GiB at 48 B/vertex) — OOM long before overflow on any real host — so this is
defense-in-depth only. Fix: `u32::try_from(len)` with an `Err`/fallback path at export, and
`checked_add` for `written`; assert `base_idx.checked_add(max_index)` in `append_part`.

### H-2 — Unchecked arithmetic on public invariants in ptfx (ptfx.rs:259-261, 555-558, 674-676, 679-684)
`PtfxCurve::byte_len()` multiplies `keyframes.len() * (1 + components) * 4` where both
`components` (pub `u8`, up to 255) and `keyframes` (pub `Vec`, `values.len()` unconstrained)
are caller-constructible without the internal ≤4-components / ≤4096-records invariants —
on a 32-bit target a few million records overflow `usize` (debug panic / release wrap).
Internally produced curves are safe (components 3–4, ≤4096 records, spans within the image),
and `f32_at` (`offset + 4`), `align4`, `overlaps_any` (`start + len`, `other_start + other_len`)
only ever see offsets bounded by `bytes.len()`. Fix: `checked_mul`/`saturating_mul` in
`byte_len`, `checked_add` in `f32_at`/`align4`/`overlaps_any`, and a `PtfxCurve::new`
validating constructor (or document the invariant). Also note `byte_len` is what the
scalar-dedup filter trusts (lines 371-378) — a wrapped length would silently disable dedup.

### H-3 — Export path trusts pub fields; invariants only hold for assembler-produced data (ped_assembler.rs:264-315, 546-605)
`AssembledPed`/`PedPartMesh` fields are all `pub`, so a hand-built `AssembledPed` can export
an index count not divisible by 3, out-of-range indices, or counts that disagree with the
buffers — `write_ferge_mesh` validates only non-emptiness (547-549). Via the assembler APIs
the invariants hold (per-part range check at 523-525, `chunks_exact(3)` at 522). Fix: validate
in `write_ferge_mesh` (`indices.len() % 3 == 0`, every index `< verts.len()`,
`u32::try_from` both lengths) and return `Err` instead of writing a corrupt header. Similarly,
`PedMaterial::new("")` yields an empty texture name that propagates into bindings, and
`fallback_part` returning `None` for a required slot would be silently skipped after
`missing.push` (lines 436, 455-466) — currently unreachable (all required non-decl slots have
fallbacks), but fragile; add a debug assert.

### H-4 — Curve-curve overlap dedup absent beyond PTFX-1
`from_image` dedups scalar runs against claimed curve ranges (371-378) but never curve-vs-curve.
Once PTFX-1's window bound is enforced, anchored windows are disjoint by construction
(`window_end` = next name), so overlap becomes unreachable; a belt-and-braces overlap filter
mirroring the scalar one would protect against future anchoring changes.

---

## Verified non-findings (checked, no defect)

- **Parser loops terminate.** `scan_names_with_offsets` advances `cursor += end + 1` (≥1);
  scalar/vector scanners advance +4 or by a found run (≥3 records); `vector_run_at` is capped
  at `KEYFRAME_MAX_PAIRS`; `decode_channel_curves` steps 4 within a ≤1024-byte window;
  `assemble_effects` increments exactly one index per iteration. Worst-case work is large-input
  linear-ish: failed run attempts break within <3 records (a ≥3-record attempt *succeeds* and
  the scanner skips past it), so quadratic rescanning was not constructible. Fuzz sweep (above)
  found no hang/panic.
- **`detect_vector_keyframe_runs(bytes, usize::MAX)` is safe** — range-checked before any
  `components + 1` arithmetic (`ptfx.rs:499-505`); covered by upstream test and fuzz.
- **NaN/non-monotone handling in scanners is correct:** `is_plausible_keyframe` (561-566)
  and `vector_run_at` value/time checks reject NaN/Inf; `continues_run` (569-571) enforces
  strictly increasing times with ≤600 s gaps; first-time must be in `[0, 1e-3]` (NaN fails
  the range test). The defects are in *assembly* (PTFX-2), not detection.
- **Scalar-vs-vector dedup for exact overlaps works** (`from_image`, 371-378): a scalar run
  fully inside a claimed curve range is dropped (upstream test `from_image_does_not_report_a_curve_as_a_scalar_run_too` passes).
- **Assembly `pending` indices cannot go stale:** effects/emitters/rules are append-only, and
  `pending` is cleared on Effect/Emitter names (lines 814, 821); no panic path found via
  fuzz or code inspection. Misattachment is semantic (PTFX-2), not memory safety.
- **Ped index stitching is range-safe for reachable sizes:** out-of-range triangles dropped
  per-triangle (523-525), orphan indices never emitted; `chunks_exact(3)` prevents partial
  triangles reaching the buffer (the flip side is PED-2).
- **Bare-filename export works:** `export_ferge_bin(Path::new("qa_bare_export.bin"))` →
  `Ok(())` (harness §11; `create_dir_all("")` is tolerated) — checked because
  `path.parent().unwrap_or(Path::new("."))` (line 600) looked suspicious.
- **`lib.rs` exports are consistent:** all new ptfx/ped items are re-exported (lines 65-73),
  nothing stale or missing found.
- **Head→decl texture chaining works in the normal paths:** provided head (426-428) and
  fallback head (462-464) both set `head_texture` before `Decl` is processed (canonical order
  `Head, Decl, …`); the PED-2 corollary (zero-triangle head still chaining) is the only flaw found.

## Reproduction artifacts

- Harness: `%TEMP%\opencode\qa-asset-harness\src\main.rs` (sections §1–§13 quoted above),
  runnable with `cargo run` / `cargo run --release` in that directory. Not committed (per mission).
- Upstream: `cargo test -p ow-asset --lib` → 100 passed (exit 0). Note the new defects are
  outside upstream test coverage: no test uses an inverted/NaN atlas rect, a part with
  <3 indices or all-OOB indices under `assemble_complete`, two scalar runs under one rule,
  a vector run crossing a following name, unaligned-after-name records, or NaN positions
  in `bounds()`/export.
