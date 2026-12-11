# Adversarial QA — merged GTA vehicle assembly (`crates/asset/src/gta.rs`, `e19e6c3`)

Scope: the vehicle-fragment pipeline added in `e19e6c3` —
`GtaVehicle::from_fragment*` / `select_lod` / `assemble_vehicle_parts` /
`to_glb` / `to_binary` (gta.rs:430-2098), the legacy `GtaVehicleModel`
`.bin`/`.glb` round-trip (gta.rs:80-270), fragment drawable scanning,
sentinel validation, LOD-list probing, the `chassis`-anchored skeleton
walk, triangle-to-bone splitting and bind-space re-expression, material
majority vote and texture pairing. Upstream `rage.rs` is cited only where
the gta.rs call site inherits its failure (geometry allocation).

No source files were modified. The only file written is this report.

## Method

- Read the full assembly path in gta.rs (lines 430-2098) plus the
  `RageImage` accessors it relies on (`rage.rs:172-313`),
  `RageGeometry::parse_at`/`read_vertices`/`read_indices`
  (`rage.rs:1723-1958`), `Transform`/`Quat` (`crates/math`) and the GLB
  reader/exporter pair (`glb.rs`, `loader.rs`).
- `cargo test -p ow-asset` — **210 passed, 0 failed** (11 in
  `gta::tests`). All findings below are behaviours the shipped tests
  cannot see, not shipped-test failures.
- Real-file tests in this environment (eprintln, `--nocapture`):
  adder — 32 parts, 16 777 tris, LOD counts `[16777, 7146, 2590, 351]`,
  63 bones, missing `[]`; policeold1 — 56 parts, 21 712 tris, LOD counts
  `[21712, 10773, 3303, 610]`, 82 bones, missing `[]`.
  The happy path on real fragments is real; every defect below is on
  malformed, variant-layout, or non-default-transform inputs.

Severity: **High** = crash/abort or wrong output on plausible malformed
inputs reaching a public parser; **Medium** = wrong results on
edge/variant but structurally legal inputs; **Low** = narrow edge,
metadata/spec-compliance or reporting issues.

**Headline:** part order and tie-breaking *are* deterministic (verified,
below), and the scan/parse paths are panic-free via `Option` accessors.
But a truncated `.bin` panics outright, a crafted fragment can force a
multi-GB allocation through the unvalidated index count, a NaN bone
quaternion sails through skeleton validation and poisons the GLB JSON,
and the bind-space math is only correct while the chassis root is
identity and every bone scale is uniform — two assumptions the code
goes out of its way to compute around, then silently relies on.

## Findings summary

| ID | Sev | Area | One-line |
|----|-----|------|----------|
| QA-GTA-01 | High | Binary round-trip | `from_binary` guard is `< 40` but the header is 44 bytes: a 40-43-byte file panics on `bytes[40..43]`; also no version/index/finite validation |
| QA-GTA-02 | High | Unbounded allocation | `parse_fragment_lods` → `RageGeometry::parse_at` allocates `Vec::with_capacity(index_count)` from an uncapped u32 header count (and 4M-vertex `with_capacity` before any image-fit check) |
| QA-GTA-03 | Medium | Skeleton walk | NaN quaternion passes the length check (`NaN > 0.01` is false), poisons world transforms, GLB emits bare `NaN` (invalid JSON) |
| QA-GTA-04 | Medium | Bone-space math | Chassis-relative transforms: chassis part discards `chassis_world` while wheels/extras invert it, so local vertices carry an extra `ChassisWorld` factor unless the root is identity |
| QA-GTA-05 | Medium | Bone-space math | `Transform::inverse().to_mat4()` is not the matrix inverse under non-uniform scale; partial-zero/negative scales accepted and collapse/flip geometry; normals ignore scale |
| QA-GTA-06 | Medium | LOD probing/merging | LOD slot identity is compacted away (`fragment_lod_headers` drops empty slots), so merged drawables align detail levels by compacted index, not slot |
| QA-GTA-07 | Medium | LOD policy | Empty-selected-LOD fallback walks indices ascending (highest detail first, budget ignored); selection counts are pre-drop raw counts |
| QA-GTA-08 | Medium | LOD parsing | One null/unresolvable model or geometry pointer `break`s the rest of the LOD — all later models/geometries silently lost |
| QA-GTA-09 | Medium | Materials | Shader indices are rebased but never bounds-checked against the merged table; a bogus index can win the vote and is retained in `material.shader_index` |
| QA-GTA-10 | Medium | Textures | Complete-set override discards a token-matched diffuse for any unrelated complete family; sole normal/spec maps are assigned cross-base to every part; a normal map can be picked as "diffuse" |
| QA-GTA-11 | Low | Drawable scan | Primary path skips sentinel/bounds validation; LOD headers are not deduplicated; the probe validates only the first model/geometry — phantom/duplicate drawables merge duplicate geometry |
| QA-GTA-12 | Medium | GLB export | `chunkLength` excludes padding (spec: MUST be a multiple of 4, padding included) in both writers; only the house reader compensates. Legacy writer also interpolates the model name into JSON unescaped |
| QA-GTA-13 | Low | Splitting edges | No-weight/OOB-blend vertices silently become chassis; degenerate triangles kept; non-finite vertex data copied through and counted as assembled |

---

### QA-GTA-01 — High — `from_binary` panics on a 40-43-byte file

- **Where:** `gta.rs:117-139` (guard at 118, header reads at 121-133,
  `vstart = 44` at 135).
- **Evidence:** the guard rejects only `bytes.len() < 40`, but the
  44-byte header is read through `bytes[40]`, `bytes[41]`, `bytes[42]`,
  `bytes[43]` (bounding-box max, lines 130-133). A file with the correct
  `FERGEMSH` magic and length 40, 41, 42 or 43 passes the guard
  (`||` short-circuits the slice check only when `< 40`) and panics with
  index-out-of-bounds. This is the `.bin` cache format
  `export_all_to_assets_dir` writes (gta.rs:398-415), so a truncated
  cache file from an interrupted write is exactly the input that
  reaches this parser. Secondary gaps in the same function: the format
  version word (bytes 8..12) is never checked; `vend + index_count * 4`
  (137) is unchecked multiply-add (safe on 64-bit for u32 counts, wraps
  on 32-bit and then bypasses the EOF guard into raw `bytes[o]` reads
  at 144-155/167); indices are never validated `< vert_count`
  (164-169), so a crafted cache loads with out-of-range indices for
  every downstream consumer; bounding-box/vertex floats are accepted
  non-finite.
- **Fix:** require `bytes.len() >= 44` before any indexing; read via
  `bytes.get(..)`/`chunks_exact` or a cursor; `checked_mul`/`checked_add`
  for `vend`; check version `== 1`; reject (or clamp-report) any index
  `>= vert_count` and non-finite positions. Add a length sweep test
  `0..50` bytes (see Suggested tests).

### QA-GTA-02 — High — Unbounded allocation from header counts via `parse_at`

- **Where:** `gta.rs:1147-1148` (`RageGeometry::parse_at` call in
  `parse_fragment_lods`), gated only by
  `fragment_model_list_count` (`gta.rs:1093-1100`, checks the *first*
  geometry's vertex count is `< 4_000_000` and nothing about indices);
  root cause `rage.rs:1747-1752` (index count taken from a u32 header
  field, no cap — vertex count alone is capped) and
  `rage.rs:1941` (`Vec::with_capacity(index_count)` before the loop),
  `rage.rs:1857` (`with_capacity(vertex_count)` before the image-fit
  break at 1860-1862).
- **Evidence:** a fragment that passes the sentinel + model-list probe
  with `vertex_count = 1` (plausible) and `index_count = u32::MAX`
  (geometry `+0x58` or index-buffer `+0x08`) makes `read_indices`
  attempt a ~16 GiB allocation — on allocation failure Rust aborts the
  process; this is not a recoverable error. The vertex side is the
  same shape at smaller scale: `vertex_count = 3_999_999` passes the
  gta.rs probe (`< 4_000_000`) in a 16 KiB image and forces a
  ~384 MB `with_capacity` (RageVertex is 96 bytes) before
  `read_vertices` notices the data ends after a few vertices. Neither
  count is ever cross-checked against the image size, which is the
  actual bound on how many vertices/indices can exist.
- **Fix:** in `parse_fragment_lods` (and ideally in `parse_geometry`
  itself) reject counts that cannot fit the image before calling
  `parse_at`: `index_count * 2 <= image.len()` (16-bit) /
  `index_count * 4 <= image.len()` (32-bit), `vertex_count * stride`
  bounded likewise, plus an absolute index cap mirroring the vertex
  cap. `Vec::with_capacity` should use `min(count, fitting_count)`.

### QA-GTA-03 — Medium — NaN bone quaternion bypasses skeleton validation

- **Where:** `gta.rs:1231-1238` (length check in
  `walk_vehicle_bone_array`); translation/scale finiteness *is* checked
  at 1242-1253, rotation components never are. Consumed at
  `gta.rs:1285-1291` and emitted at `gta.rs:2054-2061`.
- **Evidence:** `(length - 1.0).abs() > 0.01` is `false` when any
  component is NaN (`length` is NaN, all NaN comparisons are false), so
  the bone is accepted. `Quat::normalize` returns the input unchanged
  when the largest component is non-finite (math `quat.rs:94-95`), so
  the NaN propagates through every descendant's `compose` into part
  transforms. `GtaVehicle::to_glb` then formats node
  translation/rotation/scale with `{}` (2058-2060): Rust renders NaN
  as the bare token `NaN` and infinity as `inf`, neither of which is a
  JSON number — the exported GLB is unparseable by any strict loader,
  while the house loader's failure mode is a generic JSON error far
  from the cause. `bounds()` filters non-finite positions (856-858)
  so `to_binary` silently degrades to a zero box instead of signalling.
  (The same NaN hole exists in the sibling `rage::walk_bone_array`
  at rage.rs:2133-2140; the gta.rs copy duplicates it.)
- **Fix:** require all four components finite before the length check,
  and write the check as `!(0.99..=1.01).contains(&length)` after the
  finite gate (or `length.is_finite() && (length-1.0).abs() <= 0.01`).
  Belt-and-braces: a `json_f32` helper in the GLB writer that maps
  non-finite to `0.0` (and validates part transforms at assembly).

### QA-GTA-04 — Medium — Chassis-relative bone space is inconsistent unless the chassis root is identity

- **Where:** `part_transform` `gta.rs:1711-1740`,
  `assemble_vehicle_parts` chassis-world lookup `gta.rs:1777-1782`,
  `push_triangle` `gta.rs:1602-1608`.
- **Evidence:** for wheels/extras the part transform is
  `inverse_chassis.compose(&bone_world)` (1722, 1733), but for the
  chassis part it is `Transform::identity()` (1719) — `chassis_world`
  is discarded. `push_triangle` then applies
  `inverse(part_transform)` to the raw object-space positions.
  Algebraically the wheel local vertices are
  `BoneWorld⁻¹ · ChassisWorld · P_obj`, whereas true bone bind space
  is `BoneWorld⁻¹ · P_obj`, and the chassis part stores `P_obj` where
  bind space wants `ChassisWorld⁻¹ · P_obj`. The extra `ChassisWorld`
  factor is a rotation/scale/translation applied to every non-chassis
  part's local geometry. Static GLB reassembly *cancels* the error
  (`Node · Node⁻¹ · P = P`), which is why the shipped tests pass: the
  synthetic skeleton's chassis bone is at the origin with identity
  rotation (gta.rs:3074-3076) so `ChassisWorld == identity` there, and
  the real-file tests assert only part presence/counts. The bug bites
  exactly the advertised use — "a wheel part spins around its own
  axle" (gta.rs:1766-1769): with a non-identity chassis root (rotated
  or offset root bone — nothing in `assemble_vehicle_parts` asserts or
  rejects this; a missing chassis bone falls back to identity at
  1782) the wheel node origin is displaced from the true axle and its
  local vertices are pre-rotated by the chassis factor, so steering/
  spinning orbits the wrong pivot. The struct doc also promises
  "the bone's bind transform" (gta.rs:564-565), which neither branch
  returns for a non-identity root.
- **Fix:** pick one vehicle space and apply it consistently: either
  (a) pre-transform all geometry positions by `inverse_chassis` once
  (vehicle space = chassis space; chassis part identity is then
  correct), or (b) drop the relativisation (part transforms =
  absolute bone worlds, chassis = `chassis_world`, vehicle space =
  model space). Add a synthetic test with a rotated/translated
  chassis root asserting (i) static reassembly == source positions
  and (ii) spinning the wheel node keeps wheel vertices on the axle.

### QA-GTA-05 — Medium — TRS inverse/compose is wrong under non-uniform scale; degenerate scales accepted

- **Where:** `gta.rs:1602-1608` (position via
  `self.transform.inverse().to_mat4()`, normal via
  `inverse.rotation.rotate_vector(...).normalize()`),
  `bone_world_transforms` `gta.rs:1292-1301`, scale acceptance
  `gta.rs:1248-1253`.
- **Evidence:** `Transform::inverse` (math `transform.rs:65-86`) is the
  compositional inverse; the math crate's own test
  (`transform.rs:176-194`) states it matches the true matrix inverse
  only for uniform scale. `push_triangle` uses its `.to_mat4()` as if
  it were the matrix inverse, so for a part whose composed transform
  has rotated non-uniform scale, `part.transform · local ≠ source`
  — both GLB nodes and `to_binary`'s merge (gta.rs:873-877) silently
  distort the geometry. The composed world transform itself
  (`compose`, element-wise scale product) cannot represent the shear
  a rotated non-uniform parent produces, so the error exists before
  the inverse. The walk accepts *any* finite scale (1248-1253):
  `(0,1,1)` passes (the all-zero substitution at 1292-1296 only
  triggers when `length_squared() == 0`), and `Transform::inverse`
  maps a zero axis to inverse-scale 0 (math `transform.rs:67-71`),
  flattening that axis of every vertex in the part into a plane —
  triangles become degenerate but still counted. Negative scales
  mirror geometry (winding flips; GLB materials are
  `"doubleSided":false`, gta.rs:2037, so mirrored parts render
  inside-out) while normals are rotated without the mirror or any
  scale correction (inverse-transpose is never applied). Real GTA
  bind scales are presumably unit — which is why the real-file tests
  pass — but the code explicitly threads scale through every stage
  and then mishandles the non-unit case it bothered to support.
- **Fix:** either reject bones whose scale has any component
  `<= eps` (and decide negative-scale policy explicitly) in the walk,
  or carry the whole chain as `Mat4`: world matrices by matrix
  multiplication, local positions via `Mat4::inverse()` (handling
  `None` by dropping the part/triangle), normals via the
  inverse-transpose upper 3×3. At minimum, document the unit-scale
  assumption and assert it in `walk_vehicle_bone_array`.

### QA-GTA-06 — Medium — LOD slot identity lost by compaction before cross-drawable merge

- **Where:** `fragment_lod_headers` `gta.rs:994-1018`,
  merge in `from_fragment_with_textures` `gta.rs:667-680`.
- **Evidence:** the documented-slots loop pushes a header only when
  the slot is present and validates (1001-1003) — empty slots vanish,
  and `FragmentDrawable.lod_headers` (gta.rs:913) records no slot
  indices. The merge then enumerates the *compacted* lists and appends
  drawable B's entry *i* to global LOD *i*. A drawable that supplies
  only slot 3 (vlow) has that list merged into global LOD 0 against
  another drawable's high-detail list; a drawable supplying slots
  1+3 merges its vlow into global LOD 1. Selecting "LOD 1" then
  assembles a detail-level chimera, and if the chimera index is not
  selected the drawable's geometry is absent entirely even though its
  slot-3 list was the only thing it provided. `lod_triangle_counts`
  inherits the misalignment, so budget selection (QA-GTA-07) reasons
  about sums of unrelated detail levels. The fallback probe
  (1006-1016) has the same flaw compounded: it enumerates raw field
  offsets `0..0x80` and treats hit order as detail order, including
  non-LOD pointer fields (e.g. `+0x00`, `+0x08` shader group) whose
  targets merely pass the first-geometry probe.
- **Fix:** store `[(usize, usize); 4]` (slot, header) or
  `[Option<usize>; 4]` from the documented slots and merge by slot;
  preserve gaps as empty LODs. For the fallback probe, either assign
  discovered fields their documented slot when the offset matches
  one, or keep fallback lists in a separate, clearly-unordered
  position rather than fabricating LOD indices.

### QA-GTA-07 — Medium — LOD fallback ignores the budget; selection counts are pre-drop

- **Where:** `from_fragment_with_textures` `gta.rs:681-712`,
  `select_lod` `gta.rs:804-817`, drop site `gta.rs:1805-1810`.
- **Evidence:** three compounding issues. (1) When the selected LOD
  assembles to zero parts (every triangle malformed/OOB), the retry
  loop at 699-708 walks LOD indices *ascending* — highest detail
  first — and accepts the first non-empty assembly regardless of
  budget. Example: counts `[1000, 100, 10]`, budget 50 → `select_lod`
  picks index 2; if its triangles are all OOB, the loop accepts
  index 0 (1000 tris, 20× budget) instead of retrying budget order
  (fitting first, then cheapest). (2) The counts that drive selection
  are raw `geometry.indices.len() / 3` sums (681-684) taken *before*
  assembly drops OOB-index triangles (1805-1810), degenerate handling
  and dedup — a LOD whose raw count exceeds the budget but whose
  assembled count fits is skipped in favour of a lower-detail LOD.
  (3) The retry gate is only `parts.is_empty()` (698): a LOD that
  assembles a chassis but no wheels is accepted even if another LOD
  is complete; `missing_parts` (720, 1844-1861) is reported but never
  used to retry. `select_lod` itself (first-fit + cheapest fallback,
  first-minimum tie) matches its documented policy and tests —
  the defects are in how its inputs and failure path are wired.
- **Fix:** retry in preference order (re-run the selection policy over
  the not-yet-tried LODs, or iterate fitting-then-cheapest);
  compute counts from assembled triangles (or validate indices
  during the counting pass); treat "assembled but missing required
  parts while an untried LOD could supply them" as a retryable
  outcome, or document that completeness is not a selection criterion.

### QA-GTA-08 — Medium — One bad pointer truncates the rest of a LOD

- **Where:** `parse_fragment_lods` `gta.rs:1120-1142`.
- **Evidence:** an unresolvable model pointer `break`s the model loop
  (1121-1126) and an unresolvable geometry pointer `break`s the
  geometry loop (1137-1142), discarding every subsequent model/
  geometry in that LOD — while a null geometry *list* in the same
  function correctly `continue`s (1127-1131). The sibling ped parser
  (`rage.rs:838-856`) continues on both cases. Model/geometry counts
  come from u16 header fields (1112, 1133) capped at 64/512, but
  nothing guarantees the pointer arrays are hole-free: a single null
  slot, a pointer into the graphics arena that `resolve_any` rejects
  for this record, or a count that overstates the array by one entry
  silently amputates the tail of the LOD — lost triangles with no
  signal, and `lod_triangle_counts` (computed from what survived)
  hides it. Relatedly, the per-LOD `seen` dedup (1143-1146) keyed
  only on geometry offset drops a shared geometry's second use
  together with its (possibly different) shader index.
- **Fix:** `continue` past individual null/unresolvable entries;
  reserve `break` for `u64_at == None` (pointer array itself past
  image end). Key the dedup on `(offset, shader_index)` or drop it
  in favour of offset dedup at the header level (QA-GTA-11).

### QA-GTA-09 — Medium — Shader indices never bounds-checked against the merged table

- **Where:** shader-table read `gta.rs:1134-1155`, rebase
  `gta.rs:672-676`, table construction `read_vehicle_shaders`
  `gta.rs:1341-1353`, vote/material `gta.rs:1818-1819, 1624-1650`.
- **Evidence:** the per-geometry shader index is a raw u16 read at
  `model + 0x30 + geometry_index * 2` with no bound from the model
  record's size, the geometry count, or the shader table. Rebasing
  checks only `shader_count > 0` for that drawable, then adds the
  offset — never `shader_index < shader_count`. Meanwhile
  `read_vehicle_shaders` *breaks* at the first null/unresolvable
  entry pointer (1345-1353), so the table it returns can be shorter
  than the model tables reference (a placeholder slot terminates the
  table even though later slots exist). Such an index can win the
  per-part majority vote (votes are per-triangle at 1818-1819; the
  tie-break itself — smallest index, via BTreeMap + reversed
  comparator at 1625-1629 — is deterministic and correct). At
  materialisation, `shaders.get(index)` yields `None`, so hashes and
  name become 0/`None`, but the bogus index is retained verbatim in
  `GtaVehicleMaterial.shader_index` (1641-1642) for any consumer that
  indexes the merged table with it. The GLB hides this
  (`extras.shader` is `shader_name`, null at 2034), making the struct
  field a trap.
- **Fix:** clamp at rebase time: drop to `None` when
  `shader_index >= shader_count` for that drawable (or pad the
  merged table with placeholder entries up to the highest referenced
  index so indices stay meaningful). Consider `continue` instead of
  `break` for unresolvable-but-present entry pointers in
  `read_vehicle_shaders`, preserving slot positions.

### QA-GTA-10 — Medium — Texture pairing can override the right diffuse and misassign sole maps

- **Where:** `bind_vehicle_textures` `gta.rs:1438-1531`, called from
  `material()` `gta.rs:1639-1649`; GLB material emission
  `gta.rs:2027-2041`.
- **Evidence:** (1) *Complete-set override:* if the initially chosen
  diffuse lacks either paired map, the loop at 1504-1517 replaces
  diffuse+normal+specular with the first dictionary-order family
  that has both maps — even when the initial diffuse was a correct
  token match (e.g. chassis `paint` + `paint_n` but no `paint_s` →
  the whole material becomes an unrelated complete `snow` set if one
  exists). The shipped test encodes this as expected behaviour
  (gta.rs:3136-3145) for the no-token-match case, but the trigger
  condition `normal.is_none() || specular.is_none()` does not
  distinguish "no token match" from "correct diffuse, one map
  missing". (2) *Sole-map fallback:* at 1518-1529 the only normal /
  specular map in the entire dictionary is assigned to *every* part
  whose pairing failed, regardless of base or kind — contradicting
  the same-base policy stated at 1434-1436 (a tyre normal lands on
  the chassis and every extra). (3) *Normal-as-diffuse:* when no
  Diffuse/Other candidate exists, 1486-1488 picks `names.first()` —
  which may itself be a `*_n`/`*_s` map — as the diffuse, and since
  `material()` only substitutes the named fallback when diffuse is
  `None` (1646), the normal map ships as the diffuse. (4) Textures
  are chosen purely by kind/bone name tokens; the majority shader
  (whose index is computed at cost) plays no part in texture
  selection, and `read_vehicle_shaders` discards the shader
  parameter pointers that name the actual samplers. All `Extra`
  parts (door, light, glass, wing) share one token priority
  (1460). (5) The GLB exporter writes texture *names* only into
  `extras` (2030-2035) and emits no `textures`/`images`/
  `baseColorTexture` — standard loaders render the flat per-kind
  `baseColorFactor` (1894-1900, 2037), so even a correct pairing
  does not survive export as a textured material.
- **Fix:** only let the complete-set override replace a diffuse that
  came from the generic fallbacks (track provenance), never a
  token/bone match; drop or kind-gate the sole-map fallback; never
  promote a Normal/Specular-role texture to diffuse (leave `None`
  for the named fallback); longer-term, bind textures from the
  majority shader's parameters when available. For GLB, either emit
  real texture objects or document that `extras` is the only
  carrier.

### QA-GTA-11 — Low — Drawable discovery: inconsistent validation, no header dedup, first-item-only probe

- **Where:** `find_fragment_drawables` `gta.rs:931-966`,
  `primary_fragment_drawable` `gta.rs:969-988`,
  `drawable_sentinels_valid` `gta.rs:1026-1053`,
  `fragment_model_list_count` `gta.rs:1060-1101`,
  `fragment_lod_headers` `gta.rs:994-1018`.
- **Evidence:** the scan path requires both `0x7F800001` sentinels
  plus finite, non-degenerate bounds (radius in `0.05..100`, extent
  sum `> 0.2`); the primary header-chain path requires neither — a
  wrong record reached via `header+0x30` that happens to pass the
  first-geometry probe is accepted as a drawable on equal footing.
  The probe itself validates only the *first* model → first geometry
  → first vertex-buffer count, so both paths accept records whose
  remaining structure is garbage (which then feeds QA-GTA-08's
  truncation and QA-GTA-09's bogus shader reads). Nothing dedups
  identical LOD header offsets across slots or drawables (only
  identical drawable *bases* are deduped, 939): aliased slots
  duplicate a LOD list, and a phantom secondary drawable merges its
  geometries into the global LODs via `append` (gta.rs:678),
  duplicating triangles and inflating counts. Conversely, the scan
  thresholds reject small legitimate secondary drawables (a badge/
  plate with radius `< 0.05` or extent sum `<= 0.2`) that the primary
  path would have accepted — the two paths disagree on what a
  drawable is. False *positives* also have a cost asymmetry: they
  are merged unconditionally, with no cross-check that their
  geometries' bounds fall inside the primary drawable's bounds
  (which the sentinel check already parsed).
- **Fix:** apply the sentinel/bounds check to the primary path too
  (demote to scan-only candidate if it fails); dedup LOD headers by
  offset preserving first-slot index (with QA-GTA-06); extend the
  probe to validate every model's first geometry (or all geometry
  counts against image-derived bounds); sanity-check scanned
  drawables' geometry bounds against the primary's bounding box
  before merging.

### QA-GTA-12 — Medium — GLB writers emit non-conformant chunk lengths; legacy writer interpolates names unescaped

- **Where:** new writer `gta.rs:2079-2096`, legacy writer
  `gta.rs:247-267`, house reader `glb.rs:150-152`.
- **Evidence:** both writers set `chunkLength` to the *unpadded*
  payload length (2088, 2092; 258, 264) but write padding bytes
  after the payload and include the padding in the total file size
  (2082, 250). The glTF 2.0 GLB spec requires `chunkLength` to be a
  multiple of four — padding is part of the chunk data (JSON padded
  with spaces, BIN with zeros, `buffer.byteLength` allowed to be up
  to 3 bytes smaller than the BIN chunk). With an arbitrary-length
  JSON document the declared length is non-multiple-of-4 in roughly
  3 of 4 exports; the house reader compensates explicitly
  (`cursor += 8 + pad4(payload_length)`, glb.rs:150-152) so
  in-engine round-trips pass, but strict external loaders that trust
  `chunkLength` (several reference implementations reject
  `chunkLength & 3 != 0` outright, others misalign the BIN chunk by
  1-3 bytes) will reject or corrupt every file. The new writer also
  always emits a BIN chunk even when `bin` is empty (should be
  omitted per spec). Separately, the legacy `GtaVehicleModel::to_glb`
  splices `self.name` into the JSON document unescaped
  (`gta.rs:233-234`): a name containing `"`, `\` or a control
  character produces invalid/injectable JSON (the new writer's
  `json_string`, gta.rs:1868-1886, handles this correctly — the
  legacy path predates it). Both writers also format floats with
  `{}`, so any non-finite value reaching a JSON number field (legacy
  bounding box at gta.rs:236-237; node transforms — see QA-GTA-03)
  emits invalid JSON tokens.
- **Fix:** write `chunkLength` as the padded length for both chunks
  (and omit an empty BIN chunk); route legacy names through
  `json_string`; add a `json_f32` guard mapping non-finite to `0.0`
  (or failing assembly earlier). Regression: assert every exported
  GLB has both chunk lengths `% 4 == 0` and parses after a strict
  re-read that does *not* pad on the reader's behalf.

### QA-GTA-13 — Low — Splitting edges: silent chassis dump, degenerate and non-finite geometry retained

- **Where:** `dominant_bone` `gta.rs:1654-1669`, classification
  `gta.rs:1789-1797`, triangle loop `gta.rs:1803-1822`,
  `push_triangle` `gta.rs:1605-1616`.
- **Evidence:** vertices with no positive finite blend weight, or
  whose blend indices are all `>= bone_count` (malformed skinning, or
  a skeleton truncated early by QA-GTA-03's walk — the walk `break`s
  at the first invalid record, gta.rs:1215-1256), get
  `dominant_bone == None` and are silently classified `Chassis`
  (1795). Their triangles survive (static position is still correct),
  but they are welded to the wrong part: they will not follow wheel
  steering/spin and inflate the chassis. Degenerate triangles
  (repeated indices, zero area) are kept and counted toward both LOD
  counts and the budget. Vertex positions/normals/uvs are copied
  without any finiteness check (1607-1616): a geometry with NaN
  Float3 positions assembles "successfully", counts in the budget,
  and only `bounds()`/`part_position_bounds` filter it out of
  min/max — the NaN bits still ship in the GLB binary and the merged
  `.bin`. (Index OOB triangles, by contrast, *are* guarded —
  1805-1810 — and remainder indices are dropped by `chunks_exact`;
  both behaviours are safe, just silent.)
- **Fix:** count/report unclassified vertices (or drop their
  triangles) instead of defaulting to chassis when a skin declaration
  was actually present; skip triangles with repeated indices;
  reject or substitute non-finite vertex positions/normals at
  assembly (a zero normal after `normalize()` of a zero vector is
  already the de-facto outcome — math `vec.rs:96-103`).

---

## Verified correct

- **Test suite:** `cargo test -p ow-asset` — 210 passed, 0 failed,
  including real adder/policeold1 fragment assembly in this
  environment (counts and missing-parts `[]` above) and GLB
  round-trips through the house loader.
- **No OOB reads in the scan/parse paths:** every gta.rs image read
  goes through `RageImage`'s `Option` accessors (`rage.rs:256-312`,
  slice-`get` based); offsets are derived from `resolve_any` results
  (always `< image.len()`) plus small bounded addends (≤1024 for the
  skeleton walk, ≤64×8 / 512×8 for LOD lists), so no crafted offset
  wraps `usize` on a 64-bit build. The few raw index sites are
  guarded by construction: `source[index]` in `push_triangle`
  (gta.rs:1606) is only reached after the caller checks
  `index < geometry.vertices.len()` (1805-1810);
  `bones[index]`/`worlds[index]` (1722-1723, 1733-1734) use indices
  returned by `position()` over the same slices;
  `lods[selected_lod]` (697) and `drawables[0]` (717) are safe
  because the all-zero/count checks at 685-691 and
  `find_fragment_drawables`'s empty-error (954-964) precede them.
- **Deterministic part order (explicitly hunted, not found):**
  accumulators live in a `BTreeMap<VehiclePartKey, _>` (1784) whose
  `Ord` yields chassis → wheels FL/FR/RL/RR → extras A-Z, matching
  the documented order (588); the per-geometry vertex maps are
  `HashMap`s but are only ever looked up/inserted — never iterated
  into output — so vertex order is first-encounter order per
  geometry, itself fixed by list order; shader votes use a
  `BTreeMap` with smallest-index tie-break (1625-1629); triangle
  majority ties resolve to the smallest part key
  (`triangle_part_key`, 1695-1708, strict `>` over BTree iteration);
  `dominant_bone` ties keep the earliest slot (1664); the bone scan
  keeps the first longest candidate (1192, strict `>`);
  `min_by_key` in `select_lod` keeps the first minimum. Output bytes
  are a pure function of the input image.
- **`select_lod` core policy:** first non-empty LOD within budget,
  else cheapest non-empty, empty input → 0 — as documented and
  tested (gta.rs:3094-3104). The defects in QA-GTA-07 are in its
  inputs/failure path, not the function.
- **GLB structure (internal):** per-part bufferView offsets are
  naturally 4-aligned (12/12/8/16/4-byte strides), POSITION
  accessors carry finite min/max from
  `part_position_bounds`, node/mesh/material indices stay aligned
  after empty-part filtering (1945-1962, 1986-2061), and names are
  properly JSON-escaped in the new writer.
- **Triangle splitting keeps what it classifies:** OOB-index
  triangles are skipped individually without aborting the geometry
  (1805-1810), and a fully-empty preferred LOD does fall through to
  other LODs (699-708) — the order/budget wiring of that fallthrough
  is QA-GTA-07, but the existence of the retry is correct.

## Suggested regression tests (priority order)

1. **Truncated `.bin` sweep** (QA-GTA-01): every length `0..60` of a
   valid header+magic must return `Err`, never panic — run under
   `catch_unwind` in the test to prove it. Include a
   `vert_count/index_count` overflow pair and an index `>= vert_count`
   case.
2. **Count-cap probes** (QA-GTA-02): synthetic geometry with
   `index_count = u32::MAX` / `vertex_count = 3_999_999` in a small
   image must be rejected before allocation (assert on the
   pre-validation helper's verdict, not by triggering the abort).
3. **NaN bone rotation** (QA-GTA-03): mutation of the synthetic
   skeleton's second bone rotation to NaN must truncate/reject the
   walk; exported GLB JSON must parse.
4. **Non-identity chassis root** (QA-GTA-04): chassis bone translated
   + rotated; assert static reassembly equals source positions *and*
   that rotating the wheel node about its axle keeps wheel vertices
   at constant radius from the axle line.
5. **Non-uniform / zero-axis bone scale** (QA-GTA-05): scale
   `(2, 0.5, 1)` under a rotated parent and `(0, 1, 1)` — assert
   reassembled positions match source (or the bone is rejected).
6. **Slot-compaction fixture** (QA-GTA-06): second drawable with only
   slot 2 populated; assert its geometry appears under LOD 2 and
   `lod_triangle_counts` has length 4 with the gap honoured.
7. **LOD fallback order** (QA-GTA-07): counts `[1000, 100, 10]`,
   budget 50, LOD 2's triangles all OOB → selected LOD must not be
   the 1000-tri one. Plus a raw-vs-assembled count case.
8. **Null-hole pointer lists** (QA-GTA-08): null model/geometry entry
   in the middle of otherwise valid lists → later entries survive.
9. **Bogus shader index** (QA-GTA-09): model shader index 99 with a
   2-entry group → part material must have `shader_index == None`
   (or a padded placeholder), never `Some(99)`.
10. **Texture provenance** (QA-GTA-10): dict with `paint`+`paint_n`
    (no spec) plus an unrelated complete set → chassis keeps
    `paint*`; dict with only a `*_n` texture → diffuse is the named
    fallback, not the normal map.
11. **GLB conformance** (QA-GTA-12): assert both chunk lengths
    `% 4 == 0` on synthetic + real exports, and that a name with
    `"`/`\` survives the legacy writer.
12. **Byte-identical determinism** (verified-correct): assemble the
    synthetic fragment twice in-process and assert `to_glb()` bytes
    are equal (guards future HashMap-iteration regressions).
