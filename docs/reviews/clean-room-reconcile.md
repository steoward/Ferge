# Clean-room reconciliation log — `docs/RAGE_FORMAT_NOTES.md`

Reconciler: Ferge swarm documenter subagent, HEAD `eb95f91`.
Owned files only: `docs/RAGE_FORMAT_NOTES.md` (edited) and this log.
No source, Cargo, README/COMPARISON or other docs were modified.

## Method and evidence base

Every claim in `docs/RAGE_FORMAT_NOTES.md` was checked item-by-item against:

1. **Code** (`crates/asset/src/rage.rs`, `crates/asset/src/rsc7.rs`,
   `tests/rage_real_assets.rs`, `tools/blender_mcp/blender_addon/ferge_gta_pipeline.py`)
   — file:line citations are given per change below.
2. **Executed tests with the local asset tree present**
   (`game/assets/...` exists on this machine, so the real-asset tests ran
   for real rather than skip-passing):
   - `cargo test --test rage_real_assets` — **11 passed, 0 failed**.
   - `cargo test -p ow-asset --lib` (filtered: `real_`,
     `vertex_declaration_is_read`, `declaration_nibbles`, `gta_v1_flag`,
     `bc7_matches`) — **12 passed**. Note: `real_bc7_texture_decodes_if_present`
     printed `SKIP: no readable BC7 texture in the sampled local .ytd
     resources (17 files sampled)` and passed by skipping.
3. **Read-only probe** (throwaway Python in `%TEMP%\opencode\`, never in the
   repo; mirrors `rage.rs` raw-DEFLATE + `0x50000000`/`0x60000000`
   resolution; only scalar fields/names quoted here) over:
   `w_ar_carbinerifle.ydr`, `cs_brad/head_000_r.ydd`,
   `cs_brad/head_diff_000_a_whi.ytd`, `player_zero.yft`, plus header-only
   reads of all seven §2 table files (all copies of `head_000_r.ydd` /
   `uppr_000_u.ydd` under `game/assets/`).
4. **`docs/re/format-gaps.md`** as the cited data source for corpus claims
   (254 vertex declarations, 78 shader entries, 60 drawables) that were
   spot-checked rather than re-derived in full.

DOC-7 note: the owned file contains **no** throughput figures (grep for
`throughput|MB/s|fps|measured`: no matches). The GTA/RAGE "measured"
numbers flagged by DOC-7 live in `BENCHMARKS.md`/`README`, which are
outside this task's ownership and were not touched.

## DOC-5 item-by-item verdicts (clean-room.md)

| Item | Verdict |
| --- | --- |
| (a) shader group `+0x08` / box-max `+0x38` in code | **Already correct in doc §3** (`rage.rs:724,728`); re-verified by probe (carbine sentinels `0x7F800001` at `+0x34`/`+0x44`, box-max z at record `+0x40`). No change except R-04. |
| (b) §4 superseded by §7 | **Already fixed in doc** (single corrected §4 table; §7 cross-refers). But the §4 paragraph describing `parse_shader_group` was stale → R-08. |
| (c) BC7 fully decoded | **Already stated**; decode list incomplete → R-17. |
| (d) `split_segments()` legacy / flat image in `rage.rs` | **Already correct in doc §2**; verified `rsc7.rs:1-27,1035-1043`, `rage.rs:172-194,347-378`. No change. |
| (e) fixed `0xF0` texture-name pool unused | **Already withdrawn in doc §7**; `RageTextureDictionary::parse_at` follows pointers (`rage.rs:1167-1240`). No change. |
| (f) transform `(x, z, -y)` | **Already correct in doc §8**; verified `ferge_gta_pipeline.py:956`. Label strengthened → R-18. |
| (g) `.ydd` probing heuristic; skeleton/bounds not read | **Already correct in doc §3** (`rage.rs:878-884,865-938`); probe confirmed first-win slot `0x50` on `cs_brad/head`. Skeleton-pointer sentence relabelled → R-06. |
| (h) skeleton scale/sibling hardcoded | **Stale in doc**: scale is now read+validated, sibling still hardcoded → R-13/R-20. |
| (i) `gr::VertexDeclaration` asserted in code, "unknown" in doc | **Stale in doc**: code now implements the probed encoding with tests; doc's "provisional/disagree" text described superseded code → R-10/R-11. |

DOC-6 (preamble overclaim): already softened with per-section labels and
the skip-pass caveat before this pass; the
`[unverified - inference]` label was added (R-01).
DOC-9 (Blender inference): channel-mask/clip claims relabelled (R-15),
axis table relabelled as convention (R-18).

## Changed claims (old → new, with evidence)

### R-01 — Preamble: added `[unverified - inference]` label (DOC-6)
- New: fourth label bullet defining claims that could not be checked
  against local code/files in this reconciliation.
- Evidence: task rule + `docs/reviews/clean-room.md` DOC-6.

### R-02 — §1 tool versions relabelled as not re-verified
- Old: table of REA/Ghidra/Python/Blender versions under a plain
  "[observed once]" status.
- New: status notes versions are as recorded at investigation time, not
  re-run; only local paths and `GTA5.exe` size (54,386,152 bytes,
  `Get-Item` on `D:\Games\Grand Theft Auto V\GTA5.exe`) spot-checked.
  Ghidra dir `D:\Tools\ghidra_12.1.4_PUBLIC` exists. Local Python is
  3.14.6 (doc records 3.13) — left as historical record with the caveat.
- Evidence: shell `Test-Path`/`(Get-Item …).Length`, `python --version`.

### R-03 — §2: all 7 table rows re-verified; copy ambiguity + alt magic
- Probe (header + inflate, read-only): `player_zero.yft`
  `0xA0000180/0x20000000/0x18000`, `cs_brad.yft` `0xA0041080/…/0x14000`,
  `policeold1.yft` `0xA01612A3/…/0x2B0000`, `w_ar_carbinerifle.ydr`
  `0xA0020011/0x50000000/0x44000`, `rancherxl.yft`
  `0xA3162A12/…/0x1AE000` — all match the doc exactly.
  `head_000_r.ydd` `0xA0001042/0x50000065/0x6A0000` and `uppr_000_u.ydd`
  `0xA1020831/0x50000094/0x2EE000` match only the `peds_loose/player_zero/`
  copies; the `cs_brad` copies have different flags/sizes (probe listed
  all 5 copies of each name). Doc now says so.
- Also verified: alternative magic `0x07435352` accepted
  (`rage.rs:40-41,141-144`) — added to doc.

### R-04 — §3 `+0x48` "bound pointer" → `[unverified - inference]`
- Old: `| +0x48 | u64 | bound pointer |` (asserted role).
- New: pointer slot labelled unverified; nothing in `rage.rs` reads
  `+0x48` (no such constant in `drawable_layout`, `rage.rs:720-731`).
  Probe: value resolves inside the carbine image; role not established.

### R-05 — §3 dictionary `hashes` array at `+0x20` scoped to code reality
- Old: presented both arrays flatly; parenthetical noted parser reads
  only entries.
- New: marked [observed once] (probe: resolves, count/capacity 1 in
  `cs_brad/head_000_r.ydd`) with explicit "semantics not exercised by the
  code" (`rage.rs:837-861` reads only `+0x30`/`+0x38`).

### R-06 — §3 `grmDrawable +0x18` "skeleton pointer" → `[unverified - inference]`
- Old: "A skeleton pointer sits at `+0x18` in the layout…".
- New: pointer value exists and resolves (probe, `cs_brad/head`), but the
  skeleton role is unverified; ped parser reads neither skeleton nor
  bounds from `grmDrawable` (`rage.rs:865-938`).

### R-07 — §3 buffer-stride "assuming padding" claim removed (stale)
- Old: "The code trusts a larger buffer stride over a smaller declared
  one, with a comment assuming padding…".
- New: buffer stride wins for stepping, channel offsets stay
  declaration-derived, surplus = undecoded channels, "not assumed
  padding" (`rage.rs:2065-2070,2090-2092`); authoritative-count and
  index-width claims now cite `rage.rs:2046-2063,2349-2352`.

### R-08 — §4 `parse_shader_group` "contiguous run" claim removed (stale)
- Old: "`rage.rs::parse_shader_group` instead reads each pointer as a
  contiguous run of 48-byte entries — … then runs past them."
- New: code reads count u16 at group `+0x18` (fallback 8, cap 64), each
  slot one independent 48-byte entry, bad slots skipped
  (`rage.rs:1897-1968`); legacy `rsc7.rs:958-1005` same.
- Probe corroboration: carbine group count=3; entries at image offsets
  `0x41610/0x41640/0x41670`, name hashes
  `0x5FF02C23/0x1C1C2570/0x5FF02C23` (LOD0=LOD2), file hash
  `0xC4603DDD`, param counts 16/12/16, tex counts 6/3/6, `+0x0C`=0,
  `+0x12`=`0x8000`, `+0x20`=1/4/1 — matching doc §4 and tests
  (`rage_real_assets.rs:151-183`, `rage.rs:4152-4173` — test passed).

### R-09 — §4 struct field-name discrepancy noted (verified addition)
- `RageShader` names `+0x0C` "flags" and `+0x11/+0x12`
  "bucket/unknown_u16" (`rage.rs:672-689,1947-1953`); `+0x0C` is 0 in all
  78 corpus entries (probe: 0 in 3 carbine + 1 ped entries), so the doc
  table's padding/reserved reading stands. Added as a caution paragraph.

### R-10 — §5 status rewritten (provisional → implemented+tested)
- Old: declaration-record encoding "is **provisional** [observed once…]".
- New: implemented in `rage.rs` with unit tests (vb+0x30 pointer,
  bit-indexed nibbles, `0x405F`) + real-asset ped test
  (`rage.rs:3325-3420,4083-4150`); 254-record corpus remains the
  [observed once] base (`docs/re/format-gaps.md` §2). GTAV1-XML claim
  redfixed as original-investigation [observed once] citing
  `format-gaps §2.4`. All cited tests passed in this run.

### R-11 — §5 "two places disagree" subsection rewritten (DOC-5(i))
- Removed assertions (described superseded code): `rage.rs` reads
  geometry+0x30; sequential nibble cursor; `0x0059` hardcoded fallback;
  "always falls back"; "treat as provisional pending a reader fix".
- New: both readers read vertex-buffer+0x30 and index nibbles by
  semantic bit (`rage.rs:2075-2077,569-601`; `rsc7.rs:886,929-946`);
  `gta_v1()` flags are `0x405F` (`rage.rs:532-561`, unit test
  `rage.rs:3401-3420` passed); fallback only with no pointer, or
  unreadable decl + 60-byte stride (`rage.rs:2078-2088`). Kept the one
  true caveat: `rsc7.rs` synthetic writer puts count byte at `vd+0x06`
  (`rsc7.rs:1292`), disagreeing with observed `+0x07`.
- Probe corroboration (ped): geometry+0x30 = 0; vb stride 72; decl at
  vb+0x30: flags `0x40FF`, stride 72, count byte `+0x07`=9, packed
  `0x7755555555996996` — exactly the doc's "findings" paragraph.

### R-12 — §6 status: bind scale upgraded to test-verified
- Old: "bind scale [observed once]".
- New: translations/scales/quaternions [test-verified] when assets
  present (`rage_real_assets.rs:308-355`; `rage.rs:4175-4224` asserts
  every scale = `(1,1,1)` via the `+0x10` read — passed).

### R-13 — §6 parser paragraph: scale-hardcoded claim removed (DOC-5(h))
- Old: parser "**discards** the rest by hardcoding: `scale = Vec3::ONE`
  (the `+0x10` field is never read), `sibling_index = -1`, `channel_mask = 0`."
- New: scale read at `+0x10` and validated (`rage.rs:2584-2593`); only
  `sibling_index = -1` and `channel_mask = 0` remain hardcoded
  (`rage.rs:2602-2603`). Probe: all 353 recovered `player_zero` bone
  scales are `(1,1,1)` — value coincidentally matches the old claim,
  mechanism does not.
- Table rows `+0x24` ("zero/unknown") and `+0x38` ("high 16 = ordinal")
  relabelled: not read by parser; `+0x38` claim `[unverified - inference]`.
- Bone-pool wording corrected: `scan_bone_names` scans NUL-separated
  strings in the flat image (`rage.rs:2718-2739`), not specifically a
  "system segment" pool. 353-record count re-verified by probe mirroring
  `recover_bone_array`+`walk_bone_array` (tests assert ≥300).

### R-14 — §6 bone naming families: examples re-verified (no text change)
- Probe: all doc examples present as strings in the decompressed
  `player_zero.yft` image (`FACIAL_skull`, `IK_Root`, `PH_L_Hand`,
  `MH_L_ShirtFront`, `SM_LifeSaver_Front`, `SPR_BackStraps_SpecOPs`,
  `RB_L_ArmRoll`, `FX_Light_Switch`, `Bag` ×6, `Harness_` ×6, `Trap_` ×4;
  finger examples `00/11/12/20/22/30/32/40/42` all present).

### R-15 — §6 channel mask → `[unverified - inference]` convention (DOC-9)
- Old: "The Blender pipeline uses the documented per-bone channel table…".
- New: explicitly a Blender documented convention
  (`ferge_gta_pipeline.py:68-77,321-325`; constants also at
  `rage.rs:2382-2394`), with **no evidence** it (or any mask) is stored
  in the 80-byte record; parser hardcodes 0. Blender clip-payload claims
  (`ferge_gta_pipeline.py:644-693`) inherit the label; real clip layout
  status points to `format-gaps §1` / doc §9.

### R-16 — §7 ShaderGroup record naming removed (unverified)
- Old: "`{ vft, refcount, textureDictionary u64 at +0x08, … }`".
- New: only the three code-read fields with citations
  (`rage.rs:866-877,1908-1918`); leading-field names "not established".
  Probe: embedded dict pointer at group+0x08 resolves; 10 textures
  decoded by the probe mirror with the doc's stated names/dims/formats
  (`head_normal_000` 1024² DXT1, `head_spec_000` 512² DXT5,
  `head_wrinkle_a/b`, six `head_wrinkle_mask_*`) — that sentence verified.

### R-17 — §7 record/decode lists corrected to code
- `+0x54` depth: now "not read by the parser (value 1 in every probed
  record)" — probe: 1 in all 10 embedded + 1 loose records.
- Dictionary `+0x20` row: noted parser reads only the `+0x30` array
  (`rage.rs:1167-1240`).
- Supported decodes: added **ATI1/BC4, ATI2/BC5, A1R5G5B5** (were
  omitted); dispatch cite `rage.rs:994-1066`. BC7 parenthetical made
  precise: no real-BC7 assertion in `rage_real_assets.rs`; the
  `rage.rs` unit test skipped in this run (no BC7 texture in sample).
- Loose `.ytd` example re-verified by probe exactly:
  `head_diff_000_a_whi` 1024×1024, 9 levels, DXT1 (`0x31545844`),
  stride 512, 699,048 bytes.

### R-18 — §8 axis table labelled convention (DOC-9)
- Status now: exporter transform verified by reading
  `ferge_gta_pipeline.py:956` (not executed; `import bpy` fails outside
  Blender); axis table is a pipeline convention,
  `[unverified - inference]` as a claim about internal game frames.
  Body sentence hedged ("By this convention table…").

### R-19 — §9 residuals updated
- Skeleton bullet: "hardcodes mask 0, scale `ONE` and sibling −1" →
  mask 0 + sibling −1 only; scale read from `+0x10` (R-13).
- Vertex-declaration bullet: removed "plus fixing `rage.rs` to the
  provisional encoding" (R-11); residuals unchanged.
- `.ydd`/`.ydr` bullet: added carbine probe finding — record behind
  `.ydr +0x00` has 0 at `+0x10` where `parse_lods` expects the LOD list
  pointer (`rage.rs:1974-1998`) — plus `+0x48`/`grm +0x18` pointer
  roles cross-ref (R-04/R-06).
- Resolved-list parenthetical "(§5, provisional)" → "(§5; residuals
  remain below)".

## Counts

Counting unit = claim groups (a bullet/table row/paragraph assertion),
enumerated above so the tally is auditable:

- **Verified and retained: 20 groups** — DOC-5(a) offsets; DOC-5(b) core
  table; DOC-5(c) BC7-full-decode core; DOC-5(d) flat vs split model;
  DOC-5(e) `0xF0` withdrawal; DOC-5(f) transform sign; DOC-5(g) heuristic
  probing core; §2 seven-file table (all rows, with copy qualifier);
  §2 version constants; §3 carbine+ped sentinels; §3 XML bounding-volume
  values; §4 carbine shader hashes/counts (3 entries, LOD0=LOD2); §5
  GTAV1 offsets vs XML; §6 353 bones/scales/quaternions; §6 naming-family
  examples; §7 embedded ped texture names/dims; §7 loose `.ytd` example;
  §7 mip-length formula; §3 index-width rule; §2 magic/page/single-DEFLATE
  container core.
- **Relabelled (kept, downgraded/named): 9** — R-02 tool versions; R-04
  `+0x48`; R-05 hashes array; R-06 `grm +0x18`; R-13 `+0x24` and `+0x38`
  rows (counted as 2 of the 9 with R-15/R-18 etc.: versions, +0x48,
  hashes, grm+0x18, +0x24, +0x38, channel mask/DOC-9, axis-table
  convention, depth-not-read note).
- **Removed or replaced as false/stale: 10** — §4 contiguous-run claim;
  §3 padding-assumption claim; §5 provisional/disagree framing;
  §5 geometry+0x30-read claim; §5 sequential-cursor claim;
  §5 `0x0059` fallback/always-fallback claim; §6 scale-never-read claim
  (body§6 and §9 bullet counted once here, listed in R-13/R-19);
  §7 `vft/refcount` naming; §9 "fixing rage.rs" clause; §9 "(§5,
  provisional)" wording.

## Could not resolve (outside ownership or missing evidence)

1. **`.ydr` LOD chain vs code**: probe shows the record behind carbine
   `+0x00` has 0 at `+0x10`, so `parse_lods` (`rage.rs:1974-1998`)
   returns no LODs via that path in this probe. Whether the pointer's
   role or the code's offset is wrong needs a code-owner follow-up;
   documented in §9, code untouched.
2. **Code-comment drift (not edited, outside ownership)**:
   - `rage.rs:20-22` module doc says a shader entry carries "the shader
     name pointer" — contradicted by `parse_shader_group`
     (`name: None`, `rage.rs:1954-1957`) and doc §4 (hash only).
   - `rage.rs:2115-2116` doc comment describes the declaration as
     "`u16` channel count" after stride, vs observed count byte at
     `+0x07` (`format-gaps §2.2`); the code never reads a count field
     (`rage.rs:2131-2133`).
   - `rage.rs:1905` comment's `{file_info, count, pad, arrays}`
     segmentation overlaps the `+0x08` texture-dictionary pointer the
     ped path reads (`rage.rs:873`); doc §7 now lists only read fields.
3. **Blender `.py` claims not edited** (outside ownership): channel
   table stated as fact (`ferge_gta_pipeline.py:11,68-77`), 30 Hz clip
   convention (`:627-633`), `AnimHierarchy` payload description
   (`:651-653`). The owned doc now labels the inherited claims
   `[unverified - inference]`; the `.py` itself still overstates.
   Blender was not executed (`bpy` unavailable outside Blender), so
   exporter behaviour is verified by reading only.
4. **Tool versions** (REA 6.5.0, Ghidra 12.1.4, Python 3.13, Blender
   5.2.0 LTS): paths/size spot-checked; versions not re-run — retained
   as a labelled historical record (R-02).
5. **DOC-7 throughput figures**: none exist in the owned file; the
   flagged numbers in `BENCHMARKS.md`/`README` are outside ownership
   and unchanged by this pass.
6. **Corpus counts** (254 declarations / 78 shader entries / 60
   drawables) rest on `docs/re/format-gaps.md` [O] corpora; this pass
   spot-checked representative records (carbine, `cs_brad/head`,
   `player_zero`) rather than re-deriving the full corpora.

## Verification commands run

- `cargo test --test rage_real_assets` → 11 passed (assets present).
- `cargo test -p ow-asset --lib -- real_ vertex_declaration_is_read
  declaration_nibbles gta_v1_flag bc7_matches` → 12 passed.
- `cargo test -p ow-asset --lib -- real_bc7_texture_decodes_if_present
  --nocapture` → passed by internal SKIP (no BC7 texture in sample).
- Read-only Python probe (TEMP, scalars only) — results R-03/R-08/R-11/
  R-13/R-14/R-16/R-17 above.
