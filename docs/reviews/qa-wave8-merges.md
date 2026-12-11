# QA — wave-8 merges review (`20fa163`, `bacf659` on `8cb390a`)

Read-only review of the two source commits in `2209574..HEAD`
(`8cb390a` is docs-only: README + archived reports, no source).
HEAD verified as `8cb390a`, working tree clean at review start.

Inputs read: `AGENTS.md`, `docs/agent-dispatch.md`, `docs/ROADMAP.md`,
plus `docs/reviews/qa-glb-fix.md` (the `2209574` review that `20fa163`
implements) for the loader history.

## Direct answers

1. **Is `20fa163` correct?** Yes for its stated fix: buffer 0 (uri-less)
   is now bounded by the actual BIN payload in both directions
   (`crates/asset/src/loader.rs:485-495`), which closes qa-glb-fix M1
   (overstated `byteLength` admitted views past the BIN) and keeps the
   Mixamo direction (understated declaration, views inside the BIN)
   loading. The decoder (`accessor_bytes`, `:598-612`) already slices
   `self.binary` directly, so validator and decoder now agree on the
   backing store for the uri-less case. Residuals L1–L5 below are
   carried-over items from qa-glb-fix that this commit did not touch,
   plus one test-strength gap in the test it added.
2. **Is every changed GL state restored after a texture upload?**
   Every *global* state the new code changes, yes (table under
   "Checked, no defect found"). The gaps are on the failure path only
   (L9): a failed `glGenTextures` (id 0) draws parameters/image calls
   onto the default texture, and failed image/mipmap calls leave the
   GL error flag set. There is no 0-size/short-data guard (L9).
3. **Do detail/wrinkle actually reach the deferred shader?** Yes, on
   the GPU-deferred path (the default: `prologue/src/app.rs:84,196`).
   Full trace under "Checked, no defect found". The gaps are:
   the forward fallback path never binds them (L6), and
   `detail_scale`/`wrinkle_strength` are placeholders that no
   production code ever sets (L7).

## Summary

| Severity | Count |
|---|---|
| High | 0 |
| Medium | 0 |
| Low | 11 |

No High/Medium: the loader change is safe-Rust bounded slicing behind
checked arithmetic (no OOB/panic path), and the prologue change is a
straight-line upload plus struct plumbing whose deferred consumers
were already landed (`26d1d6d`/`df213e8`). All findings are Low:
contract/test/documentation mismatches and latent failure-path edges
with no in-tree trigger found.

Top 3: **L6** (forward fallback silently drops detail/wrinkle),
**L7** (`detail_scale`/`wrinkle_strength` carry no authored values),
**L1** (loader validator/decoder `uri`-gate disagreement, carried).

## Tests run (reviewer, this session)

| Command | Result |
|---|---|
| `cargo test -p ow-asset --lib loader::` | **9 passed**, 0 failed (incl. new `buffer_zero_is_bounded_by_the_binary_payload_not_the_declaration`) |
| `cargo test -p ferge-prologue --lib -- assets:: render::` | **37 passed**, 0 failed, 450 filtered |

Note on the second command: as literally specified
(`cargo test -p ferge-prologue --lib assets:: render::`) cargo rejects
it (`error: unexpected argument 'render::' found`) — the filters must
follow `--`. The corrected form above was run instead.

The leader-verified full-workspace green claim was **not** re-run in
full (targeted tests only, per task). The two targeted subsets above
are green at HEAD, which spot-verifies the claim for the touched
crates; no workspace-wide build was performed by this reviewer.

---

## Low

### L1 — Loader validator's `uri` gate still disagrees with the decoder (carried)

- **Where:** gate at `crates/asset/src/loader.rs:485`
  (`view.buffer == 0 && buffer.uri.is_none()`); decoder at
  `:598-612` checks only `view.buffer != 0`, then slices
  `self.binary` regardless of `buffers[0].uri`.
- **Evidence:** unchanged since qa-glb-fix L1 (`20fa163` only replaced
  `.max(binary_len)` with `binary_len` inside the same gate). A
  uri-bearing buffer 0 with caller-supplied bytes is validated
  against its declared length but decoded from the supplied bytes;
  conversely an overstated uri-bearing buffer 0 still loads and
  decodes to `None`. No hostile gain (the loader never fetches uris)
  and no in-tree caller supplies bytes for a uri buffer 0, so impact
  is contract consistency only.
- **Fix:** make the two sides agree — either return `None` in
  `accessor_bytes` when `buffers[view.buffer].uri.is_some()`, or drop
  the `uri` condition in the validator. (qa-glb-fix L1 recommends the
  decoder side.)

### L2 — A second uri-less buffer is accepted at load but can never be decoded (carried)

- **Where:** `crates/asset/src/loader.rs:493-495` (non-zero buffers
  bound by declared length, `uri` unchecked); decoder `:603-605`
  returns `None` for every `view.buffer != 0`.
- **Evidence:** unchanged since qa-glb-fix L2. A uri-less buffer *n*≠0
  is spec-invalid in GLB and permanently unreadable here, yet loads
  `Ok`. Safe (BIN cannot be misread as buffer *n*; pinned by
  `accessors_into_external_buffers_are_not_served_from_the_binary_chunk`),
  so this is a validation-contract gap only.
- **Fix:** reject `uri.is_none() && index != 0` with a typed
  `InvalidValue { member: "buffers.uri", .. }`, or document the
  undecodable-by-design status.

### L3 — Returned document still carries the understated `buffers[0].byteLength` (carried)

- **Where:** parsed at `crates/asset/src/loader.rs:98-106`, returned
  unchanged in `GltfDocument` (`:394-407`); the validator's
  `binary_len` bound is purely local (`:485-495`).
- **Evidence:** after a Mixamo load, `document.buffers[0].byte_length`
  remains 1,892,964 while views extend to 1,977,764 — the public
  document is self-inconsistent. No in-tree consumer reads
  `buffers[].byte_length` (qa-glb-fix grepped `crates/` + `prologue/`
  + `tests/`), so impact today is limited to external consumers of
  the pub fields.
- **Fix:** rewrite `buffers[0].byte_length` to the effective
  `binary_len` when the uri-less bound applies, or document that the
  field is exporter-declared and may understate the BIN chunk.

### L4 — New loader test pins the bound but not a tail read or the boundary

- **Where:** `crates/asset/src/loader.rs:820-844`
  (`buffer_zero_is_bounded_by_the_binary_payload_not_the_declaration`).
- **Evidence:** the understated case (declared 8, BIN 16, view
  `0..12`) asserts only `model.binary.len() == 16`; its accessor sits
  at view offset 0, so nothing reads bytes past the declared length —
  the actual Mixamo shape (views 50–103 reading the BIN tail,
  qa-glb-fix L3 case 1) and the boundary case (`end == binary_len`,
  case 3) remain unpinned. The overstated direction *is* pinned
  (`:834-843`). The test would still pass if `accessor_bytes` grew a
  declared-length bound tomorrow.
- **Fix:** extend the understated case with an accessor offset into
  bytes `8..16` asserting `accessor_bytes` returns them, and add a
  view with `byte_offset + byte_length == binary_len` expecting `Ok`.

### L5 — Duplicated, partly stale comment above the new bound

- **Where:** `crates/asset/src/loader.rs:480-492`.
- **Evidence:** the outer block (`:480-484`, "Validate against what
  exists, never more…") and the inner block (`:486-491`, "…bounds
  nothing in either direction") now say the same thing twice after
  `20fa163` inserted the second; the first block's wording predates
  the exact-bound semantics.
- **Fix:** delete one block, keep the inner (it explains both
  directions).

### L6 — Forward fallback path silently drops detail/wrinkle maps

- **Where:** `prologue/src/render.rs:1717` (`draw_textured`), binds
  only diffuse/normal/specular at `:1741-1748`
  (`u_has_texture`/`u_has_normal_map`/`u_has_specular_map`, units
  0/1/2); the PBR fragment shader (`crates/render/src/shader.rs:396-398`)
  has no detail/wrinkle uniforms at all.
- **Evidence:** `bacf659` wires detail/wrinkle only into
  `gpu_material_for_textured_range` (`render.rs:1645-1656`), consumed
  solely by the GPU-deferred object list (`render.rs:1161`). When
  `use_gpu_deferred` is false (no GPU deferred path available), the
  ped renders from diffuse/normal/specular only. The commit title
  scopes itself to "the deferred material", and the default is
  deferred-on (`prologue/src/app.rs:84,196`), so this is a parity
  gap on the fallback path, not a regression — but nothing documents
  that the fallback intentionally loses two populated map slots
  (`prologue/src/assets.rs:143-144,624-652` populate them).
- **Fix:** either add detail/wrinkle uniforms+units to the forward
  `draw_textured`, or note the fallback limitation on
  `MaterialTextures` (`render.rs:1605-1619`).

### L7 — `detail_scale` / `wrinkle_strength` are never set from real data

- **Where:** fields at `prologue/src/assets.rs:86-102` (defaults
  `Vec2::ONE`/`1.0`), copied at `:198-199`; same defaults at
  `prologue/src/render.rs:1621-1635`.
- **Evidence:** workspace grep for assignments finds only the
  defaults and the tests (`assets.rs:1679-1686`, `render.rs:2509-2523`).
  No GTA parsing code produces a scale/strength (the drawable texture
  dictionary carries name+image only; `PedTextureMap::from_texture_name`
  at `crates/asset/src/ped_assembler.rs:241-265` classifies names, no
  numeric parameters exist in `crates/asset/src/gta.rs`). So in
  production the carrying is inert: every ped material ships
  `detail_scale = (1,1)`, `wrinkle_strength = 1.0`. The maps
  themselves do flow (L6 trace below); only the two scalars are
  dead configurability today.
- **Fix:** none functional needed — but don't read the new fields as
  authored GTA parameters. If a source for them appears (shader
  parameters in the RSC7 material), populate in `set_map`'s caller at
  `assets.rs:624-652`; until then a doc note on the fields suffices.

### L8 — Non-finite `detail_scale` / `wrinkle_strength` reach GL uniforms unsanitised

- **Where:** raw copies at `prologue/src/render.rs:1652-1653` into
  `GpuMaterial`, raw `set_2f`/`set_1f` at
  `crates/render/src/gpu_deferred.rs:2276-2278`; shader clamps only
  the strength (`gpu_deferred.rs:247`), and GLSL `clamp(NaN, …)` is
  undefined.
- **Evidence:** the software twin sanitises both
  (`crates/render/src/deferred.rs:2097-2103`: `finite_or` +
  clamp to `0..=1`, scale fallback `Vec2::ONE`); the GPU path does
  not. Latent only: both fields are `pub` (`render.rs:1616-1618`,
  `assets.rs:87-89`) but every production value is the finite default
  (L7), so no in-tree trigger exists. NaN scale would poison
  `texture(u_detail_map, v_uv * u_detail_scale)` (`gpu_deferred.rs:228`)
  for the whole object.
- **Fix:** sanitise in `gpu_material_for_textured_range`
  (`finite_or`-style fallback to ONE/1.0 and clamp strength), matching
  the software path.

### L9 — Upload failure path: id-0 default-texture pollution, stuck error flag, no size/data guard

- **Where:** `prologue/src/assets.rs:1433-1459` (`upload_texture`),
  `RealGl` at `:1371-1421` (`tex_image_2d` casts `width/height` to
  `i32` at `:1408-1409`, passes `data.as_ptr()` at `:1413`).
- **Evidence:**
  - If `glGenTextures` fails/returns 0, the code still binds 0 and
    issues `glTexParameteri`/`glTexImage2D`/`glGenerateMipmap`
    against the *default* texture object, then "restores" the
    previous binding. Returns 0, which callers correctly treat as
    absent — but the default texture has been written to.
  - A failed `glTexImage2D`/`glGenerateMipmap` (e.g. 0×0 texture —
    `TextureRgba::new` yields 0×0 on overflow,
    `crates/asset/src/texture.rs:47-60`; width > `i32::MAX` wraps
    negative) leaves the GL error flag set and returns a nonzero,
    incomplete texture id; downstream `has_* = (id != 0)` then
    samples black (fatal for detail: `albedo *= clamp(black) == 0`,
    `gpu_deferred.rs:228-229`).
  - `TextureRgba` fields are `pub` (`texture.rs:29-33`), so a
    short `data` buffer would make `glTexImage2D` read out of
    bounds. No in-tree constructor does this (dictionary/BMP/procedural
    paths all allocate `width*height*4`), hence latent.
  - `bound_texture()`/`pixel_store_value()` initialise their output
    to 0 (`assets.rs:1383,1397`); on a `glGetIntegerv` failure the
    "restore" writes `GL_UNPACK_ALIGNMENT = 0`, which GL rejects —
    harmless but leaves an error behind.
- **Fix:** at the top of `upload_texture`, return 0 when
  `width == 0 || height == 0` or the checked `width*height*4` exceeds
  `data.len()`; return 0 immediately if `gen_texture()` yields 0.
  (Clearing the error flag is optional; no caller checks it.)

### L10 — Stale comment and redundant state reset in the water-normal block

- **Where:** `prologue/src/render.rs:816-835`.
- **Evidence:** the comment at `:829-831` says "`upload_texture_gl`
  sets the pixel-store alignments globally; restore the GL defaults".
  After `bacf659` the upload sets only `GL_UNPACK_ALIGNMENT` and
  restores it (`assets.rs:1435,1452,1457`); it no longer touches
  `GL_PACK_ALIGNMENT` at all (that was the old leak, now fixed by
  omission). The block at `:832-834` therefore resets PACK
  unconditionally to 4 (discarding whatever the caller had — benign
  at init time), re-generates mipmaps already generated by the upload
  (`:828`, cf. `assets.rs:1454`), and binds 0 on unit 0. Behaviour is
  correct; the explanation is wrong and the code is now redundant.
- **Fix:** update the comment; drop the duplicate `glGenerateMipmap`
  and the unconditional PACK reset (keep the explicit unit-0 bind if
  desired).

### L11 — Recorder test cannot model active-unit / PACK / error state

- **Where:** trait at `prologue/src/assets.rs:1354-1363`, test double
  at `:1730-1742` (non-`UNPACK` pnames read back as 0), test at
  `:1753-1791`.
- **Evidence:** the trait has no `glActiveTexture`/`bound_texture`
  per-unit modelling, no `PACK_ALIGNMENT`, and no error state, so
  `texture_upload_restores_gl_state_and_generates_mipmaps` proves
  exactly the two things the trait models (previous binding on the
  active unit, unpack alignment) and nothing else. By inspection
  `RealGl` changes no other global state (see table below), so there
  is no current leak the test misses — but a future edit adding e.g.
  an active-texture switch would pass this test while leaking.
- **Fix:** optional: add an active-unit slot and a PACK slot to the
  trait/recorder and assert both are unchanged, so the test name's
  "restores GL state" claim stays true under evolution.

---

## Checked, no defect found

### GL upload state — full enumeration (`prologue/src/assets.rs:1433-1458`)

| GL state touched | Where | Restored? |
|---|---|---|
| Binding on active unit | `bind_texture(id)` `:1438` | Yes — previous binding queried first (`:1434`, `GL_TEXTURE_BINDING_2D` = 0x8069 `:1366,1384`), rebound at `:1456` |
| `GL_UNPACK_ALIGNMENT` | `:1452` (set 1) | Yes — saved `:1435`, restored `:1457` |
| `GL_PACK_ALIGNMENT` | not touched by new code | N/A — the old code leaked `=1`; fixed by omission (see L10 for the stale caller-side reset) |
| Active texture unit | never switched (no `glActiveTexture` in the upload path) | N/A — binding save/restore is scoped to whatever unit the caller left active, which is the correct semantics |
| Texture-object params (wrap/filter), image, mip chain | `:1444-1454` | Per-object state on the *new* texture; intended to persist, and set while the new texture is bound so the previous texture is untouched |
| `glGenTextures` | `:1437` | No global state |
| Failure paths | id 0 / invalid dims | **Gap — see L9** (default-texture writes, stuck error flag) |
| Panic between bind and restore | — | No Rust panic source in `RealGl` (thin C calls, no allocation); restore is not RAII but nothing can unwind in between |

Changed min filter (`GL_LINEAR_MIPMAP_LINEAR`, `:1444-1447`) plus
`glGenerateMipmap` (`:1454`): NPOT-safe on the engine's context
(shaders are `#version 130`, requiring GL ≥ 3.0, where NPOT mipmaps
are core; the Win32 legacy context in `crates/platform/src/window.rs`
is ≥ 3.0 on every driver this engine runs on). All production callers
pass `repeat = true` (`assets.rs:186,1173`, `render.rs:816`), so the
detail map's scaled-UV sampling wraps correctly. This changes
minification filtering for every uploaded texture (intended per the
doc comment at `assets.rs:1427-1432`); no caller depended on
magnification-only `GL_LINEAR` minification semantics.

### Detail/wrinkle plumbing — end-to-end trace (deferred path)

1. Populated: drawable texture dictionary classified by name →
   `GtaMaterial::set_map(Detail|Wrinkle)` (`prologue/src/assets.rs:143-144,624-652`,
   classifier `crates/asset/src/ped_assembler.rs:247-253`).
2. Uploaded: `GtaMaterial::upload` iterates all five slots
   (`assets.rs:183-189`, `PedTextureMap::ALL` at
   `ped_assembler.rs:226-232`) with repeat wrapping.
3. Carried: `gl_textures()` copies detail/wrinkle ids + scale/strength
   (`assets.rs:191-201`) → `MaterialTextures`
   (`render.rs:1607-1619`) → `TexturedBatch` ranges (built at
   `assets.rs:694-708`).
4. Mapped: `gpu_material_for_textured_range` sets
   `detail`/`wrinkle`/`detail_scale`/`wrinkle_strength` and keeps
   `surface: 0` with actor roughness/metallic (`render.rs:1645-1656`;
   the removed comment's reasoning — GTA specular is not a packed
   surface map — is preserved in the new doc comment `:1637-1644`).
5. Bound + uniforms set per object in the geometry pass:
   sampler uniforms pinned once to units 7/8
   (`crates/render/src/gpu_deferred.rs:2215-2216`, constants `:56-59`),
   `bind_unit(7, material.detail)` / `bind_unit(8, material.wrinkle)`
   at `:2284-2285`, `u_has_detail`/`u_has_wrinkle` from id≠0 at
   `:2273-2274`, `u_detail_scale`/`u_wrinkle_strength` at `:2276-2278`;
   locations resolved at `:1166-1181`; shader samples at `:228,242-247`.
   Units 7/8 do not collide with albedo/normal/surface (0/1/2) or the
   bone texture (6).
6. Pinned by tests at every seam: `assets.rs:1665-1671` (ids+scalars),
   `render.rs:2503-2531` (GpuMaterial fields), plus pre-existing
   render-crate shader/unit asserts (`gpu_deferred.rs:4679-4734`).

The only breaks in the chain are L6 (forward fallback), L7 (scalars
never authored), and L8 (scalars unsanitised) — the *maps and their
binding* are correct as claimed.

### Loader (`20fa163`) — other checks

- Mixamo direction preserved: `end > available` with
  `available = binary_len` admits views ending exactly at
  `binary_len` (all six Mixamo files' max view end == BIN length) and
  rejects views past it in both declared directions. Decoder slicing
  (`loader.rs:611`, `.get(start..end)` with checked adds `:608-610`)
  matches the validator backing store exactly for uri-less buffer 0.
- `buffer.uri.is_none()` gate: buffer-0 half matches the decoder;
  `uri` half is L1. External buffers still bound by declaration
  (`:493-495`) and never served from BIN (`:603-605`) — no cross-buffer
  aliasing, no uri fetching anywhere in the loader.
- `MaterialTextures` losing `Eq` (now `PartialEq` only, floats):
  no `Eq`/`Hash`/dedup consumer exists in `prologue/src` (grepped);
  compiles green.

## External (outside these commits; not counted above)

- **`byteStride` blindness (pre-existing, tracked as ROADMAP Next
  item 5).** `byte_stride` is parsed (`loader.rs:121`) but unused:
  the accessor check (`:508-544`) and `accessor_bytes` (`:608-611`)
  assume contiguous elements. Interleaved accessors are misdecoded,
  never OOB (`.get()` guards). `20fa163` did not touch this.
- **Specular conversion orphan question (pre-existing).**
  `GtaMaterial::set_map` converts GTA specular pixels to the deferred
  surface convention (`assets.rs:133-142`), but the deferred path
  explicitly never consumes it (`surface: 0`, `render.rs:1649`); the
  only remaining consumer is the forward shader reading `.r` of the
  *converted* texture (`crates/render/src/shader.rs:397`), i.e.
  `255 - g_orig`. Whether that is the intended scalar depends on GTA
  `_s` channel semantics, which this review cannot settle from the
  tree; the conversion predates `bacf659` (`df213e8`/`26d1d6d`) and
  the commit only removed its explanatory comment from the deferred
  call site. Worth a dedicated re-audit.
- **`hud.rs` PACK leak (pre-existing, benign).**
  `prologue/src/hud.rs:2026` sets `GL_PACK_ALIGNMENT = 1` in
  `read_framebuffer_rgba` and never restores it. The helper sets it
  fresh on every call and PACK affects only `glReadPixels`, so no
  current consumer is harmed; noted only because it is the one
  remaining global pixel-store leak adjacent to this change.
- **Invocation nit (this task's command line).** The specified
  two-filter cargo form fails argument parsing; see Tests run.
- **Full workspace suite not re-run by this reviewer** (targeted only,
  per task constraints). Leader-reported green at `8cb390a` is
  spot-verified for `ow-asset` loader and `ferge-prologue`
  assets/render subsets, not independently reproduced end-to-end.
