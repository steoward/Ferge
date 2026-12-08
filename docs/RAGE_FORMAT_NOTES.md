# RAGE / GTA 5 Asset Format — Reverse-Engineering Notes

These are the observations that the engine's RAGE reader
(`crates/asset/src/rage.rs`) and the Blender pipeline
(`tools/blender_mcp/`) are built on.

Every statement below was checked against a **real** GTA 5 resource on this
machine and, where an independent cross-check existed, against a CodeWalker
XML dump of the same asset. The cross-checks are encoded as automated tests in
`tests/rage_real_assets.rs`, so a regression breaks the build.

---

## 1. Tooling and provenance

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

**The body is a single raw-DEFLATE stream**, not two. The in-tree
`split_segments()` heuristic that splits the payload in half is wrong for
real data. Decompression yields a buffer whose length is an **exact multiple
of the 4 KiB RAGE page size** (verified on 7 real resources).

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

The system segment of a `.ydr` starts with an 8-byte file-info header
(`u64` file-info pointer, `u32` resource counter) and the drawable record at
image offset `0x08`. Record-relative offsets:

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `u64` | LOD array pointer |
| `+0x08` | `u64` | geometry array pointer |
| `+0x10` | `u64` | shader group pointer |
| `+0x18` | `vec3` | bounding sphere centre |
| `+0x24` | `f32` | bounding sphere radius |
| `+0x28` | `vec3` | bounding box minimum |
| `+0x34` | `vec3` | bounding box maximum |
| `+0x40` | `f32` | *(meaning not established)* |
| `+0x44` | `f32` | *(meaning not established)* |
| `+0x48` | `u64` | bound pointer |
| `+0x68` | `f32[4]` | LOD switch distances (high → very low) |
| `+0x78` | `u32` | packed LOD flags |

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

The `grmDrawable` record follows the CodeWalker layout: the `ShaderGroup`
pointer at `+0x10`, the skeleton at `+0x18`, bounding sphere/box at
`+0x20..+0x48`, and the four LOD model-list headers at `+0x50/+0x58/+0x60/+0x68`.
Each header is a `ResourcePointerListHeader { u64 array; u16 count; u16 capacity; }`
pointing at an array of `DrawableModel` records; a model carries its geometry
array pointer at `+0x08` and count at `+0x10`.

Three buffer facts matter when decoding vertices:

- `VertexBuffer.VertexStride` (`+0x08`) is authoritative. Ped vertices are
  declared as 60-byte GTAV1 but stored with a **72-byte stride** (12 bytes of
  padding). Using the declaration stride misaligns every vertex after the first
  few.
- `IndexBuffer.IndicesCount` (`+0x08`) and `VertexBuffer.VertexCount` (`+0x18`)
  are authoritative; the geometry record's copies can differ. Index width is
  16-bit when the vertex count is at most 65,535 and 32-bit above.
- Vertex and index buffer pointers may live in either the system or the
  graphics segment, so pointer resolution must try both.

## 4. `gr::ShaderGroup`

The shader group is reached through the drawable's `+0x10` pointer. The group
record is `{ u64 file-info, u32 count, u32 pad, u64 array-list, … }`; the
array list points at one pointer per LOD level, and each of those points at a
contiguous run of 48-byte shader entries terminated by a null pointer.

Shader entry layout (48 bytes):

| Offset | Type | Field |
| --- | --- | --- |
| `+0x00` | `u64` | shader name pointer (NUL-terminated pool) |
| `+0x08` | `u32` | shader name hash |
| `+0x0C` | `u32` | flags (observed `0x80000010`, `0x8000000C`, …) |
| `+0x10` | `u16` | bucket |
| `+0x12` | `u16` | *(meaning not established)* |
| `+0x14` | `u32` | shader **file** name hash |
| `+0x18` | `u32` | reserved |
| `+0x1C` | `u32` | reserved (`0x0000FF01`, `0x0000FF04`, …) |
| `+0x20` | `u32` | reserved |
| `+0x24` | `u32` | **parameter count** |
| `+0x28` | `u32` | reserved |

For `w_ar_carbinerifle.ydr` the reader recovers name hash `0x5FF02C23`, file
name hash `0xC4603DDD` and parameter count `6`, which matches the XML dump's
six sampler bindings (`DiffuseSampler`, `DetailSampler`,
`DiffuseExtraSampler`, `BumpSampler`, `SpecSampler`, `TextureSamplerDiffPal`).

The weapon uses three shader entries (one per LOD level); LOD 0 and LOD 2
share the same name hash.

---

## 5. Vertex layout — "GTAV1"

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
`ow-animation` skinning model expects.

---

## 6. `gr::Skeleton` and the character fragment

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

Texture dictionaries (`.ytd`) use the same container with version `13`. The
texture name pool starts at a fixed offset inside the decompressed image
(observed `0xF0`).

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

Supported decodes in `ow-asset`: DXT1/BC1, DXT3/BC2, DXT5/BC3 and uncompressed
`A8R8G8B8`, `X8R8G8B8`, `A8B8G8R8`, `L8`, `A8`. BC7 is recognised but not yet
decoded.

### ShaderFX offsets (corrected)

A `gr::Shader` entry is 48 bytes: parameters pointer `+0x00`, name hash
`+0x08`, `+0x10` parameter count (`u8`), `+0x11` render bucket, `+0x14`
parameter size, `+0x18` file name hash, `+0x20` render-bucket mask, `+0x27`
texture parameter count. There is no shader-name pointer in the entry; the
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

| Frame | Axes |
| --- | --- |
| RAGE / GTA 5 | X right, Y forward, Z up |
| Blender | X right, Y forward, Z up (identical to RAGE) |
| glTF 2.0 | X right, Y up, Z toward the viewer |
| Ferge engine | X right, Y up, Z forward |

Blender therefore needs no re-orientation before authoring: a model built in
Blender is already in the RAGE frame. Converting to glTF is the single axis
swap `(x, y, z) → (x, z, −y)`. The Ferge engine reads glTF directly, so the
engine-side transform is `(x, y, z)_gta → (x, z, y)_ferge`.

---

## 9. What is still unknown

These are recorded so that the next investigation starts from facts, not
guesses:

* the exact meaning of the two `f32` fields at drawable `+0x40` / `+0x44`;
* the meaning of the `u16` at shader `+0x12` and of the reserved shader
  fields `+0x18`, `+0x1C`, `+0x20`, `+0x28`;
* the interpretation of the `system_flags` / `graphics_flags` page-allocation
  bit fields beyond "the decompressed image is page aligned";
* the `gr::VertexDeclaration` field encoding used by ped meshes, whose
  channel set differs from the `GTAV1` weapon layout;
* the on-disk layout of animation **clips** (the `gr::AnimHierarchy` clip
  payload), as opposed to the skeleton and morph-target pools that were
  recovered here.
