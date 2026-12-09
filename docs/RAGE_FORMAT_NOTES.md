# RAGE / GTA 5 Asset Format — Reverse-Engineering Notes

These are the observations that the engine's RAGE reader
(`crates/asset/src/rage.rs`) and the Blender pipeline
(`tools/blender_mcp/`) are built on.

Claims below carry per-section status labels (reconciliation per
`docs/reviews/clean-room.md` DOC-5/DOC-6 and `docs/re/format-gaps.md`):

* **[test-verified]** — asserted in `tests/rage_real_assets.rs` or in unit
  tests in `rage.rs`/`rsc7.rs`. Note: most real-asset tests *skip-pass*
  (return early) when the local extracted assets are absent, so this label
  means "encoded as an assert that runs when the assets are present", not
  that a bare checkout exercises them against real GTA files.
* **[observed once]** — observed in real file(s) during investigation (the
  files are named), but not encoded as a regression test.
* **[inference]** — an interpretation consistent with the observations, not
  directly established.

Where this document and the code still differ, the document says so rather
than smoothing it over.

---

## 1. Tooling and provenance

**Status:** [observed once] — project/provenance record, not a format claim
encoded in tests.

| Tool | Version | Use |
| --- | --- | --- |
| REA (MCP) | 6.5.0 | evidence capture, artifact inspection, Ghidra bridge |
| Ghidra | 12.1.4 (`D:\Tools\ghidra_12.1.4_PUBLIC`) | native decompilation of `GTA5.exe` |
| Python | 3.13 | RSC7 container probing, byte-level structure recovery |
| Blender | 5.2.0 LTS | asset authoring and RAGE-conformant export |

The Ghidra provider in REA is reached through the CLI when a target is too
large for the MCP request window:

```powershell
$env:REA_GHIDRA_STARTUP_TIMEOUT_MS = "3600000"
node <rea>/scripts/rea.mjs search "D:\Games\Grand Theft Auto V\GTA5.exe" \
     --kind strings --pattern "gr::" --mode literal --provider ghidra
```

`GTA5.exe` is a 54 MB stripped x86-64 PE. Full auto-analysis takes well over
an hour, so the background run is the long pole of any code-level follow-up.
The MCP tool path (`rea_open_binary` with `provider_id: ghidra`) uses a fixed
330 s window and therefore times out on this binary; the CLI path does not.

---

## 2. RSC7 container

**Status:** [test-verified] for version/page-alignment on the carbine
(`real_drawable_decodes_to_a_page_aligned_image`); the flags/page table and
7-file page counts are [observed once]. `rage.rs` stores the two flag words
in its header struct and does not interpret their bit fields (§9).

A RAGE resource (`.ydr`, `.ydd`, `.yft`, `.ytd`, `.ybn`) is:

```
offset  size  field
0x00    4     magic          0x37435352  ("RSC7")
0x04    4     version        165 drawable / 165 drawable-dict
                                 162 fragment / 13 texture-dict / 43 bounds
0x08    4     system_flags   page allocation descriptor
0x0C    4     graphics_flags page allocation descriptor
0x10    …     ONE raw-DEFLATE stream
```

Observed versions in real files:

| File | Magic | Version |
| --- | --- | --- |
| `w_ar_carbinerifle.ydr` | `RSC7` | 165 |
| `head_000_r.ydd` | `RSC7` | 165 |
| `player_zero.yft` | `RSC7` | 162 |
| `accs_diff_000_a_whi.ytd` | `RSC7` | 13 |

**The body is a single raw-DEFLATE stream**, not two. Decompression yields a
buffer whose length is an **exact multiple of the 4 KiB RAGE page size**
(verified on 7 real resources; the carbine case is asserted by
`real_drawable_decodes_to_a_page_aligned_image`).

Two parsers coexist in-tree. `rage.rs` (`RageImage::decode`, used by the
real-asset tests) treats the decompressed buffer as **one flat image** — see
"Virtual address model" below. The older `rsc7.rs` parser instead calls
`split_segments()`, which cuts the payload at
`Rsc7VirtualAllocation::decode(system_flags).total_size` (falling back to a
half/half split) into separate system/graphics slices and reads drawable
fields at its own offsets. That split-segment model does not describe real
files and is not what the real-asset tests exercise; `rage.rs` also accepts
a zlib-wrapped body as a fallback (`inflate_resource_body`).

| File | system_flags | graphics_flags | decompressed |
| --- | --- | --- | --- |
| `player_zero.yft` | `0xA0000180` | `0x20000000` | `0x18000` (24 pages) |
| `cs_brad.yft` | `0xA0041080` | `0x20000000` | `0x14000` (20 pages) |
| `head_000_r.ydd` | `0xA0001042` | `0x50000065` | `0x6A0000` (1696 pages) |
| `uppr_000_u.ydd` | `0xA1020831` | `0x50000094` | `0x2EE000` (750 pages) |
| `policeold1.yft` | `0xA01612A3` | `0x20000000` | `0x2B0000` (688 pages) |
| `w_ar_carbinerifle.ydr` | `0xA0020011` | `0x50000000` | `0x44000` (68 pages) |
| `rancherxl.yft` | `0xA3162A12` | `0x20000000` | `0x1AE000` (430 pages) |

### Virtual address model

The decompressed image is one flat buffer that is simultaneously the
**system** arena (CPU metadata) and the **graphics** arena (vertex and index
buffers). A structure pointer is a virtual address:

* `0x50xxxxxx` → system offset `ptr - 0x5000_0000`
* `0x60xxxxxx` → graphics offset `ptr - 0x6000_0000`

Pointers are stored as 64-bit values whose upper half is zero on x64.

---

## 3. `gr::Drawable` (`.ydr`)

**Status:** bounding volume, LOD distances and shader hashes
[test-verified] against the CodeWalker XML for the carbine; the sentinel
slots and ped `grmDrawable` offsets are [observed once] — 60 drawables
(6 `.ydr`, 43 ped, 11 `.yft`), see `docs/re/format-gaps.md` §3.

The drawable record sits at image offset `0x08` (`RageDrawable::parse` in
`rage.rs`). Record-relative offsets (matching `drawable_layout` in
`rage.rs`):

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `u64` | pointer the code treats as the LOD array (`LOD_ARRAY`) |
| `+0x08` | `u64` | **shader group pointer** (`SHADER_GROUP`) |
| `+0x18` | `vec3` | bounding sphere centre |
| `+0x24` | `f32` | bounding sphere radius |
| `+0x28` | `vec3` | bounding box minimum |
| `+0x34` | `u32` | sentinel `0x7F800001` (the `w` slot of the box-min vec4) |
| `+0x38` | `vec3` | bounding box maximum (so `+0x40` is box-max **z**) |
| `+0x44` | `u32` | sentinel `0x7F800001` (the `w` slot of the box-max vec4) |
| `+0x48` | `u64` | bound pointer |
| `+0x68` | `f32[4]` | LOD switch distances (high → very low) |
| `+0x78` | `u32` | packed LOD flags |

The two "unknown floats at `+0x40/+0x44`" from the previous §9 are thereby
resolved: `+0x40` is not unknown — it is box-max z (the old table placed box
max at `+0x34`, omitting the sentinel word after box min); `+0x44` (and
`+0x34`) is not a float but the constant bit pattern `0x7F800001` **[O]**.
Sphere/box are stored as vec4s whose fourth component is that sentinel
**[I: unused `w`]**. Why that NaN payload is used, and whether a real fourth
component ever occurs, is not established (§9).

### Cross-check against an independent dump

The CodeWalker XML of `w_ar_carbinerifle.ydr` records:

```xml
<BoundingSphereCenter x="0.032012" y="-0.000108" z="-0.022161" />
<BoundingSphereRadius value="0.389529" />
<BoundingBoxMin x="-0.341101" y="-0.033317" z="-0.129012" />
<BoundingBoxMax x="0.405125" y="0.033101" z="0.084689" />
<LodDistHigh value="9998" /> … <LodDistVlow value="9998" />
<FlagsHigh value="5" /> <FlagsMed value="0" /> …
```

Decoding the real resource with the offsets above reproduces every one of
those values exactly. The same dump records `<FlagsHigh value="5"/>`; the
packed field at `+0x78` reads `0x0000FF05`, whose low byte is `0x05`.

---

### Drawable dictionaries (`.ydd`) and buffers

Ped component `.ydd` files are `pgDictionary<grmDrawable>` resources rather than
single drawables. The dictionary header holds two `atArray` records: `hashes`
at `+0x20` and drawable `entries` at `+0x30`, each laid out as
`{ u64 data; u16 count; u16 capacity; }`. Each entry points at a `grmDrawable`.
(The current parser, `RageDrawableDictionary::parse`, reads only the entries
array — data pointer at `+0x30`, count as u16 at `+0x38`.)

Settled vs heuristic fields of the `grmDrawable` record — keep these apart:

* **Settled:** shader-group pointer at `+0x10` (the ped texture path reads it
  and is [test-verified] on `cs_brad/head_000_r.ydd`), and the bounding
  vec4 pattern shifted +8 vs `.ydr`: sphere centre `+0x20`, radius `+0x2C`,
  box min `+0x30`, sentinel `0x7F800001` at `+0x3C`, box max `+0x40`
  (max z at `+0x48`), sentinel at `+0x4C` [observed once on 43 ped
  drawables, `docs/re/format-gaps.md` §3]. A skeleton pointer sits at
  `+0x18` in the layout, but the current ped parser does **not** read the
  skeleton or the bounding volume from `grmDrawable` at all.
* **Heuristic (code):** geometry is found by `parse_ped_drawable` probing
  model-list header fields `0x50, 0x58, 0x60, 0x68, 0x48` in that order and
  taking the first that yields geometry (the code comment says the exact
  slot differs between drawable flavours). Each probed header is read as
  `{ u64 array; u16 count; u16 capacity; }` pointing at `DrawableModel`
  records; a model carries its geometry array pointer at `+0x08` and count
  (u16) at `+0x10`. Which slot is the canonical LOD list is **not**
  established (§9).

Buffer facts (as implemented in `rage.rs::parse_geometry`):

- `VertexBuffer` stride (u16 at buffer `+0x08`) and vertex count (u32 at
  `+0x18`) are authoritative, as is `IndexBuffer` count (u32 at `+0x08`);
  the geometry record's copies (`+0x58` index count etc.) are only a
  fallback. The code trusts a larger buffer stride over a smaller declared
  one, with a comment assuming padding — for ped meshes that assumption is
  wrong: the 72-byte stride is fully declared by the ped declaration
  itself (§5). Index width is 16-bit when the vertex count is at most
  65,535 and 32-bit above.
- Vertex and index buffer pointers may live in either arena, so resolution
  tries both (`resolve_any` over the one flat image).

## 4. `gr::ShaderGroup`

**Status:** name hash, file hash and texture-parameter count [test-verified]
on the carbine; the full field map and constant fields are [observed once] —
78 entries / 18 distinct name hashes across the loose `.ydr`/`.ydd` corpus
(`docs/re/format-gaps.md` §4); bucket/"mask" readings are [inference] there.

The shader group is reached through the drawable's `+0x08` pointer for
`.ydr` (ped `grmDrawable` uses `+0x10`). The group record carries a pointer
at `+0x10` to a list of per-LOD entry pointers. **[O]** In the carbine each
list pointer addresses a *single* 48-byte entry (pointers `0x41610`,
`0x41640`, `0x41670` in the image); `rage.rs::parse_shader_group` instead
reads each pointer as a contiguous run of 48-byte entries — which recovers
the same three carbine entries only because they sit back-to-back in the
pool, then runs past them. There is one corrected entry table (this section;
the former §7 duplicate is removed):

Shader entry layout (48 bytes), reconciled:

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `u64` | parameter-object pointer (there is no shader-name pointer; the name exists only as a hash) |
| `+0x08` | `u32` | shader name hash |
| `+0x0C` | `u32` | 0 in all 78 corpus entries (padding/reserved **[I]**; previously mislabelled "flags") |
| `+0x10` | `u8` | **parameter count** (7…21 observed) |
| `+0x11` | `u8` | bucket (0…3 observed) **[I: render bucket]** |
| `+0x12` | `u16` | **`0x8000` in all 78 entries** — high half of the `+0x10` word; see below |
| `+0x14` | `u16` | size-like field (all multiples of 16); semantics unresolved (§9) |
| `+0x16` | `u16` | size-like field; semantics unresolved (§9) |
| `+0x18` | `u32` | shader **file** name hash (not reserved) |
| `+0x1C` | `u32` | 0 in all 78 entries (reserved) |
| `+0x20` | `u8` | bucket bitmask = `1 << bucket(+0x11)` in all 78 **[O]**; as u32 the field reads `0x0000FF01/02/04/08` |
| `+0x21` | `u8` | `0xFF` in all 78 entries (unexplained) |
| `+0x22..+0x26` | — | 0 in all 78 entries |
| `+0x27` | `u8` | **texture** parameter count (1…13 observed) |
| `+0x28..+0x2F` | — | 0 in all 78 entries (reserved tail) |

On `+0x12`: bytes `+0x10..+0x13` are `[paramCount, bucket, 0x00, 0x80]` in
every corpus entry, i.e. as one u32 `0x80000000 | bucket<<8 | paramCount`
(carbine LOD0 `0x80000010`, LOD1 `0x8000020C`). **[I]** Most economical
reading: a flags/packed word whose only observed set bit is bit 31. The
files cannot distinguish that from "two u8 fields + a constant u16";
either way `+0x12` never varies in the corpus. `+0x14/+0x16` are constant
per name hash but are **not** a function of (parameter count, texture
count) alone (counterexample in `format-gaps.md` §4.2).

For `w_ar_carbinerifle.ydr` the reader recovers name hash `0x5FF02C23`, file
name hash `0xC4603DDD` and tex-parameter count `6` [both
`+0x18`/`+0x27` — test-verified], matching the XML dump's six sampler
bindings (`DiffuseSampler`, `DetailSampler`, `DiffuseExtraSampler`,
`BumpSampler`, `SpecSampler`, `TextureSamplerDiffPal`). (The parameter
count at `+0x10` is 16 for that entry; the old text calling `6` the
"parameter count" conflated the two.)

The weapon uses three shader entries (one per LOD level); LOD 0 and LOD 2
share the same name hash [observed once].

---

## 5. Vertex layout — "GTAV1"

**Status:** GTAV1 channel offsets [observed once] against the CodeWalker XML
for the carbine — note the test named
`gta_v1_vertex_layout_matches_the_observed_resource_bytes` only asserts the
hardcoded `VertexDeclaration::gta_v1()` layout and does not decode asset
bytes. The declaration *record* encoding below is **provisional**
[observed once on 254 records; `docs/re/format-gaps.md` §2].

The CodeWalker layout declaration is:

```xml
<Layout type="GTAV1">
  <Position /><BlendWeights /><BlendIndices /><Normal />
  <Colour0 /><TexCoord0 /><Tangent />
</Layout>
```

with a **60-byte stride**. Decoding real resource bytes with that layout
reproduces the XML's blend weights, blend indices, vertex colour and texture
coordinates exactly:

| Channel | Type | Bytes | Offset |
| --- | --- | --- | --- |
| Position | 3 × `f32` | 12 | 0 |
| BlendWeights | 4 × `u8` normalised | 4 | 12 |
| BlendIndices | 4 × `u8` | 4 | 16 |
| Normal | 3 × `f32` | 12 | 20 |
| Colour0 | 4 × `u8` normalised | 4 | 32 |
| TexCoord0 | 2 × `f32` | 8 | 36 |
| Tangent | 4 × `f32` | 16 | 44 |

The tangent's `w` component carries the bitangent handedness.

Because blend weights and blend indices are present, a GTA 5 mesh is
**skinned**: four bone influences per vertex, exactly what the engine's
`ow-animation` skinning model expects **[I]**.

### Vertex declaration record (provisional)

The code asserts a `gr::VertexDeclaration` encoding in two places, and they
disagree with each other — treat the encoding as provisional pending a
reader fix:

* `rage.rs::read_vertex_declaration` reads the declaration pointer from
  **geometry+0x30** and assigns packed format nibbles with a sequential
  cursor over set bits; on fallback it returns hardcoded GTAV1 (flags
  `0x0059`). In real records geometry+0x30 is 0, so this path in practice
  always falls back.
* `rsc7.rs::parse_vertex_declaration` (legacy parser) reads the pointer
  from **vertex-buffer+0x30** and indexes nibbles **by semantic bit** —
  matching the findings below — but its synthetic writer lays the record
  out differently again (count byte at `+0x06`), so it is not evidence
  either.

Findings from 254 declaration records across 53 loose files
(`docs/re/format-gaps.md` §2) **[O]**: the record is 16 bytes at
**vertex-buffer+0x30** — `{u32 flags @+0x00; u16 stride @+0x04 (bytes
+0x05/+0x06 zero); u8 channel count @+0x07 == popcount(flags); u64 packed
@+0x08}` — and the packed word is the **constant `0x7755555555996996` in all
254 records**. Format for semantic bit *b* is nibble *b*,
`(packed >> 4b) & 0xF`: bit0 Position code6/12 B, bit1 BlendWeights
code9/4 B, bit2 BlendIndices code9/4 B, bit3 Normal code6/12 B, bit4
Colour0 code9/4 B, bit5 Colour1 code9/4 B, bit6 TexCoord0 code5/8 B,
bit7 TexCoord1 code5/8 B, bit8 a third Float2 channel code5/8 B,
bit14 Tangent code7/16 B. Channel sizes sum exactly to the declared stride
in all 13 observed flag combinations.

Ped vs weapon: the ped flagship declaration is flags `0x40FF`, 9 channels,
stride **72 = sum of declared channel sizes** — GTAV1 (real flag word
`0x405F`, 60 B) plus Colour1 at offset 36 and TexCoord1 at offset 48
(Tangent moves 44 → 56). There is no stride padding. Validation on sampled
vertices: blend-weight bytes sum to 255, normals are unit length, tangent
xyz is unit length with `w = ±1` exactly.

Residual unknowns: the exact role of bit 8 ("TexCoord2" is **[I]** by
contiguity; sampled values are a centred pair, not classic UVs), bits
9–13/15 (never set in the corpus), and the stride field's width
(bytes observed; u16 is **[I]**).

---

## 6. `gr::Skeleton` and the character fragment

**Status:** name pool, parent indices, translations and unit bind
quaternions [test-verified] on `player_zero.yft`
(`real_character_fragment_recovers_the_full_bone_hierarchy`); bind scale
[observed once]; channel mask [inference] (Blender convention, below).

A character `.yft` fragment carries a `gr::Skeleton`. The bone pool is a
contiguous run of NUL-terminated names in the system segment, and the bone
records are 80 bytes (`0x50`). The layout below was verified against
`player_zero.yft` (353 records; every parent index valid, every bind quaternion
unit length):

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `vec3` | bind translation |
| `+0x0C` | pad | zero |
| `+0x10` | `vec3` | bind scale (`1,1,1` in the player skeleton) |
| `+0x1C` | pad | |
| `+0x20` | `u32` | `parent << 16 \| flags` — reading this as a plain `i32` yields nonsense parents |
| `+0x24` | `u32` | zero / unknown |
| `+0x28` | `u64` | bone name pointer |
| `+0x30` | `u32` | bone tag |
| `+0x38` | `u32` | packed index/flags (high 16 matches the record ordinal) |
| `+0x40` | `vec4` | local bind rotation (quaternion) |

What the current parser does with that record (`rage.rs::walk_bone_array`):
it reads translation (`+0x00`), parent (high 16 of `+0x20`), name pointer
(`+0x28`), tag (`+0x30`) and rotation (`+0x40`) — and **discards** the rest
by hardcoding: `scale = Vec3::ONE` (the `+0x10` field is never read),
`sibling_index = -1`, and `channel_mask = 0`. The low-16 flags of `+0x20`
and the `+0x38` packed field are likewise not read.

### Channel mask

The Blender pipeline uses the documented per-bone channel table
(`RotX RotY RotZ TransX TransY TransZ Unk0` = `1 2 4 8 16 32 64`), but the
mask's location inside the 80-byte record is **not established**. An earlier
note claimed `+0x70`, which lies beyond the record and is therefore wrong. The
recovered parser leaves the mask at zero rather than inventing a value.

### Bone naming families

Observed in `player_zero.yft`:

| Prefix | Meaning | Example |
| --- | --- | --- |
| `SKEL_` | core humanoid skeleton | `SKEL_ROOT`, `SKEL_Pelvis`, `SKEL_Spine0`…`SKEL_Spine3`, `SKEL_Neck_1`, `SKEL_Head`, `SKEL_L_Clavicle`, `SKEL_L_UpperArm`, `SKEL_L_Forearm`, `SKEL_L_Hand`, `SKEL_L_Finger00`…`42`, `SKEL_L_Thigh`, `SKEL_L_Calf`, `SKEL_L_Foot`, `SKEL_L_Toe0` |
| `FACIAL_` | face morph targets (not bones) | `FACIAL_skull`, `FACIAL_L_eyelidUpper`, `FACIAL_R_lipCorner` |
| `IK_` | inverse-kinematics targets | `IK_Root`, `IK_Head`, `IK_L_Hand`, `IK_R_Foot` |
| `PH_` | physics bones | `PH_L_Hand`, `PH_R_Foot` |
| `MH_` | clothing bones | `MH_L_ShirtFront`, `MH_R_BumRoot` |
| `SM_`, `SPR_`, `RB_`, `Trap_`, `FX_`, `Bag*`, `Harness_*` | accessories | `SM_LifeSaver_Front`, `SPR_BackStraps_SpecOPs`, `RB_L_ArmRoll`, `FX_Light_Switch` |

Finger chains use three bones per finger (`00`–`12`, `20`–`22`, `30`–`32`,
`40`–`42`) so the middle joints can be driven independently.

---

## 7. Textures

**Status:** dictionary layout and embedded ped textures [test-verified] when
the local assets are present (`real_ped_texture_dictionary_decodes_to_rgba`,
`real_ped_drawable_embeds_material_textures`); sampler naming convention
[observed once] (carbine examples below); BC7 decoding [test-verified]
against synthetic reference vectors in `rage.rs` unit tests.

Texture dictionaries (`.ytd`) use the same container with version `13`.
There is **no fixed texture-name-pool offset** in the current code (an
earlier "observed `0xF0`" claim is withdrawn — nothing reads it):
`RageTextureDictionary::parse_at` follows the texture-pointer array and
each texture record's name pointer (record `+0x28`, below).

### Embedded material dictionaries

Ped drawables embed a `pgDictionary<grcTexture>` inside their `gr::ShaderGroup`
rather than shipping every map as a separate `.ytd`. The ShaderGroup record is
`{ vft, refcount, textureDictionary u64 at +0x08, shaders u64 at +0x10,
shaderCount u16 at +0x18, ... }`; the embedded dictionary has the same layout
as a `.ytd` but sits at an arbitrary image offset (use
`RageTextureDictionary::parse_at`).

Verified on `cs_brad/head_000_r.ydd`: `head_normal_000` (1024x1024 DXT1),
`head_spec_000` (512x512 DXT5), `head_wrinkle_a`/`head_wrinkle_b` and six
`head_wrinkle_mask_*` maps, all decoding to RGBA. The loose `*_diff_*.ytd` files
provide the diffuse albedo.

### Verified dictionary layout

Following CodeWalker's `TextureDictionary` layout, the image is a
`pgDictionary<grcTexture>`: `ResourceFileBase` (16 bytes) plus 16 bytes of
unknowns, then two 16-byte `atArray` records:

| Offset | Field |
| --- | --- |
| `+0x20` | texture name hashes (`u64 data; u16 count; u16 capacity`) |
| `+0x30` | texture pointers (`u64 data; u16 count; u16 capacity`) |

Each texture record (`TextureBase` + `Texture`) carries:

| Offset | Field |
| --- | --- |
| `+0x28` | name pointer (`u64`, NUL-terminated string) |
| `+0x50` | width (`u16`), `+0x52` height, `+0x54` depth, `+0x56` stride |
| `+0x58` | D3D format code (`u32`) |
| `+0x5D` | mip levels (`u8`) |
| `+0x70` | mip data pointer (`u64`) |

Mip data length is `stride * height` for level 0, quartered for each further
level. Verified on `cs_brad/head_diff_000_a_whi.ytd`: `head_diff_000_a_whi`,
**1024x1024**, 9 levels, **DXT1** (`0x31545844`), stride 512, 699,048 bytes.

Supported decodes in `ow-asset`: DXT1/BC1, DXT3/BC2, DXT5/BC3, **BC7/BPTC
(fully decoded — all eight modes incl. P-bits, partitions and rotations in
`decode_bc7`/`decode_bc7_block`, unit-tested against independent reference
vectors)**, and uncompressed `A8R8G8B8`, `X8R8G8B8`, `A8B8G8R8`, `L8`, `A8`.
(BC7 is not asserted on a real BC7 texture by `rage_real_assets.rs`.)

### ShaderFX offsets

The `gr::Shader` entry offsets are given **once**, in §4's corrected table
(including the `+0x12` constant and the reserved-field map); this section no
longer duplicates them. There is no shader-name pointer in the entry; the
name exists only as a hash.

The convention for a texture set is a base name plus suffixes, matching the
six shader samplers:

| Sampler | Texture |
| --- | --- |
| `DiffuseSampler` | `NAME` |
| `DiffuseExtraSampler` | `NAME` |
| `DetailSampler` | `NAME` (detail map) |
| `BumpSampler` | `NAME_n` |
| `SpecSampler` | `NAME_s` |
| `TextureSamplerDiffPal` | `NAME_dpal` |

Real examples from the carbine: `W_AR_CarbineRifle`, `W_AR_CarbineRifle_n`,
`W_AR_CarbineRifle_s`, `W_AR_CarbineRifle_Dpal`.

---

## 8. Coordinate frames

**Status:** [inference] from the axis definitions below, confirmed in code
(DOC-5(f)): the Blender pipeline's glTF exporter writes positions as
`(world.x, world.z, −world.y)`
(`tools/blender_mcp/blender_addon/ferge_gta_pipeline.py`).

| Frame | Axes |
| --- | --- |
| RAGE / GTA 5 | X right, Y forward, Z up |
| Blender | X right, Y forward, Z up (identical to RAGE) |
| glTF 2.0 | X right, Y up, Z toward the viewer |
| Ferge engine | X right, Y up, Z forward |

Blender therefore needs no re-orientation before authoring: a model built in
Blender is already in the RAGE frame. Converting to glTF is the single axis
swap `(x, y, z) → (x, z, −y)` (negating y keeps the frame right-handed when
z-forward becomes y-up). The Ferge engine reads glTF directly, so the
engine-side transform is `(x, y, z)_gta → (x, z, −y)_ferge` — **not**
`(x, z, y)` as this section previously stated (sign error).

---

## 9. What is still unknown

Recorded so the next investigation starts from facts, not guesses.
(Resolved since the previous revision — removed from this list: drawable
`+0x40/+0x44` (§3), shader `+0x12`/reserved map (§4), the ped
`gr::VertexDeclaration` encoding in outline (§5, provisional), and the
container/hierarchy levels of the animation-clip layout (§1 of
`docs/re/format-gaps.md`).)

* the interpretation of the `system_flags` / `graphics_flags` page-allocation
  bit fields beyond "the decompressed image is page aligned" (`rage.rs`
  stores but does not interpret them; `rsc7.rs::Rsc7VirtualAllocation::decode`
  asserts an interpretation used only by the legacy split parser and not
  verified against real-file sizes);
* shader entry `+0x14`/`+0x16` size-field semantics, the constant `+0x21 =
  0xFF` byte, whether bit 31 of the `+0x10` word ever clears, and the
  parameter-object layout at entry `+0x00`;
* the skeleton channel-mask location inside the 80-byte bone record (the
  parser hardcodes mask 0, scale `ONE` and sibling `−1` — §6), and the
  `+0x24`/`+0x38` bone fields;
* vertex-declaration residuals: bit-8 channel role, never-set bits 9–13/15,
  whether the packed word ever differs from `0x7755555555996996`, and the
  stride field width — plus fixing `rage.rs` to the provisional encoding
  (§5);
* the canonical `.ydd` model-list slot (code probes five slots, first win —
  §3), and the `.ydr` `+0x00` pointer's exact role;
* animation clips below the chunk level: per-frame packed encoding
  (channel application, quantisation, bone mapping), hash-map bucket
  algorithm, hierarchy `Y`/`+0x1C` hash/`+0x50` array, chunk-header
  `+0x00` hash and `+0x18/+0x1C` fields, and multi-clip dictionaries —
  ped clip-sets sit in AES-encrypted (NG) archives and remain unread
  (`docs/re/format-gaps.md` §0.2, §1.7);
* why the bounding vec4 `w` slot holds the sentinel `0x7F800001`, and
  whether a real fourth component ever occurs there.
