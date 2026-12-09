# Format gaps closed — `docs/RAGE_FORMAT_NOTES.md` §9 (local-files investigation)

Scope: the four §9 items assigned to this pass — (1) animation-clip on-disk
layout (`gr::AnimHierarchy` clip payload), (2) ped vertex-declaration field
encoding vs the GTAV1 weapon layout, (3) the two unknown floats at drawable
`+0x40/+0x44`, (4) the unknown shader field at `+0x12` and reserved fields
`+0x18/+0x1C/+0x20/+0x28`.

Every claim below is tagged **[O]** (direct observation from a named local
file at a named offset) or **[I]** (inference). Where the evidence contradicts
§1–§8 of `RAGE_FORMAT_NOTES.md` or the current reader in
`crates/asset/src/rage.rs`, that is stated explicitly.

No asset bytes were copied into this repo or this document. All probing was
done read-only, in memory, by throwaway Python scripts kept in
`%TEMP%\opencode\` (never in the repo), reimplementing only the already
understood parts of `rage.rs` (RSC7 raw-DEFLATE body, `0x50000000` /
`0x60000000` pointer resolution) plus in-memory RPF7 parsing mirroring
`crates/asset/src/rpf.rs`. Quoted values are scalar fields, hashes and counts,
plus the clip/bone *names* needed as evidence.

---

## 0. Sources, provenance, and archive encryption

### 0.1 Files used

| Population | Source | Count |
| --- | --- | --- |
| Loose `.ydr/.ydd/.yft` (previously extracted from the install; stored under `game/assets/extracted/…` and `game/assets/raw_gta/…`) | repo tree, read-only | 6 `.ydr`, 36 `.ydd`, 11 distinct `.yft` |
| Fresh `.ycd` (+ matching vehicle `.yft` skeletons for cross-checks) | `D:\Games\Grand Theft Auto V\x64e.rpf` → `levels/gta5/vehicles.rpf`, read in memory only | 12 `.ycd` |

There are **no loose `.ycd/.ydr/.ydd/.yft` files anywhere in the install tree**
except mod-authored `.ytyp` files. **[O]**

### 0.2 Which archives are readable, which are AES-encrypted

- The stock install archives (`x64a.rpf`…`x64w.rpf`, `common.rpf`,
  `update\update.rpf`, most `update\x64\dlcpacks\*\dlc.rpf`) carry encryption
  word `0x0FEFFFFF` ("NG"). Their 16-byte RPF7 headers are plaintext, but TOC
  entries and name tables are not **[O]**.
- The `mods\` copies (`mods\x64e.rpf`, `mods\update\update.rpf`,
  `mods\update\update2.rpf`, several `mods\...\dlcpacks\*\dlc.rpf`) and the
  root `x64e.rpf` are `OPEN` (`0x4E45504F`) and fully TOC-readable **[O]**.
- Inside `x64e.rpf`, only `levels/gta5/vehicles.rpf` is itself `OPEN`; every
  other inner archive checked (componentpeds/streamedpeds/weapons/pedprops,
  icons, paths, minimap, lodlights — 21 archives) is NG **[O]**.
- The ped clip-set archives are likewise NG even when their outer archive is
  OPEN. Example: `mods\update\x64\dlcpacks\patch2023_02\dlc.rpf` (OPEN) →
  `x64/anim/ingame/clip_anim@.rpf` and `clip_melee@.rpf` have header encryption
  word `0x0FEFFFFF` and non-printable name tables (26/96 and 10/32 printable
  bytes in the first name-table window) **[O]**. The same holds for
  `clip_veh@.rpf` / `clip_weapons@.rpf` under `patchday27ng`, and for
  `x64/patch/anim/expressions.rpf` / `networkdefs.rpf` inside
  `mods\update\update.rpf` **[O]**.

Conclusion: ped/multi-clip `.ycd` dictionaries live only in NG archives and
were **not** read. The only readable `.ycd` population on this machine is the
12 single-clip vehicle files in the OPEN `vehicles.rpf`. All anim conclusions
below are therefore based on single-clip dictionaries; extrapolation to
multi-clip clip-sets is marked as such. **[O]**

### 0.3 RPF-resident resource payloads vs loose files

A resource entry inside an RPF does **not** start with a plaintext RSC7
header. For `policeold1.yft` (present both loose in the repo and in
`vehicles.rpf`): the loose file is `RSC7` header (magic, version `162`,
system `0xA01612A3`, graphics `0x20000000`) + raw DEFLATE; the RPF entry is
16 non-header bytes + the **identical** DEFLATE stream starting at entry+16
**(byte-identical stream verified)**; the TOC entry carries system/graphics
flags in its last two words (`0xA01612A3`, `0x20000000`) **[O]**. All
RPF-resident probing below therefore inflates from entry+16. The semantics of
the in-archive 16-byte prefix were not established and are not needed here.

### 0.4 `.yft` fragments carry no animation clips

The decompressed images of `player_zero.yft` and `policeold1.yft` contain zero
occurrences of the clip-record signature found in §1 (vftable word
`0x405A4088` + refcount 1) and zero `".clip"` strings **[O]**. A `.yft`
fragment is skeleton + drawable only; the clip payload lives exclusively in
`.ycd` dictionaries.

---

## 1. Animation clips — `gr::AnimHierarchy` clip payload in `.ycd`

### 1.1 Method

Parsed the 12 `va_*.ycd` entries of the OPEN `vehicles.rpf` (their names:
`va_carbonizzare`, `va_cogcabrio`, `va_cuban800`, `va_felon2`, `va_issi2`,
`va_ninef2`, `va_rapidgt2`, `va_sentinel2`, `va_surano`, `va_tornado2`,
`va_utillitruck`, `va_zion2`). Each payload inflates to a page-aligned image
(8192 B ×9, 16384 B ×3). TOC flags are system `0x20020000` /
graphics `0xE0000000` for the 2-page files and `0x20040000` / `0xE0000000`
for the 3 4-page files **[O]**. Records were located by their vftable words
(the `0x1405xxxxx` pointers stored at record+0 in every record examined) and
followed pointer-by-pointer.

### 1.2 Container → dictionary root → hashmaps

**[O]** Image+0 is a 0x30-byte dictionary root (vft `0x40570818`, refcount 1):

| Offset | Observed (all 12 files) |
| --- | --- |
| `+0x08` | ptr → sub-record A (sparse; e.g. cuban800 @ image `0x490`) |
| `+0x10` | `0` |
| `+0x18` | ptr → hash-map record (vft `0x405A5C08`) |
| `+0x20` | bytes `01 01 00 00 00 00 00 00` — pair of `1`s for the single clip |
| `+0x28` | ptr → sparse sub-record C |

**[I]** `+0x20` is a count/capacity pair for the clip collection (both `1`
because every readable file holds exactly one clip; multi-clip behaviour
cannot be verified from readable files).

**[O]** Two hash-map-like records hang off the root (root+0x08 target and
root+0x18 target, plus a third reached via the clip/hierarchy records). Each
has the recurring header u16 pattern `[11, 1, 0, 256]` (bytes
`0B 00 01 00 00 00 00 01`), a u32 bucket-slot array, and 16-byte entries
`{u32 hash; u32 0; u64 ptr}`. The hash is the **Jenkins one-at-a-time hash of
the clip basename**, verified three ways **[O]**:

- `joat("drophatch") = 0xB0A59EA8` — found in `va_cuban800.ycd` hash entries
  (image `0x410`, `0x470`), one pointing at the clip record, one at the
  hierarchy record.
- `joat("roof") = 0xBC96A7E5` — found twice in `va_felon2.ycd` (`0x24F0`,
  `0x2510`).
- `joat("crane") = 0x5E2E6CB6` — found twice in `va_utillitruck.ycd`
  (`0x4B0`, `0x510`).

The bucket-array encoding (slot values such as `0x00003D75`, `0x01013D75`
seen in cuban800) was **not** decoded; the entry-level layout above is the
observed part.

### 1.3 Clip record (`gr::AnimClip`, vft `0x405A4088`)

**[O]** One clip per file. Layout (offsets relative to the clip record;
"all 12" = holds in every file examined):

| Offset | Type | Observed value / meaning |
| --- | --- | --- |
| `+0x00` | u64 | vftable `0x1405A4088`; `+0x04` u32 refcount = 1 |
| `+0x08` | u64 | 0 (all 12) |
| `+0x10` | u64 | 1 (all 12) |
| `+0x18` | ptr | clip name string: `pack:/roof.clip` (×10), `pack:/drophatch.clip`, `pack:/crane.clip` |
| `+0x20` | u16[2] | consecutive pair `(n, n+1)`: roof files `(15,16)`, crane `(16,17)`, drophatch `(20,21)` — **meaning unknown** (constant per clip type, independent of duration/bones) |
| `+0x28` | ptr | cuban800: `0x50000000` (image base). Single-file observation; not generalised |
| `+0x30` | u64 | 1 (all 12) |
| `+0x38` | ptr | → hash-entry record whose entry points back at this clip |
| `+0x40` | ptr | → second hash-entry/wrapper record |
| `+0x48` | u64 | 1 (all 12) |
| `+0x50` | ptr | → hierarchy record (§1.4) |
| `+0x58` | u32 | 0 |
| `+0x5C` | f32 | **duration, seconds** (1.7000 cuban800 … 10.7000 sentinel2) |
| `+0x60` | f32 | 1.0 (all 12) **[I:** default blend weight / rate; semantics unproven**]** |
| `+0x64` | f32 | 0.0 (all 12) |
| `+0x68..+0x8F` | — | zero (all 12) |
| `+0x90` | ptr | → hierarchy hash-entry record (hash + ptr → hierarchy) |

### 1.4 Hierarchy record (`gr::AnimHierarchy`, vft `0x405A58F0`)

**[O]** Reached via clip+0x50. All-12 observations:

| Offset | Observed value / meaning |
| --- | --- |
| `+0x10` | u16s `[0x0101, 0, frameCount, Y]` |
| `+0x14` | u16 **frameCount = duration × 30 + 1, exact in all 12** (e.g. cuban800 1.7 s → 52; felon2 10.1 s → 304; cogcabrio 7.8667 s → 237) |
| `+0x16` | u16 `Y`: 63, 111, 159, 223, 239, 271, 303, 319, 79, 143 (per file, §1.6 table) — **not** skeleton bone count (measured bone counts: cuban800 70, carbonizzare 80, felon2 82, ninef2 84, sentinel2 85, vs Y = 63, 111, 159, 319, 111) **[O, ruled out]**; equals `maxChunkFrames − 1` in all 5 multi-chunk files **[O]** but deviates by −1…+11 from frameCount in single-chunk files — **meaning unresolved** |
| `+0x18` | f32 duration — exact duplicate of clip+0x5C in all 12 **[O]** |
| `+0x1C` | u32 hash, differs per file (e.g. cuban800 `0x494D974D`); not Jenkins-OAT/CRC32 of the clip-name candidates tested **[O]**; meaning unknown |
| `+0x38` | u32 = `firstChunkTotalSize` in low u16, `2` in high u16 (all 12) **[O]** — low half equals chunk-0 blob's `+0x10` field (§1.5) in all 12 |
| `+0x40` | atArray `{u64 data; u16 count; u16 capacity}` → array of chunk-blob pointers; count = chunk count (1–3); count==capacity in all 12 |
| `+0x50` | atArray `{data; count; capacity}` → record region containing hierarchy hash entries; counts 6…36 per file — **semantics unresolved** (candidate: hierarchy bone/hash table size) |

### 1.5 Chunk blobs (track-data records)

**[O]** Each element of the hierarchy `+0x40` array points directly at a
chunk blob. 18 chunks total across the 12 files. Blob header (0x28 bytes):

| Offset | Observed |
| --- | --- |
| `+0x00` | u32 hash, differs per chunk (e.g. cuban800 chunk `0x5D6D9897`). **Not** Jenkins-OAT or CRC32 of any bone-name string in the matching vehicle `.yft` skeleton pool (tested cuban800, felon2, carbonizzare, sentinel2 pools; relevant names present, e.g. cuban800 `door_hatch_l/r`, felon2 `roof`, `boot`) **[O, ruled out for those candidates]** |
| `+0x04` | u32 `sizeA` (354 cuban800 … 5826 ninef2) |
| `+0x08` | u32 = 0 (18/18) |
| `+0x0C` | u32 `sizeC` (88 cuban800 … 4420 tornado2) |
| `+0x10` | u32 = `sizeA + 32` (18/18 exact) **[O]** |
| `+0x14` | packed small fields (below) |
| `+0x16` | u16 = **chunk frame count**: equals clip frameCount in all 7 single-chunk files; in multi-chunk files `Σ chunkFrames = clipFrameCount + (chunkCount − 1)` exact in all 5 (carbonizzare 112+91=203 vs 202; felon2 160+145=305 vs 304; issi2 160+148=308 vs 307; sentinel2 112+112+100=324 vs 322; zion2 144+141=285 vs 284) **[O]** **[I:** chunks partition the clip's frame range with a shared boundary frame; the alternative "per-bone keyframe counts" does not explain the exact sum identity**]** |
| `+0x18` | u16 ∈ {0, 4, 8} (per chunk), u16@+0x1A ∈ 0…82 — unresolved |
| `+0x1C` | u16@+0x1C small (0…30), u16@+0x1E = 64 in 17/18 chunks (cuban800: 255) — unresolved |

**[O]** Data layout after the 0x28 header: `sizeC` bytes of f32 section,
then `sizeA − sizeC` bytes of packed section. Observed content:

- f32 section values are in [−1, 1]-ish ranges with many zeros; e.g.
  cuban800 chunk floats begin `0, −0.37904, 0.27993, −0.71649, 0.37904,
  0.27993, −0.71649, 0, …` (mirrored-sign triples) and felon2 chunk-1
  contains repeating `(0.3846, 0.5934, −0.3846, 0.3846)`-style quadruples.
  No per-frame decoding is claimed from these samples.
- Packed section, cuban800 chunk: 4-byte units whose high u16 decreases
  unevenly `63, 62, 61, 59, 56, 53, …` from the hierarchy `Y` start value.
  **[I:** a frame-index/timestamp counter within packed keyframe records;
  unit format not established.**]**
- Chunking by time (above) vs per-bone assignment of chunks, the
  bone-index mapping (presumably via the hierarchy `+0x50` array), channel
  masks (cf. §6 of the format notes), and any quaternion/translation
  quantisation inside the packed section remain **undecoded**.

### 1.6 Cross-file evidence table (all [O])

| File | Clip | Duration (s) | Frames (hier+0x14) | Y (hier+0x16) | Chunks | Chunk frames | Hier+0x50 count |
| --- | --- | --- | --- | --- | --- | --- | --- |
| va_cuban800.ycd | drophatch | 1.7000 | 52 | 63 | 1 | 52 | 6 |
| va_utillitruck.ycd | crane | 2.3667 | 72 | 79 | 1 | 72 | 6 |
| va_carbonizzare.ycd | roof | 6.7000 | 202 | 111 | 2 | 112, 91 | 18 |
| va_surano.ycd | roof | 7.0667 | 213 | 223 | 1 | 213 | 18 |
| va_cogcabrio.ycd | roof | 7.8667 | 237 | 239 | 1 | 237 | 30 |
| va_tornado2.ycd | roof | 8.8000 | 265 | 271 | 1 | 265 | 29 |
| va_zion2.ycd | roof | 9.4333 | 284 | 143 | 2 | 144, 141 | 35 |
| va_rapidgt2.ycd | roof | 9.9000 | 298 | 303 | 1 | 298 | 34 |
| va_felon2.ycd | roof | 10.1000 | 304 | 159 | 2 | 160, 145 | 35 |
| va_issi2.ycd | roof | 10.2000 | 307 | 159 | 2 | 160, 148 | 26 |
| va_ninef2.ycd | roof | 10.6333 | 320 | 319 | 1 | 320 | 36 |
| va_sentinel2.ycd | roof | 10.7000 | 322 | 111 | 3 | 112, 112, 100 | 36 |

Existing reader status: `rage.rs` has **no** `.ycd` clip parser at all
(skeleton/morph scanning only) **[O, code inspection]**. `RageImage::decode`
does accept a loose `.ycd` file's RSC7 form unchanged; for RPF-resident
payloads the entry+16 / TOC-flags quirk of §0.3 applies.

### 1.7 What remains unknown (anim)

Hash-map bucket algorithm; clip+0x20 pair meaning; hierarchy `Y`,
`+0x1C` hash and `+0x50` array semantics; chunk header `+0x00` hash,
`+0x18/+0x1C` fields; per-frame packed encoding (channel application,
quantisation, bone mapping); multi-clip dictionaries and ped clip-set
chunking (readable population is single-clip vehicle files only; ped
`clip_anim@.rpf` etc. are NG, §0.2).

---

## 2. Ped vertex-declaration field encoding

### 2.1 Method

Geometry records were located independently of the reader's LOD chain
(which does not resolve on real files, §2.5) by scanning for vertex-buffer
records: a record whose `+0x10` data pointer resolves, whose `+0x18` u32 is
a plausible vertex count, whose `+0x08` u32 stride is plausible, and whose
`+0x30` pointer resolves to a declaration record. 255 candidates were found
across 53 loose files; 254 are genuine declarations (1 false positive in
`lowr_000_u.ydd` with stride 1 / zero packed word, excluded) **[O]**.

### 2.2 Declaration record (16 bytes, at vertex-buffer +0x30)

**[O]** — holds in all 254 genuine records, against 13 distinct flag words:

| Offset | Field | Observed |
| --- | --- | --- |
| `+0x00` | u32 flags (semantic bitmask) | see §2.3 |
| `+0x04` | stride (bytes) | u16: 36…72; bytes +0x05 and +0x06 are zero in all 254 |
| `+0x07` | u8 channel count | equals popcount(flags) in all 254 |
| `+0x08` | u64 packed format nibbles | **identical `0x7755555555996996` in all 254 records** |

The decl pointer lives in the **vertex-buffer record at +0x30**, not in the
geometry record (geometry+0x30 is 0 in every record examined) **[O]**.
Vertex-buffer record layout confirmed on the same records: `+0x08` u32
stride (== decl stride), `+0x10` data ptr, `+0x18` u32 vertex count,
`+0x30` decl ptr **[O]**.

### 2.3 Encoding: nibble indexed by semantic bit

**[O]** Format for semantic bit *b* is nibble *b* of the packed u64,
`(packed >> 4b) & 0xF` — **not** a compressed per-set-bit cursor. With the
constant packed word, and sizes verified by exact stride sums in all
13 flag combinations:

| Bit | Semantic | Nibble | Bytes | Format (evidence §2.4) |
| --- | --- | --- | --- | --- |
| 0 | Position | 6 | 12 | Float3 |
| 1 | BlendWeights | 9 | 4 | 4×u8 (sum = 255, §2.4) |
| 2 | BlendIndices | 9 | 4 | 4×u8 indices |
| 3 | Normal | 6 | 12 | Float3 (unit length) |
| 4 | Colour0 | 9 | 4 | 4×u8 |
| 5 | Colour1 | 9 | 4 | 4×u8 (ped only in corpus) |
| 6 | TexCoord0 | 5 | 8 | Float2 |
| 7 | TexCoord1 | 5 | 8 | Float2 |
| 8 | third Float2 channel | 5 | 8 | Float2 (naming: see below) |
| 14 | Tangent | 7 | 16 | Float4 (xyz unit, w = ±1) |

Bits 9–13 and 15 never occur in the corpus; their packed nibbles are 5 and
7 respectively, so *if* set they would occupy 8 / 16 bytes **[I, from the
constant table]**.

Distinct flag words found (flags, stride, count byte — all satisfy:
stride == Σ channel sizes, count == popcount) **[O]**:

`0x40FF`/72/9 (51×, ped), `0x00DF`/52/7 (44×), `0x40DF`/68/8 (36×),
`0x005F`/44/6 (19×), `0x405F`/60/7 (18×, weapon GTAV1), `0x0059`/36/4 (17×),
`0x01DF`/60/8 (17×), `0x4059`/52/5 (16×), `0x007F`/48/7 (16×, ped variant),
`0x40D9`/60/6 (9×), `0x407F`/64/8 (8×), `0x41D9`/68/7 (2×), `0x0079`/40/5 (1×).

### 2.4 Ped vs weapon GTAV1 — the 72-byte stride is not padding

- Weapon GTAV1 (`w_ar_carbinerifle.ydr`, all 3 geometries): flags
  `0x405F`, 7 channels, stride 60 — Position, BlendWeights, BlendIndices,
  Normal, Colour0, TexCoord0, Tangent at offsets 0/12/16/20/32/36/44,
  matching the format notes §5 **[O]**.
- Ped flagship (`head_000_r.ydd` etc., 51 records): flags `0x40FF`,
  9 channels, stride **72 = sum of declared channel sizes**, with two extra
  channels vs GTAV1: **Colour1 (bit 5) at offset 36** and **TexCoord1
  (bit 7) at offset 48**, pushing TexCoord0 to 40 and Tangent to 56 **[O]**.

This refutes the format-notes §3 statement that ped vertices are "declared
as 60-byte GTAV1 but stored with a 72-byte stride (12 bytes of padding)":
the ped declaration itself declares 72 bytes **[O]**.

Channel-data validation (first 1 500 verts of `head_000_r.ydd` 72-byte
geometry; all 44 verts of the carbine LOD-0 geometry; `policeold1.yft`
geometries) **[O]**:

- BlendWeights byte sums are exactly 255 in every sampled vertex.
- Normals have |n| = 1.0000 (mean; min/max within 0.002 of 1).
- Tangent xyz has |xyz| = 1.0000 and w ∈ {+1.0, −1.0} exactly (1 497 / 3
  split on the ped sample) — confirming Float4 tangent with handedness in w,
  and confirming code 5 = Float2 / code 7 = Float4 sizing (a Half
  interpretation of Tex/Tangent does not produce these values).
- TexCoord0 lies in [0,1]² on ped and weapon samples. Ped TexCoord1 is
  finite and structured but outside [0,1]² (u 0.969…2.349, v −2.854…−2.010
  on the head sample) — a tiled/offset second UV set **[I]**.
- Colour1 alpha is 0 on all 1 500 sampled ped-head vertices; vehicle
  Colour0 alpha bytes are small (0…8) on a `0xDF` sample rather than 255.
  Hence format code 9 does not by itself encode normalisation — the
  semantic determines interpretation (weights normalised, indices raw,
  colour bytes) **[I, from distributions]**.
- Bit-8 channel (`0x1DF` vehicle geometry, offset 52): finite centred pair
  (−0.510…0.500, 0.500…1.159), only 150/536 verts inside [0,1]². Calling it
  "TexCoord2" is **[I]** by contiguity with bits 6/7; its exact role is
  unresolved.

### 2.5 Consequences for the existing reader (code vs files)

Three mismatches between `rage.rs` and the records above **[O, code +
file inspection]**:

1. `read_vertex_declaration` reads the declaration pointer from
   **geometry+0x30** (0 in real records) instead of **vertex-buffer+0x30**,
   so it always falls back to the hardcoded GTAV1 layout.
2. It assigns packed nibbles by a sequential cursor over set bits instead
   of indexing nibbles by semantic bit — mis-sizing TexCoord0/Tangent
   offsets whenever the decl is actually read.
3. `VertexDeclaration::gta_v1()` hardcodes flags `0x0059`; the real GTAV1
   flag word is `0x405F`. (`0x0059`/36-byte is a real but different layout:
   Position/Normal/Colour0/TexCoord0, used by static props.)

The hardcoded fallback happens to decode weapons correctly and mis-reads
ped TexCoord0 (reads Colour1 bytes at 36) and Tangent (reads at 44 instead
of 56) on 72-byte geometries.

### 2.6 What remains unknown (vertex decl)

Semantics of bit 8 (and of never-set bits 9–13/15); whether any declaration
on this install uses a packed word other than `0x7755555555996996`
(none in 254 records); whether stride at decl+0x04 is u16 (values ≤72
observed; bytes +0x05/+0x06 zero) — byte layout is observed, field width is
**[I]**.

---

## 3. Drawable `+0x40` / `+0x44` — resolved (table offset error + sentinel)

### 3.1 Method

Decoded loose `.ydr` drawables (record at image+0x08), ped `.ydd`
`grmDrawable` records (via dictionary entries at +0x30, as in `rage.rs`),
and `.yft` fragment drawables (via header+0x30 record +8). 60 drawables
total: 6 `.ydr` + 43 ped `grmDrawable` + 11 `.yft` **[O]**.

### 3.2 Evidence

Carbine (`w_ar_carbinerifle.ydr`, drawable base image+0x08) **[O]**:

| Offset | Value |
| --- | --- |
| `+0x18` | sphere centre `(0.032012, −0.000108, −0.022161)` |
| `+0x24` | sphere radius `0.389529` |
| `+0x28` | box min `(−0.341101, −0.033317, −0.129012)` |
| `+0x34` | **bit pattern `0x7F800001`** |
| `+0x38` | box max `(0.405125, 0.033101, 0.084689)` |
| `+0x44` | **bit pattern `0x7F800001`** |

(The sphere/box values reproduce the CodeWalker XML quoted in §3 of the
format notes, including `BoundingBoxMax.z = 0.084689` — which is the field
at `+0x40` $[O]$.)

In **all 60 drawables** examined, both sentinel slots (`.ydr`/`.yft`
`+0x34` and `+0x44`; ped `grmDrawable` `+0x3C`/`+0x4C`) contain exactly
`0x7F800001`, with zero exceptions **[O]**. Ped example
(`player_zero/head_000_r.ydd`, grmDrawable @ image `0x3FF30`): sphere
`(0.000865, −0.017776, 1.64299)`, radius `0.242479`, box min
`(−0.100739, −0.143400, 1.46218)`, sentinel `+0x3C`, box max
`(0.102468, 0.107847, 1.823800)` (so max.z is grm `+0x48`), sentinel
`+0x4C` **[O]**.

### 3.3 Conclusion

- The §9 "two unknown floats at `+0x40/+0x44`" dissolve into two different
  things: **`+0x40` is bounding-box max Z** — it was only "unknown" because
  the §3 table places box max at `+0x34`. The table omits the sentinel word
  after box min (vec3), so box max actually starts at **`+0x38`** (which is
  what `rage.rs` uses; its `BOX_MAX = 0x38` is correct) **[O]**.
- **`+0x44` (and its twin `+0x34`) is not a float at all**: it is the
  constant bit pattern `0x7F800001` occupying the `w` slot of two vec4s —
  i.e. sphere = vec4(centre, radius), box min = vec4(min, sentinel),
  box max = vec4(max, sentinel) **[O for the layout; I for "unused w"]**.
- Ped `grmDrawable` uses the identical vec4 pattern shifted by +8
  (sphere `+0x20`, sentinel `+0x3C`, box max `+0x40`, sentinel `+0x4C`)
  **[O]**.

### 3.4 What remains unknown (drawable)

Why `0x7F800001` (the smallest positive NaN payload) is chosen as the
unused-component sentinel, and whether any drawable ever stores a real
fourth component there (none in 60 drawables). The engine-side purpose is
not observable from files alone.

---

## 4. Shader fields `+0x12` and "reserved" `+0x18/+0x1C/+0x20/+0x28`

### 4.1 Method and a necessary correction

Shader entries (48 B) were reached as drawable → shader group
(`.ydr` drawable+0x08; ped grmDrawable+0x10) → `+0x10` pointer to a list of
per-LOD entry pointers → each pointer addresses **one** 48-byte entry
(carbine LOD pointers `0x41610/0x41640/0x41670` in the image are spaced
exactly 0x30 apart; the reader's "contiguous run" reading works only
because the entries happen to sit back-to-back in that pool — then runs
past them into unrelated records) **[O]**. Corpus: **78 entries, 18 distinct
name hashes**, from the 6 `.ydr` + 36 `.ydd` loose files **[O]**.

First, §4/§9's offsets are shifted by one field relative to reality
(§7 of the format notes and `rage.rs` already use the corrected offsets,
verified here against the corpus):

| §4 says | Reality **[O]** |
| --- | --- |
| flags @ `+0x0C` (`0x80000010`…) | `+0x0C` u32 = **0 in 78/78**; the `0x80000010`-style word lives at `+0x10` |
| bucket u16 @ `+0x10`, unknown @ `+0x12` | parameter-count u8 @ `+0x10`, bucket u8 @ `+0x11`, constant `0x8000` u16 @ `+0x12` (below) |
| file name hash @ `+0x14` | parameter-size fields @ `+0x14/+0x16`; **file hash is @ `+0x18`** (carbine `0xC4603DDD`, matching the XML/test) |
| reserved @ `+0x18`, `+0x1C`, `+0x20`, `+0x28` | `+0x18` = file hash (not reserved); `+0x1C` = 0 always; `+0x20` = bucket-mask word (below); `+0x28..+0x2F` = 0 always |
| parameter count @ `+0x24` | parameter count u8 @ `+0x10`; texture-parameter count u8 @ `+0x27` (carbine = 6, matching the XML's six samplers) |

### 4.2 Field-by-field results (78 entries)

| Offset | Observed **[O]** | Interpretation |
| --- | --- | --- |
| `+0x00` | u64 ptr → parameter object | — |
| `+0x08` | u32 name hash | constant within same-shader groups |
| `+0x0C` | u32 = 0 in 78/78 | padding/reserved **[I]** |
| `+0x10` | u8 param count, range 7…21 | — |
| `+0x11` | u8 bucket ∈ {0×68, 1×1, 2×3, 3×6} | render bucket index **[I]** (name from §7) |
| `+0x12` | u16 = **`0x8000` in 78/78** | see below |
| `+0x14` | u16, 10 values, all multiples of 16 (`0xD0`…`0x210`) | size-like; exact meaning unresolved |
| `+0x16` | u16, 11 values (`0x110`…`0x280`) | size-like; exact meaning unresolved |
| `+0x18` | u32 file name hash | **not reserved** — constant per name hash (0 inconsistencies in 13 multi-entry groups) |
| `+0x1C` | u32 = 0 in 78/78 | genuinely reserved/padding **[I]** |
| `+0x20` | u8 ∈ {1×68, 2×1, 4×3, 8×6} | = `1 << (+0x11 bucket)` in 78/78 **[O]**; bucket bitmask **[I]** |
| `+0x21` | u8 = `0xFF` in 78/78 | unexplained (high byte of a `0xFFxx` u16 field, or reserved −1) |
| `+0x22..+0x26` | 0 in 78/78 | padding **[I]** |
| `+0x27` | u8 texture-param count, range 1…13 | — |
| `+0x28..+0x2F` | 0 in 78/78 (8 bytes) | reserved tail **[I]** |

**The `+0x12` field.** Byte-wise, `+0x10..+0x13` in every entry is
`[paramCount, bucket, 0x00, 0x80]`, i.e. as one u32:
`0x80000000 | bucket<<8 | paramCount` (carbine LOD0 `0x80000010`, LOD1
`0x8000020C`, ped head `0x80000015`) **[O]**. So the "unknown u16 at +0x12"
is the constant high half `0x8000` of that word. **[I]** Most economical
reading: a flags word whose only observed set bit is bit 31, with
param-count/bucket packed in the low bytes. The files alone cannot
distinguish "one u32 flags" from "two u8 fields + constant u16" — both
segmentations are byte-identical; what is excluded is any per-shader
variation at `+0x12` in this corpus.

**The `+0x14/+0x16` pair.** Both u16s are constant within same-name-hash
groups (0/13 groups inconsistent) and have 14 distinct
`(paramCount, bucket, u16@+0x14, u16@+0x16, texCount, b@+0x20)` combinations
overall, but they are **not** a function of (paramCount, texCount) alone:
counterexample — paramCount 11 gives `(0x140, 0x190)` with texCount 2 and
`(0x130, 0x180)` with texCount 3 **[O]**. They therefore depend on the
shader's parameter composition. §7's label "parameter size" (@+0x14) may
cover one of them; which (or what either measures — total param-block size,
texture-param offset/size, …) is **not established** by this corpus. The
parameter object at entry+0x00 was spot-checked on the carbine (16-byte
records headed by a pointer and a `0x200, 0x300, 0x400…` counter-like u32)
but not decoded; correlating it against `+0x14/+0x16` is the next step.

### 4.3 What remains unknown (shader)

Individual semantics of `+0x14` / `+0x16`; meaning of `+0x21 = 0xFF`;
whether bit 31 of the `+0x10` word ever clears (never in 78 entries);
parameter-object internal layout. Fields `+0x0C`, `+0x1C`, `+0x28..+0x2F`
are zero in every observed entry — "reserved" is the correct label for
them, with the caveat that zero-in-corpus does not prove never-used.

---

## 5. Consolidated corrections to `RAGE_FORMAT_NOTES.md`

1. **§3 drawable table:** box max is at `+0x38`, not `+0x34`
   (sentinel word after box-min vec3). `+0x40` = box max Z; `+0x44`
   (and `+0x34`) = constant `0x7F800001` sentinel in the vec4 `w` slot.
   ⇒ §9 drawable bullet closed (§3 above).
2. **§3 ped stride note:** ped 72-byte stride is declared channels
   (Colour1 + TexCoord1 extra), not GTAV1 + 12 bytes padding.
   ⇒ §9 ped-declaration bullet closed (§2 above); full decl encoding in §2.2–2.3.
3. **§4 shader table:** off by one field from `+0x0C` onward; corrected
   offsets are those in §4 table above (≡ §7 / `rage.rs`). `+0x18` is the
   file hash, not reserved. ⇒ §9 shader bullet closed except
   `+0x14/+0x16` semantics (§4 above).
4. **§9 animation bullet:** layout now established to the chunk-blob level
   (§1 above); per-frame packed encoding, hash-map buckets and multi-clip
   dictionaries remain open (ped clip-sets are in NG archives, §0.2).

## 6. Reproducibility (method summary)

- Loose RSC7: header 16 B, then one raw-DEFLATE stream → page-aligned image;
  pointers `0x50xxxxxx`/`0x60xxxxxx` → image offsets (as in `rage.rs`).
- RPF-resident: parse OPEN RPF7 TOC (mirroring `rpf.rs`), inflate resource
  payloads from entry+16; TOC last two words are system/graphics flags.
- Anim records located by vftable words (`0x40570818` dictionary,
  `0x405A5C08` hash-map, `0x405A4088` clip, `0x405A58F0` hierarchy);
  Jenkins OAT implemented per the standard algorithm to test hashes.
- Corpora: 254 vertex declarations / 53 files; 78 shader entries / 42 files;
  60 drawables (6 `.ydr` + 43 ped + 11 `.yft`); 12 `.ycd` / 18 chunk blobs.
