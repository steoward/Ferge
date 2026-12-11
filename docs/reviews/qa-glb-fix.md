# QA — GLB buffer-0 fix review (`2209574`)

Read-only review of commit `2209574` "fix(asset): validate buffer 0 against the
BIN chunk actually present" (`crates/asset/src/loader.rs`, +15/−4, no tests in
the commit). HEAD verified as `22095749e7616efbf775530fbb78e88d03146797`.

Inputs read: `AGENTS.md`, `docs/agent-dispatch.md`, and the H1 finding. Note:
`docs/reviews/qa-wave5-render-asset.md` and `docs/reviews/qa-wave7-merges.md`
do **not** exist in this tree; H1 is in `docs/reviews/qa-wave3-render-asset.md:40-45`
(also tracked in `docs/reviews/roadmap-sync-2.md:69,151,222`).

## Direct answers

1. **Can a hostile GLB make an accessor read past the real BIN bytes?**
   No memory-unsafe read and no panic in-tree — but yes, the validator still
   *admits* layouts past the BIN chunk when `byteLength` is overstated (M1);
   the decode path then returns `None` instead of the load failing.
2. **Is the `view.buffer == 0 && buffer.uri.is_none()` gate right?**
   Partly. The `buffer == 0` half matches the decoder exactly. The `uri` half
   does not: the decoder never checks `uri`, so validator and decoder disagree
   for a uri-bearing buffer 0 (L1), and a second uri-less buffer is accepted
   even though it can never be decoded (L2).
3. **Do the Mixamo assets load?** Yes — all six pass the new bound structurally,
   and the two exercised end-to-end by the skinned tests load for real (below).
4. **Full workspace suite?** Not re-run by this reviewer (per task: no long
   builds); leader-reported green. Targeted subsets re-run green (below).

## Summary

| Severity | Count |
|---|---|
| High | 0 |
| Medium | 1 |
| Low | 4 |

Top finding: **M1** — `max(declared, binary_len)` still validates against more
bytes than are present whenever the declared length *overstates* the BIN chunk,
contradicting the commit's own "never more" comment (`loader.rs:480-484`).
No High: safe-Rust `.get()` slicing in the decoder prevents any out-of-bounds
read or panic, so the residual defect is a broken validation contract with
silent downstream degradation, not memory unsafety.

## Tests run (reviewer, this session)

| Command | Result |
|---|---|
| `cargo test -p ferge-prologue --lib skinned::` | **33 passed**, 0 failed (incl. `mixamo_clip_retargets_onto_the_gta_skeleton`, `gta_ped_mesh_renders_with_retargeted_mixamo_clips`) |
| `cargo test -p ow-asset --lib` | **358 passed**, 0 failed |
| `cargo test --test gltf_tests` (root `ferge` package) | **17 passed**, 0 failed |
| `cargo test -p ow-asset --lib loader::` | **8 passed**, 0 failed |
| Python structural parse of all six `game/assets/animations/*.glb` | each 2,013,744 B; BIN chunk 1,977,764 B; `buffers[0].byteLength` 1,892,964; 104 views; max view end **1,977,764** == BIN length; 54 views over declared (first: view 50) — all six pass `end <= max(declared, BIN)` at the boundary |
| Temp PoC crate against `ow-asset` (outside repo, deleted after) | see evidence under M1/L1/L2 |

Mixamo end-to-end note: `prologue/src/skinned.rs:2190-2194` (`load_local`)
`expect("GLB loads")` on `michael_walk_mixamo.glb` and `with_sprint`
(`:2196-2204`) on `michael_snow_sprint.glb`; the files are present in-tree, so
these passes are real loads, not the `let Some(..) else { return }` early-out.

---

## Medium

### M1 — `max(declared, binary_len)` admits bufferViews past the real BIN chunk when `byteLength` is overstated

- **Where:** `crates/asset/src/loader.rs:485-490` (the fix itself);
  validator contract at `:451-455`.
- **Evidence (trace):** the accessor-vs-view check (`:502-538`) guarantees
  `accessor.byte_offset + len <= view.byte_length` (`:528`, checked arithmetic
  `:503,520-527`), and the view check now guarantees
  `view.byte_offset + view.byte_length <= max(declared, binary_len)`. When
  `declared > binary_len`, a view+accessor can therefore lie entirely past the
  BIN bytes the loader actually holds. The decode path is safe — `accessor_bytes`
  (`:592-605`) uses checked adds (`:602-604`) and `buffer.get(start..end)` on
  `self.binary` (`:600,605`), returning `None`; typed readers propagate it
  (`:615,668,699`). But `load_glb`/`load_gltf_from_bytes` (`:74-91`) still
  return `Ok`, breaking the function's stated guarantee that layout "cannot be
  indexed safely" is rejected at load. Downstream this is silent degradation,
  not an error: `prologue/src/skinned.rs:251-304` falls back to default
  normals/UVs and sequential indices, `:1992-1996` silently skips animation
  channels whose samplers return `None`, and `prologue/src/assets.rs:731-734`
  silently skips primitives whose POSITION returns `None`.
- **Evidence (executed PoC, temp crate, removed):**
  - declared=100, BIN=8 B, view `50..54`, accessor inside view →
    `LOAD OK … accessor_bytes=None` (via `load_gltf_from_bytes` and via a real
    GLB container through `load_glb`).
  - declared=100, supplied binary=0 B, view `0..4` → `LOAD OK … None`.
  - declared=100, BIN=8 B, view `6..10` (straddling) → `LOAD OK`, accessor at
    view start reads byte 6 — view admitted past BIN though this accessor is fine.
  - Control beyond both (declared=4, BIN=8, view `8..12`) → correctly rejected.
  - Understated direction (declared=4, BIN=8, view `4..8`) → loads and reads
    the tail byte — the Mixamo case works (case A).
- Pre-commit status: the overstated direction is pre-existing (previously the
  bound was `declared` alone); the commit's title/comment ("validate against
  the BIN chunk actually present", "never more") overclaims for this direction.
  It is an incomplete fix, not a new regression.
- **Fix:** for a uri-less buffer 0 the only readable backing is the supplied
  binary, so bound by it exactly: `available = binary_len` (drop `.max(..)`),
  keeping `buffer.byte_length` for other buffers; update the comment. Views
  within the BIN still pass even when declared understates it, so Mixamo is
  unaffected; only views past the BIN (today unreadable, `None`) become load
  errors. Add the PoC cases B/E as regression tests (see L3).

---

## Low

### L1 — Validator's `uri` gate disagrees with the decoder, which ignores `uri` entirely

- **Where:** gate at `crates/asset/src/loader.rs:485`; decoder at `:592-600`
  (checks only `view.buffer != 0`, then slices `self.binary` regardless of
  `buffers[0].uri`).
- **Evidence (executed PoC):**
  - `buffers[0] = {byteLength:4, uri:"ext.bin"}`, supplied/BIN bytes = 8,
    view `4..8` → **`LOAD ERR`** "byte range 4..8 exceeds … available length 4"
    — although the bytes are present and `accessor_bytes` would happily serve
    them from `self.binary`. Reproduced end-to-end through `load_glb` with a
    real BIN chunk (case G).
  - Same uri shape overstated (declared=100, bytes=8, view `50..54`) → loads,
    then `accessor_bytes=None` (same root cause as M1).
- Impact is correctness/consistency only: spec-invalid GLBs (buffer 0 must not
  carry a `uri` in GLB) are falsely rejected, and no hostile gain exists — the
  loader never fetches any `uri` (no file/network access in `loader.rs`;
  cf. `:83-84`), so a uri can neither leak external bytes nor redirect reads.
  For `.gltf` via `load_gltf_from_bytes`, an understated declared length on a
  uri buffer 0 whose bytes the caller supplied is likewise rejected.
- **Fix (minimal, pick one side and make them agree):** either (a) mirror the
  validator in the decoder — `accessor_bytes` returns `None` when
  `buffers[view.buffer].uri.is_some()` (consistent with `unsafe`-free "external
  buffers are never served from the BIN chunk", `:595-599`, and test
  `accessors_into_external_buffers_are_not_served_from_the_binary_chunk`
  `:854-862`); or (b) drop the `uri` condition in the validator and treat the
  supplied binary as buffer-0 backing regardless of `uri`, accepting the
  structural-only `.gltf` trade-off. (a) is the smaller, safer change; no
  in-tree caller of `load_gltf_from_bytes` supplies bytes for a uri buffer 0
  (only tests, all uri-less).

### L2 — A second uri-less buffer is accepted at load but can never be decoded

- **Where:** `crates/asset/src/loader.rs:462-489` (non-zero buffers bound by
  their declared length, `uri` unchecked); decoder `:597-599` returns `None`
  for every `view.buffer != 0`.
- **Evidence (executed PoC):** `buffers = [{byteLength:8}, {byteLength:1000}]`
  (second uri-less), view on buffer 1 at `500..504` → `LOAD OK,
  accessor_bytes=None`. In a GLB only buffer 0 may omit `uri`; a uri-less
  buffer *n*≠0 is spec-invalid and permanently unreadable here.
- No security impact: the `buffer != 0` decoder gate means the BIN chunk is
  never misread as buffer 1 (pinned by test `:854-862`). Same undecodable
  status as external-uri buffers, which are undecodable by design.
- **Fix:** reject `uri.is_none() && index != 0` in `validate_buffer_layout`
  (typed `InvalidValue { member: "buffers.uri", .. }`), or document the
  undecodable-by-design status alongside the external-buffer case.

### L3 — No regression test was added for either direction of the fix

- **Where:** commit `2209574` touches only `loader.rs` validation (1 file);
  existing tests at `crates/asset/src/loader.rs:790-826` cover only
  declared==BIN and beyond-both shapes.
- **Evidence:** `rejects_a_buffer_view_larger_than_its_buffer` (declared=8,
  BIN=8, view `4..12`) still passes under both old and new bounds and does not
  pin the Mixamo shape (declared<BIN, accessor in the tail — the H1 regression
  class, explicitly requested in `qa-wave3-render-asset.md:45`) nor the
  overstated shape (declared>BIN, M1). The `max()` semantics are therefore
  unpinned and could silently flip.
- **Fix:** add three tests next to `:805`: (1) understated declared loads and
  its last accessor reads the BIN tail; (2) overstated declared with a view
  past the BIN is rejected (with the M1 fix); (3) boundary view with
  `end == binary_len` passes (the Mixamo shape: max view end == 1,977,764).

### L4 — Returned document still carries the understated `buffers[0].byteLength`

- **Where:** validator uses `max(..)` only locally (`loader.rs:485-489`); the
  parsed document is returned unchanged (`:394-407`, buffers at `:402`).
- **Evidence:** after a successful Mixamo load, `document.buffers[0].byte_length`
  remains 1,892,964 while views extend to 1,977,764 — a self-inconsistent
  public `GltfDocument`. No in-tree consumer reads `buffers[].byte_length`
  (grepped `crates/` + `prologue/` + `tests/`), so impact today is limited to
  external consumers of the pub fields; it was also the "optional" half of the
  wave-3 fix suggestion (`qa-wave3-render-asset.md:45`).
- **Fix:** when the uri-less-buffer-0 bound is `binary_len` (M1 fix), rewrite
  `buffers[0].byte_length` to the effective length before constructing
  `GltfDocument`, or document that the field is exporter-declared and may
  understate the BIN chunk.

---

## External (outside this commit; not counted above)

- **`byteStride` blindness (pre-existing, wave-3 M4).** `byte_stride` is parsed
  (`loader.rs:121`) but never used: the accessor check (`:528`) and
  `accessor_bytes` (`:592-605`) assume contiguous elements. Interleaved
  accessors are misdecoded (wrong floats, or `None`), never out-of-bounds
  (`.get()` still guards). Not touched by `2209574`; tracked already.
- **BIN padding in `binary_len`.** `bin_payload` returns the chunk-length slice
  (`crates/asset/src/glb.rs:231-242`), which includes up to 3 alignment pad
  bytes; views into those pad bytes read as zeros rather than failing. Benign,
  matches other loaders' chunk-as-buffer treatment.
- **Working tree:** an unrelated uncommitted `README.md` modification was
  present during review; not made or touched by this reviewer.

## Checked, no defect found

- **No OOB read / panic path:** view end uses `checked_add` (`loader.rs:472-479`),
  accessor length `checked_byte_length` (`:503`; `model.rs:173-176`), accessor
  end checked (`:520-527`); decoder re-checks start/end and uses `.get`
  (`:602-605`); typed readers propagate `None` and read via `.get`
  (`:615,625-654,668-699`). No `unsafe` in `loader.rs`. No in-tree code slices
  `LoadedModel.binary` directly (grepped whole workspace) — all consumers go
  through `accessor_bytes/f32/u32/joints`.
- **BIN source integrity:** `read_glb_chunks` bounds every chunk payload by the
  declared total length (`glb.rs:154-167`); `load_glb` copies the first BIN
  chunk (`loader.rs:77`) and passes that same slice's length to the validator
  (`:164`) and stores it as `binary` — validator and decoder agree on the
  backing store for the uri-less case.
- **Cross-buffer misread:** impossible — `accessor_bytes` returns `None` for
  `view.buffer != 0` (`:597-599`), and the validator's `buffer == 0` condition
  matches. A hostile second buffer cannot alias BIN bytes.
- **`uri` fetching:** none anywhere in the loader path; uris are inert strings
  (`:101-104`), so no SSRF/file-read surface was introduced or widened.
- **Mixamo boundary:** `end > available` (not `>=`) correctly admits a view
  ending exactly at the BIN length (all six assets' max end == 1,977,764).
- **Overflow:** `max()` and the retained `checked_add`s introduce no overflow;
  `binary_len` is an in-memory slice length by construction.
