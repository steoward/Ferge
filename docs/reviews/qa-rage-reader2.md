# QA — RAGE reader adversarial review (reader2)

Scope: `crates/asset/src/rage.rs` at `ab51560` (file unchanged in `ab51560..HEAD`
— verified with `git log`/`git diff`, HEAD `e19e6c3`). Read-only review; no
source modified. Probes were run from a scratch crate in
`%TEMP%\opencode\rage-qa2` depending on `ow-asset` by path, driving only public
APIs (`RageGeometry::parse_at`, `RageDrawable::parse_at`, `RageTexture::decode_rgba`,
`RageTextureDictionary::parse_at`, `RageSkeleton::parse_fragment`,
`RageImage::decode_with_limit`, `RageImage::vec3_at`, …).

Baseline: `cargo test -p ow-asset` — **210 passed, 0 failed** (includes the
real-asset tests when assets are present and the existing fuzz/vector tests).

Severity key: High = memory/CPU exhaustion or silent wrong geometry on
attacker-controlled bytes reachable from a file. Medium = silent misdecode /
DoS reservation needing crafted records. Low = robustness/API-contract issues
not reachable from file bytes alone on 64-bit.

---

## F1 — High — Inflate error path formats the whole partial output; defeats the size cap and is retained across the zlib fallback

- `crates/asset/src/rage.rs:368` — `Err(error) => Err(RageError::Inflate(format!("{error:?}")))`.
  `miniz_oxide::DecompressError` derives `Debug` over its `output: Vec<u8>`
  field (miniz_oxide 0.8.9 `inflate/mod.rs:101-107`), so formatting it
  materialises the entire partial decompression as decimal text — while
  `error.output` is still alive.
- `crates/asset/src/rage.rs:331-334` — the resulting `raw_error` string is held
  live across the zlib fallback attempt, which allocates a second buffer of up
  to `limit` bytes. This contradicts the claim at `rage.rs:186-188`
  ("cannot allocate past the cap").
- Evidence (probe `inflate-errstr`, truncated raw stream, cap = payload):
  cap 262 144 → returned `Inflate` string **1 195 411 bytes (4.56× cap)**;
  cap 1 048 576 → **4 782 844 bytes (4.56× cap)**. Theoretical peak during
  formatting is output vec (≤ cap) + string (≤ ~5 chars/byte ≈ 5× cap), i.e.
  ~6× cap ≈ **1.5 GiB at the default 256 MiB cap**, before the fallback's own
  ≤ cap allocation. A small crafted file (zeros/pattern compress well) reaches
  this.
- Fix: never Debug-format the error struct. Use the status only, e.g.
  `format!("{:?}", error.status)` or `error.to_string()` (Display prints only
  the status text), and drop `error.output` explicitly first. Audit the
  `HasMoreOutput` branch (already safe — it does not format).

## F2 — High — Vertex channels read across the vertex boundary when format size < semantic width (guard checks the wrong size)

- `crates/asset/src/rage.rs:1867-1871` — the guard skips a channel only when
  `channel.offset + format.byte_size() > stride`.
- `crates/asset/src/rage.rs:1872-1918` — dispatch then reads a *fixed* semantic
  width regardless of format: Position/Normal `vec3_at` (12 B), TexCoord0
  `vec2_at` (8 B), Tangent `vec4_at` (16 B); BlendWeights/BlendIndices/Color0
  read 4 raw bytes ignoring format entirely.
- Evidence (probe `cross`, vertex data `[1.0 | 10,20,30 | 99]`, 4-byte stride):
  - Tangent/Float1 stride 4 → `v0.tangent = (1, 10, 20, 30)`, `v1.tangent = (10,20,30,99)` — v0's tangent is v1's position plus sentinel.
  - Position/Float1 stride 4 → `v0.pos = (1, 10, 20)` (reads into v1).
  - TexCoord0/Float1 stride 4 → `v0.uv = (0.25, 7.0)` (second component is v1's first float).
  - Normal/Short4 (8 B) stride 8 → `v0.normal.z = 42.0`, the first float of v1.
  - BlendWeights/Float4 → first 4 bytes of a float reinterpreted as u8 weights (`[0, 0, 0.502, 0.247]` for `1.0f32`).
  Reads stay inside the decompressed image (slice getters), so this is silent
  semantic overread into neighbouring vertices, not a memory-safety break.
  Real GTAV1/observed formats match the dispatch widths, so shipped assets are
  unaffected; any other declaration the buffer claims is silently misdecoded.
- Fix: gate each semantic on the width it actually reads
  (`required = match semantic { Position|Normal => 12, TexCoord0 => 8, Tangent => 16, _ => 4 }`,
  require `offset + required ≤ stride`), and preferably on the expected format
  per semantic (implement Half/Short converters or reject unsupported
  semantic×format pairs instead of reinterpreting bytes).

## F3 — Medium — Unbounded `Vec::with_capacity(index_count)` (and 4M-vertex reservation) before any bounds validation

- `crates/asset/src/rage.rs:1941` — `Vec::with_capacity(index_count)` where
  `index_count` is a raw `u32` from the index-buffer record (`rage.rs:1747-1751`), uncapped.
- `crates/asset/src/rage.rs:1857` — same pattern for vertices (count capped at
  4 000 000 at `rage.rs:1752`, still 4M × 96 B = 384 MB reservation).
- Evidence (separate probe processes `index-huge`/`vertex-huge`, 1-page image,
  data present for only 51 vertices / 1 408 indices):
  - `index_count = 0xFFFF_FFFF` → reserves **17.18 GiB** capacity request, returns after 217 µs having read 1 408 indices (Windows lazy commit makes this survivable here; the reservation itself is the flaw).
  - `vertex_count = 4 000 000` → 384 000 000-byte reservation, returns 51 vertices in 101 µs.
  On an allocator/commit-limited host the reservation aborts the process
  (`memory allocation … failed`); on 32-bit `0xFFFF_FFFF * 4` is a capacity
  overflow panic. All before checking that even one element byte exists.
- Fix: cap the reservation by bytes actually present:
  `reserve = min(count, (image.len() - data_offset) / elem_size)`, and cap
  `index_count` itself against available bytes (≤ available/2 or /4) rather
  than trusting the record. Grow amortised otherwise.

## F4 — Medium — Unknown packed-format nibbles (12–15) silently compact channel offsets

- `crates/asset/src/rage.rs:551-553` — `if size == 0 { continue; }` in
  `decode_channels`: the channel is dropped but `offset` is **not** advanced,
  so every following channel shifts toward 0.
- `crates/asset/src/rage.rs:1835` — nibbles 12–15 map to `VertexFormat::Unknown`
  (size 0).
- Evidence (probe `unknown`): flags Position|BlendWeights|Normal, nibbles
  `12, 9, -, 6` → channels `[BlendWeights@0, Normal@4]`; blend weights read the
  unknown Position bytes and Normal's x is garbage from bytes 4–8. With a real
  unknown-size channel in a buffer whose stride is correct, all later channels
  are misaligned while vertex stepping stays right — maximally silent.
- Fix: if any set bit has an unknown format, treat the declaration as invalid
  (return `None` from `read_vertex_declaration` / reject the geometry, or fall
  back only when the buffer stride matches the GTAV1 60). Never compact.

## F5 — Medium — Indices are returned unchecked against the decoded vertex count

- `crates/asset/src/rage.rs:1945-1956` — `read_indices` pushes every value read; no `value < vertex_count` check.
- `crates/asset/src/rage.rs:1772-1773` — it is also handed the *declared* vertex
  count, not `vertices.len()` after truncation.
- Evidence (probe `indices`): 1-vertex geometry returns `indices = [0, 999, 65535]`.
  Any downstream consumer that trusts the reader (the documented purpose) indexes out of bounds.
- Fix: validate against the actual decoded `vertices.len()` — reject the
  geometry (or truncate at the first out-of-range index) before returning.

## F6 — Medium — Texture dictionary clones mip data per entry with no dedup or total budget (allocation amplification)

- `crates/asset/src/rage.rs:994` — entry count is a raw `u16` (≤ 65 535).
- `crates/asset/src/rage.rs:1030` — each entry `.to_vec()`s its (clamped) mip
  slice; entries may all point at the same record/data.
- Evidence (probe `texture`): 64 KiB image, 64 entries → same texture record,
  each cloning 32 768 bytes → **1 998 848 bytes cloned from a 65 536-byte image (30.5×)**.
  Code bound: count 65 535 × available (up to a 256 MiB image) is a
  sequential-clone attempt orders of magnitude beyond RAM → allocation abort.
  The same repeat-pointer pattern exists in `RageDrawableDictionary::parse`
  (`rage.rs:790-798`, no dedup across entries; contrast the `seen` set at
  `rage.rs:837` inside one ped drawable).
- Fix: dedup by resolved texture-record offset (keep the ped `seen` pattern),
  and/or enforce a total copied-bytes budget proportional to `image.len()`;
  ideally store `Arc<[u8]>`/ranges instead of cloning per entry. The same
  applies to the unbounded texture-name `cstr_at` + `to_string` at
  `rage.rs:1005-1008` (see F8 fix: bounded string reads).

## F7 — Medium — Bone-array recovery scan is quadratic (unbounded `cstr` rescan per candidate)

- `crates/asset/src/rage.rs:2079-2106` — `recover_bone_array` tries every
  8-byte qword; each hit runs `cstr_at` (`rage.rs:244-248`), which linearly
  scans for a NUL with no length bound and no memoisation.
- Evidence (probe `bonescan`, image filled with `A`, every qword pointing at a
  no-NUL tail): 128 KiB → **1.65 s**; 256 KiB → **7.28 s** (4.4× for 2× input).
  Quadratic extrapolation: a ~4 MiB crafted fragment (tiny when DEFLATE-compressed)
  costs on the order of half an hour of CPU in `RageSkeleton::parse_fragment`.
- Fix: bound name reads in the scan (bone names are short — check the `SKEL_`
  prefix via a ≤5-byte slice and require a NUL within e.g. 128 bytes before the
  full `cstr`), or pre-index string starts once. Apply the same bounded read to
  texture bone-name paths.

## F8 — Low-Medium — Bone validation holes: NaN quaternion accepted, zero/huge scale accepted, unbounded bone-name clone

- `crates/asset/src/rage.rs:2133-2140` — quaternion check
  `(length - 1.0).abs() > 0.01`: for a NaN quaternion `length` is NaN and the
  comparison is **false**, so the bone passes.
- `crates/asset/src/rage.rs:2150-2155` — scale is checked only for finiteness.
- `crates/asset/src/rage.rs:2124-2129, 2160` — name must merely be non-empty;
  `name.to_string()` clones an unbounded string (repeated pointers to one huge
  name × up to `MAX_BONES` records is a further clone amplifier).
- Evidence (probe `bone`): NaN-quat root → `bones=1, rot.x = NaN`;
  zero-quat → correctly rejected; scale `[0,0,0]` and `[1e38, -1e38, 3]` →
  both accepted as valid bones.
- Fix: require all quaternion components finite and `length.is_finite()`;
  validate scale finite, non-zero and within a sane magnitude band; bound bone
  name length (e.g. ≤ 128 bytes) before cloning.

## F9 — Low — Truncated declaration record collapses to all-Float1 channels; graphics-encoded declaration pointer falls back silently

- `crates/asset/src/rage.rs:1797-1799` — `flags`/`packed` use `unwrap_or(0)`;
  a declaration whose packed `u64` lies beyond the image end yields nibble 0
  (Float1) for every channel instead of a fallback.
- `crates/asset/src/rage.rs:1794` — declaration pointer resolved with
  `system_ptr` only, unlike buffers/data which use `resolve_any`
  (`rage.rs:1740-1741, 1853`).
- Evidence (probe `decl`):
  - Declaration at `0xFF8` in a 4 KiB image (packed word at EOF) with GTAV1
    flags/stride 60 → channels `[Position/Float1@0 … Tangent/Float1@24]`;
    blend weights read Position.Y/Z bytes (`[0,0,0,0.251]`).
  - Declaration pointer encoded in the graphics arena → silently GTAV1
    fallback (`flags = 0x405F`) despite a valid `0x0059` declaration present.
- Fix: require `decl_offset + 16 ≤ image.len()` else fall back/reject; resolve
  the declaration (and shader/LOD arrays, `rage.rs:738, 744` — same
  system-only pattern) via `resolve_any` for consistency.

## F10 — Low — Shader group: 8-entry hard cap and `break` on one bad pointer discards later valid entries

- `crates/asset/src/rage.rs:1625` — `for slot in 0..8` (same cap pattern at
  `rage.rs:1680` for LODs).
- `crates/asset/src/rage.rs:1632-1643` — unresolvable entry pointer or
  truncated entry `break`s the loop, while a null parameter pointer
  `continue`s: inconsistent lossiness, and the single-entry-per-pointer design
  (correct per se, see Verified) makes later pointers independent.
- Evidence (probe `shader`): 10 valid LOD pointers → 8 shaders;
  first pointer bad + 2 valid after → **0 shaders**.
- Fix: `continue` on unresolvable/truncated entries (keep `break` only on the
  null terminator), and size the loop from the group count field or a larger
  documented cap with a test pinning the real maximum.

## F11 — Low — Public `parse_at` offsets panic on addition overflow (debug); `vec3_at`/`u32_at` are safe

- `crates/asset/src/rage.rs:713` (`RageDrawable::parse_at`),
  `rage.rs:993` (`RageTextureDictionary::parse_at`),
  `rage.rs:1732` (`RageGeometry::parse_at` via `parse_geometry`).
- Evidence (probe `overflow`, `catch_unwind`): all three **panic**
  `attempt to add with overflow` at `usize::MAX - 1` in a debug build (release
  wraps and reads bogus small offsets); `vec3_at(usize::MAX-1)`,
  `vec4_at(usize::MAX-5)`, `u32_at(usize::MAX)` do **not** panic (the first
  `f32_at` short-circuits).
- Reachability: internal callers pass resolved offsets `< image.len()`, so file
  bytes alone cannot reach this on 64-bit; it is an API-robustness issue for
  the `pub` entry points. Fix with `checked_add` returning `Truncated`/`None`.

## F12 — Low — Texture decoder ignores `stride` while the parser sizes data by it; unknown formats allocate before validation

- `crates/asset/src/rage.rs:1023-1030` — parser computes mip-chain length from
  `stride * height` quartered per level.
- `crates/asset/src/rage.rs:914-966` — `decode_rgba` never reads `self.stride`;
  BC decoders assume tightly packed block rows, uncompressed formats assume
  tight rows.
- Evidence (probe `texture`): DXT1 4×8 with `stride = 16` and padded rows
  `[red, junkWhite, blue, junkWhite]` → block-row 1 decodes **white (junk)**
  instead of blue.
- `crates/asset/src/rage.rs:920-924` — the RGBA output `vec![0; …]` is allocated
  before the format `match` (unknown format at exactly the cap allocates then
  returns `None`; measured only ~37 µs here due to lazy zero pages, hence Low).
- Fix: either honour `stride` (row/block-row offset = `stride`) in the
  decoders or validate `stride == tight row size` for the format in the parser
  and clamp/reject mismatches; check format support before allocating.
  (Real GTA strides appear tight, so this is a correctness trap, not a live bug.)

## F13 — Info — Pointer resolution masks the upper 32 bits instead of rejecting them

- `crates/asset/src/rage.rs:232` — `pointer & 0xFFFF_FFFF`; a value like
  `0x1_5000_0010` resolves identically to `0x5000_0010`. No out-of-image access
  results (result is range-checked at `rage.rs:237`), but it diverges from the
  stricter sibling parsers. Fix (optional): reject `pointer >> 32 != 0`.

## F14 — Info — Vertex floats are not finite-checked

- `crates/asset/src/rage.rs:1874-1891` — positions/normals/UVs/tangents are
  accepted bit-for-bit (NaN/Inf included), unlike bone translation/scale.
  Downstream math inherits NaNs. Optional: finite-check or document that
  callers must validate (the real-asset tests assert unit normals but the
  parser does not enforce anything).

---

## Verified OK (negative results)

- **GTAV1 flags/layout**: `0x405F` → 7 channels, stride 60, offsets
  0/12/16/20/32/36/44 (existing test `gta_v1_flag_word_is_405f…` + probe fallback dump). `0x0059` static layout correctly distinct.
- **Semantic-bit nibble indexing**: nibble *b* = format of bit *b* (not a cursor) — existing test and probes confirm (Tangent-only decl reads nibble 14). The bug is only in F2/F4 handling of hostile words.
- **Declaration pointer source**: read from vertex-buffer `+0x30` (`rage.rs:1791`), geometry `+0x30` decoy ignored (existing test). Source is correct; F9 covers its guards.
- **Buffer stride guard**: buffer stride is authoritative for stepping, surplus
  bytes are not invented as channels (existing test); channels beyond a small
  buffer stride are skipped to defaults (probe `decl`: stride 8 vs decl 60 →
  default position/weights, no cross-read for format-sized channels); zero
  strides fall back to packed size 60.
- **Shader group single-entry**: one 48-byte entry per LOD pointer, non-contiguous
  entries found, contiguous-run decoy not swallowed (existing test; probe hashes
  per slot). Only the cap/break behaviour (F10) is lossy.
- **Bone scale offset**: `+0x10` bind scale read correctly (existing test with
  non-unit scale; probe reproduces offsets) — validation gaps are F8.
- **Decompression cap boundary exactly at limit**: inclusive and correct.
  Probe `inflate`: zeros/pattern/random × raw/zlib × 1/4/16/64 pages —
  `cap = size` → Ok(size) in all 24 cases; `cap = size − 1 page` → `TooLarge`;
  `limit = 0/1` → `TooLarge`. (The F1 defect is only in the non-`TooLarge`
  error formatting.)
- **Zlib fallback double-allocation (heap buffers)**: the raw attempt's output
  vec is dropped on error and `TooLarge` short-circuits without a second attempt
  (`rage.rs:330, 333`); sequential peak is one capped buffer — *except* the
  F1 formatted string, which is retained across the fallback.
- **Texture cap boundary**: `8192×8192` (exactly 256 MiB) decodes `Some(268435456)`;
  `8193×8192` → `None` before allocation. Absurd `65535×65535` rejected by
  `checked_mul` (existing tests).
- **Truncated mip chain**: parser clamps the copied slice to bytes present
  (`rage.rs:1029-1030`, saturating arithmetic) — no overread; BC1/2/3/7
  decoders stop at the first incomplete block via `data.get(..)` and leave the
  tail zeroed (existing tests + probe lengths 0–39 per format).
- **BC7 mode edge cases**: reserved mode (all-zero block) → transparent black;
  probe `fuzz`: 4 648 runs (random bodies × all 9 formats, BC7 first-byte mode
  sweep × {0x00,0xFF,0x55,0xAA} fills × odd dims incl. 1×1/1×4/4×1/5×7,
  truncated lengths) — **0 panics**, output length always `w*h*4`. All-mode
  reference vectors in-tree pass.
- **Random-bytes panics**: none found in texture decoders or the texture
  dictionary parser (in-tree fuzz tests + probe; `u8/u16/u32/u64_at` are
  slice-`get` based and overflow-safe; see F11 for the three `parse_at` exceptions).
- **Uncompressed formats**: A8R8G8B8/X8R8G8B8 BGRA swizzle, A8B8G8R8 identity,
  L8/A8 expansion, and truncated-tail zeroing all match known vectors
  (in-tree tests pass; unknown formats ATI1/ATI2/A1R5G5B5 → `None`).

## Method / artefacts

- Baseline: `cargo test -p ow-asset` → 210 passed.
- Probes: scratch crate `%TEMP%\opencode\rage-qa2` (not in the repo), modes:
  `cross, unknown, decl, indices, shader, bone, inflate, inflate-errstr,
  overflow, texture, fuzz, bonescan, index-huge, vertex-huge` (the two
  `*-huge` modes run as separate processes). No repository files were modified
  for probing; this report is the only file written in the repo.
- Pre-existing uncommitted changes in other crates were left untouched.
