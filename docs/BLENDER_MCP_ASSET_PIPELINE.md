# Blender MCP Asset & Animation Pipeline — Rockstar-Level Production Guide

A complete, evidence-based procedure for creating GTA 5 / RAGE conformant
3D models, characters, vehicles, weapons, props, textures and animations with
Blender driven over the Model Context Protocol.

Statements below are tagged where their evidence differs:
`[verified]` means recovered from a named real GTA 5 resource and recorded
in [`RAGE_FORMAT_NOTES.md`](RAGE_FORMAT_NOTES.md) (which makes the finer
test-verified / observed-once distinction); `[inference]` means a pipeline
convention or interpretation in the addon or this guide, not directly
established. In particular, the per-bone channel-mask location, the claim
that such a mask is how RAGE keeps clip data small, the completeness of
the reduced core bone list in §2.2, and the reading of LOD distance `9998`
as "never switch" are **[inference]** unless a section says otherwise.
The engine reader that consumes the result is
`crates/asset/src/rage.rs` (its skeleton parser leaves the channel mask
at zero — §2.3); the Blender side is `tools/blender_mcp/`.

---

## 0. What "Rockstar level" actually means

Rockstar-grade content is not a single technique. It is a **contract** between
five layers, all of which have to hold at the same time:

| Layer | Rockstar's rule | Where it breaks first |
| --- | --- | --- |
| **Silhouette** | a character must be readable as a black shape at 200 px | over-detailed clothing, bad proportions |
| **LOD discipline** | four LODs whose *screen-space* error is bounded | one mesh reused for every distance |
| **Texture budget** | a small number of atlases, tightly packed, with mips | per-material 2K maps, no atlas |
| **Skinning** | four influences per vertex, hand-weighted, no shear | automatic weights, mirrored seams |
| **Motion** | authored clips with per-joint channel masks **[inference]** (§2.3), 30 Hz | baked physics instead of keyframes |

The engine side of this repository already implements the **skinning**, the
**LOD chain** and the **animation blend** layers (`ow-animation`). What it was
missing was the asset layer: the RAGE container layout, the real vertex
format and the real skeleton. That is what this pipeline supplies.

---

## 1. Installation

### 1.1 Blender

Blender **5.2 LTS** is installed at
`C:\Program Files\Blender Foundation\Blender 5.2\blender.exe`.

The pipeline addon lives at
`tools/blender_mcp/blender_addon/ferge_gta_pipeline.py`.

Two ways to load it:

* **Permanent** — `Edit > Preferences > Add-ons > Install…`, pick the file,
  then enable *Ferge GTA Pipeline*.
* **Per session** — launch Blender with
  `blender.exe --python tools/blender_mcp/blender_addon/ferge_gta_pipeline.py -- --serve`.

The `--serve` switch starts the JSON command socket on
`127.0.0.1:9876` (override with `FERGE_BLENDER_PORT`).

### 1.2 MCP server

`tools/blender_mcp/server.py` is a stdio MCP server that proxies every tool
call to the Blender socket.

```powershell
python -m pip install mcp
python tools/blender_mcp/server.py
```

Register it with an MCP client (for example `opencode`):

```json
{
  "mcp": {
    "ferge-blender": {
      "type": "local",
      "command": ["python", "D:/Projects/OpenWorldEngine/tools/blender_mcp/server.py"],
      "environment": {
        "FERGE_BLENDER_EXE": "C:/Program Files/Blender Foundation/Blender 5.2/blender.exe",
        "FERGE_BLENDER_AUTOSTART": "1"
      }
    }
  }
}
```

With `FERGE_BLENDER_AUTOSTART=1` the server launches Blender itself when the
socket is not open.

### 1.3 Verify the installation

```powershell
python tools/blender_mcp/smoke_test.py
```

The smoke test starts a real Blender, exercises the whole command surface and
asserts the answers. Expected output:

```
ok  conventions: 40 bones, 41 face morphs
ok  rig.humanoid: 40 bones
ok  rig.face: 42 morph targets
ok  rig.vehicle: 7 bones
ok  scene.info: 3 objects
ok  mesh.bounds: radius 0.2078
ok  anim.build_clip: a_jog_idle
ok  export.rage_descriptor: …\face.rage.json
ok  export.glb: 10532 bytes
ok  mesh.prepare
all checks passed
```

---

## 2. The RAGE cheat sheet

Read this once; rules below are tooling conventions unless tagged
`[verified]`.

### 2.1 Vertex layout — "GTAV1", 60-byte stride

| # | Channel | Type | Bytes | Offset |
| --- | --- | --- | --- | --- |
| 0 | Position | 3 × `f32` | 12 | 0 |
| 1 | BlendWeights | 4 × `u8` normalised | 4 | 12 |
| 2 | BlendIndices | 4 × `u8` | 4 | 16 |
| 3 | Normal | 3 × `f32` | 12 | 20 |
| 4 | Colour0 | 4 × `u8` normalised | 4 | 32 |
| 5 | TexCoord0 | 2 × `f32` | 8 | 36 |
| 6 | Tangent | 4 × `f32` | 16 | 44 |

**Four bone influences maximum, per vertex.** The weights are stored as
normalised bytes, so the precision is 1/255 — a weight below ~0.004 is
effectively zero. Never rely on a fifth influence.

### 2.2 Bone naming

| Prefix | Family | Drivable by clips |
| --- | --- | --- |
| `SKEL_` | core skeleton | yes |
| `IK_` | IK targets | no |
| `PH_` | physics | no (simulated) |
| `MH_` / `SM_` / `SPR_` / `RB_` | clothing | yes, by the clip |
| `FACIAL_` | morph targets (shape keys) | via morph weights |
| `Trap_` / `FX_` / `Bag*` / `Harness_*` | accessories | mostly no |

The tree below is the **reduced core subset this pipeline ships**
(`GTA_HUMANOID_BONES` in the addon): the names are observed in
`player_zero.yft` **[verified]**, but presenting this subset as a complete
real-character skeleton is **[inference]** — it is not exactly as a real
character fragment appears. `RAGE_FORMAT_NOTES.md` §6 records 353 bone
records in `player_zero.yft` (the recovery test asserts at least 300 when
the assets are present), and its finger chains run
`00–02, 10–12, 20–22, 30–32, 40–42` per hand, where the reduced list
below keeps only `Finger00 → 01 → 02` per hand:

```
SKEL_ROOT
└── SKEL_Pelvis
    ├── SKEL_Spine0 → SKEL_Spine1 → SKEL_Spine2 → SKEL_Spine3
    │   ├── SKEL_Neck_1 → SKEL_Head
    │   ├── SKEL_L_Clavicle → SKEL_L_UpperArm → SKEL_L_Forearm → SKEL_L_Hand
    │   │   └── SKEL_L_Finger00 → 01 → 02
    │   └── SKEL_R_Clavicle → SKEL_R_UpperArm → SKEL_R_Forearm → SKEL_R_Hand
    │       └── SKEL_R_Finger00 → 01 → 02
    ├── SKEL_L_Thigh → SKEL_L_Calf → SKEL_L_Foot → SKEL_L_Toe0
    └── SKEL_R_Thigh → SKEL_R_Calf → SKEL_R_Foot → SKEL_R_Toe0
```

plus `IK_Root`, `IK_Head`, `IK_L_Hand`, `IK_R_Hand`, `IK_L_Foot`, `IK_R_Foot`,
`PH_L_Hand`, `PH_R_Hand`, `PH_L_Foot`, `PH_R_Foot`.

### 2.3 Per-joint animation channel mask **[inference]**

This bit table is the Blender pipeline's own convention (`BoneChannelMask`
in `crates/asset/src/rage.rs` and `BONE_CHANNEL_BITS` in the addon):

```
RotX=1  RotY=2  RotZ=4  TransX=8  TransY=16  TransZ=32  Unk0=64
```

In this pipeline's convention, a bone tagged `RotX|RotY|RotZ` is treated
as rotation-driven. **[inference]** It is **not established** where, or
whether, such a mask is stored inside the 80-byte `gr::Skeleton` bone
record: `RAGE_FORMAT_NOTES.md` §6/§9 record the location as unknown (an
earlier `+0x70` claim lay beyond the record and is withdrawn), and the
recovered parser (`walk_bone_array` in `rage.rs`) hardcodes
`BoneChannelMask(0)`. Likewise, the claim that such a mask is how RAGE
keeps clip data small — that a clip stores only the channels a joint
uses — is **[inference]**, not a recovered fact: the per-frame packed
clip encoding is still listed as unknown in `RAGE_FORMAT_NOTES.md` §9.

### 2.4 LOD chain

Four levels: **high / medium / low / very low**. **[verified]** For the
carbine drawable, all four recorded switch distances are `9998` and the
high LOD is flagged (`flags = 5`) while the lower three are `0`
(test-verified against the CodeWalker dump; `RAGE_FORMAT_NOTES.md` §3).
**[inference]** Reading `9998` as "never switch", and generalising it as
the default for weapons and props in general, is an interpretation — the
carbine observation alone does not establish that semantics. Characters
and vehicles override the first three entries with real distances (the
30 m / 120 m / 400 m figures elsewhere in this guide are pipeline
guidance, not recovered constants).

### 2.5 Textures

| Sampler | Suffix | Meaning |
| --- | --- | --- |
| `DiffuseSampler` | — | albedo |
| `DiffuseExtraSampler` | — | second albedo (e.g. damage overlay) |
| `DetailSampler` | — | high-frequency detail |
| `BumpSampler` | `_n` | normal map |
| `SpecSampler` | `_s` | specular / roughness |
| `TextureSamplerDiffPal` | `_dpal` | palette / mask |

### 2.6 Coordinate frame

Blender, RAGE and GTA 5 share the same frame (**X right, Y forward, Z up**).
Author in Blender exactly as you would for any other game; the exporter does
the single axis swap into glTF for you.

---

## 3. The MCP command surface

| Tool | Command | Purpose |
| --- | --- | --- |
| `blender_conventions` | `conventions` | read the conventions this build implements |
| `blender_scene_reset` | `scene.reset` | empty the scene before a new asset |
| `blender_scene_info` | `scene.info` | list objects, actions, materials, vertex groups |
| `blender_build_humanoid_rig` | `rig.humanoid` | create the `SKEL_*` armature |
| `blender_build_face_rig` | `rig.face` | create the `FACIAL_*` morph-target mesh |
| `blender_build_vehicle_rig` | `rig.vehicle` | create the vehicle helper bones |
| `blender_prepare_vertex_data` | `mesh.prepare` | create colour/tangents, prune weights |
| `blender_build_lods` | `mesh.lods` | build the four-level LOD chain |
| `blender_compute_bounds` | `mesh.bounds` | compute the RAGE bounding volume |
| `blender_build_clip` | `anim.build_clip` | create a GTA-named 30 Hz action |
| `blender_export_animation` | `anim.export` | per-joint channel report for a clip |
| `blender_export_glb` | `export.glb` | RAGE-conformant glTF export |
| `blender_export_rage_descriptor` | `export.rage_descriptor` | drawable descriptor JSON |

---

## 4. Character pipeline

### 4.1 Order of operations

```
1. scene.reset
2. rig.humanoid                       → the SKEL_* armature
3. author the body mesh in Blender    (modelling is manual)
4. name the vertex groups after bones
5. mesh.prepare                       → colour, tangents, weight pruning
6. rig.face                           → the FACIAL_* morph targets
7. mesh.lods                          → LOD0..LOD3
8. mesh.bounds                        → the drawable bound
9. author the animation clips
10. anim.export                       → per-joint channel report
11. export.glb + export.rage_descriptor
```

### 4.2 Modelling rules that decide whether a character looks Rockstar-grade

* **Build at 1:1 in metres.** GTA 5 peds are about 1.80 m. The engine's
  collision and camera code assume metric units; a scaled root makes the
  character swim through the ground.
* **Keep the pelvis at Z = 0.98.** In the real RAGE data the foot plane of a
  character sits at `Z = 0.98` in the asset's own space. The exporter writes
  the mesh in world space, so place the rig so that the soles of the feet are
  at `Z = 0.98` above the asset origin, or normalise afterwards.
* **Separate the clothing bones.** Cloth (`MH_*`), shirt (`SM_*`) and ribbon
  (`RB_*`) bones must exist on the armature even when the cloth is static;
  the animation system looks them up by name.
* **Never leave the face as a painted texture.** GTA 5 blends real morph
  targets. Ship the `FACIAL_*` shape keys.

### 4.3 Skinning rules

* **Weight by hand, in the 40 % rule.** A vertex is influenced by at most
  two bones in a well-authored model; the four-influence budget is a safety
  net, not a target.
* **Mirror the weights.** A `Left`/`Right` pair must have mirrored weight
  assignments, otherwise the character deforms asymmetrically under animation.
* **Pin the joints.** The elbow, knee, wrist and ankle vertices must be
  100 % weighted to the joint itself, or the limbs collapse.
* **Zero the root influence on the head.** A vertex that is partly weighted
  to `SKEL_ROOT` will swim when the character turns.
* `mesh.prepare` prunes to four influences and renormalises, but it cannot
  fix bad weights — it only guarantees the layout is legal.

### 4.4 Morph targets

The face mesh carries one shape key per `FACIAL_*` name. The naming is
strictly `FACIAL_<side>_<feature>` with side in `{L, R}` and the feature in
a fixed vocabulary (`eyelidUpper`, `eyelidLower`, `eyeball`, `lipUpper`,
`lipLower`, `lipCorner`, `cheekInner`, `cheekOuter`, `noseBridge`,
`noseTip`, `jaw`, `chin`, `chinSide`, `chinSkinTop`, `chinSkinMid`,
`chinSkinBottom`, `ear`, `earLower`, `forehead`, `underChin`, `jawRecess`,
`masseter`, `temple`, `eyelashUpperOuter`, `eyelashLowerOuter`,
`skull`, `nostrilThickness`, `noseLower`, `noseUpper`, `tongueA`…`tongueE`).

Call `blender_conventions` to obtain the exact list this build ships with.

### 4.5 Character LODs

| LOD | Typical triangle budget | Notes |
| --- | --- | --- |
| 0 (high) | 8 k – 25 k | full face, full hands, all cloth |
| 1 (medium) | 3 k – 8 k | simplified face, merged fingers |
| 2 (low) | 800 – 2 k | no face, hands as blocks |
| 3 (very low) | 200 – 600 | capsule limbs, no cloth |

`mesh.lods` decimates with a ratio, but **decimation destroys hand-authored
weights**. For characters, build the lower LODs by hand and re-weight them.

---

## 5. Vehicle pipeline

### 5.1 Bone set

```
CHASSIS
├── WHEEL_FL → STEER_FL
├── WHEEL_FR → STEER_FR
├── WHEEL_RL
└── WHEEL_RR
```

`STEER_*` is the steering pivot; the wheel spins around its own axis. The
engine's `prologue/src/vehicles.rs` expects the wheel pivots to be named
consistently so it can spin and steer them.

### 5.2 Vehicle rules

* **Separate the body from the glass.** Glass uses a separate draw call with
  a different shader; the GTA 5 convention is a separate material slot with
  a low-roughness, low-alpha surface.
* **Bake the suspension.** The wheel pivots must sit at the wheel centre, and
  the chassis origin at the centre of the wheelbase, so the physics solver can
  place the body on the ground.
* **Keep the tyre contact at Z = 0.** Vehicles are authored with the tyre
  bottoms on the ground plane.
* **Mirror the left/right sides** in the same way as characters.

### 5.3 Vehicle LODs

Vehicles need a real distance ramp; the `9998` value observed on the
carbine (§2.4) is not evidence for a vehicle ramp:

| LOD | Distance | Typical budget |
| --- | --- | --- |
| 0 | 0 m | 40 k – 120 k triangles |
| 1 | 60 m | 12 k – 30 k |
| 2 | 180 m | 3 k – 8 k |
| 3 | 500 m | 600 – 2 k |

---

## 6. Weapon pipeline

Weapons are the simplest case and the one the reverse engineering covered
most completely.

* One mesh, one draw call, **60-byte GTAV1 vertices**.
* The `GTAV1` layout includes blend weights and indices, so weapons can be
  attached to a hand bone and follow the animation.
* Texture set: `NAME`, `NAME_n`, `NAME_s`, `NAME_dpal`.
* LOD distances all `9998` **[verified]** on the observed carbine; "the
  weapon never switches LOD" is **[inference]** (§2.4).
* The weapon's own bone set (`Gun_Root`, `Gun_GripL`, `Gun_GripR`,
  `Gun_Breach`, `Gun_Cock1`, `WAPClip`, `WAPGrip`, `WAPScop`, `WAPSupp`)
  belongs to the weapon, not to the character: it is parented to the
  character's hand bone at runtime. **[inference]** This list is a
  pipeline convention; `RAGE_FORMAT_NOTES.md` records no carbine
  skeleton entry count corroborating it.

For `w_ar_carbinerifle.ydr`, the reader recovers a **texture-parameter
count of `6`** **[verified]** (the parameter count at shader-entry
`+0x10` is 16 for that entry), matching its six sampler bindings.

---

## 7. Prop pipeline

* One mesh, one material, no skeleton.
* LOD distances all `9998` unless the prop is large (a building gets a real
  ramp). **[inference]** `9998` here is this pipeline's default carried
  over from the carbine observation (§2.4), not a recovered prop constant.
* Bounds are computed with `mesh.bounds`; they feed the streaming system,
  so an incorrect bound means the prop pops in late or never.

---

## 8. Animation pipeline

### 8.1 Clip naming

GTA 5 clip names are `a_<family>_<variant>`:

```
a_idle          a_walk_fwd      a_run_fwd        a_jog_idle
a_sprint        a_crouch_idle   a_climb_up       a_step_01
```

The addon creates actions with that convention and tags them with
`rage_fps = 30`.

### 8.2 Frame rate

**GTA 5 animation clips are 30 Hz.** If the Blender scene runs at 24 or 60
fps, the clip must be resampled to 30 Hz before export, or the character
will play the animation at the wrong speed. The exporter's
`export_force_sampling` and `export_bake_animation` settings exist for
exactly this.

### 8.3 Channel masks

Use `anim.export` after keying a clip. It reports, for every bone the clip
touches, a channel mask and the keyframe count. **[verified]** Deriving
that report from Blender f-curves (a location curve adds all three
`Trans*` channels, a rotation curve all three `Rot*` channels) is this
addon's tool behaviour (`export_animation_clip`); **[inference]** that
RAGE stores or uses such a mask is not established (§2.3):

```json
{
  "action": "a_walk_fwd",
  "fps": 30,
  "bones": [
    { "bone": "SKEL_L_Thigh", "channels": ["RotX","RotY","RotZ"],
      "channel_mask": 7, "keyframes": 24 }
  ],
  "keyframes": 312
}
```

Rules:

* A joint that is only rotated must have **no** translation curves. The
  Blender report's mask is derived from the curves, so a stray location
  key on a wrist adds `TransX|TransY|TransZ` to that report **[verified
  tool behaviour]**; whether it inflates a real RAGE clip is
  **[inference]** (§2.3).
* Use one action per clip, and keep the action range tight. An action that
  runs from frame 1 to frame 250 but only has keys in 20–70 wastes clip
  memory and breaks the blend windows.
* Loop clips must have matching first and last keyframes. GTA 5 blends
  between two clips; a pop at the seam is a first/last frame mismatch.

### 8.4 Blending and the engine

The engine's `ow-animation` crate implements the clip model this produces:

* `AnimationClip` with `TransformTrack`s of translation / rotation / scale;
* `Step`, `Linear` and **Cubic Hermite** interpolation, with quaternions
  always slerped;
* `Blend1D`, `Blend2D`, additive and cross-fade blend trees;
* linear blend skinning with four influences.

The importer path that feeds it is `crates/asset/src/rage.rs` →
`RageSkeleton` → `ow_animation::Skeleton`.

---

## 9. Texture pipeline

### 9.1 Resolution and count

| Asset class | Atlas size | Count |
| --- | --- | --- |
| Weapon | 2048 × 2048 | 1 – 2 |
| Vehicle | 2048 × 2048 | 2 – 4 |
| Character | 2048 × 2048 | 4 – 8 (per outfit) |
| Prop | 1024 – 2048 | 1 – 3 |

### 9.2 Packing rules

* **One material per atlas region**, with a 4-pixel gutter to stop mip
  bleeding.
* **Keep the UV islands inside a quadrant per material** when the engine
  uses a quadrant remap; the repository's `export_gta_real_models.py`
  applies exactly such a remap (`uv_offset + uv * uv_scale`), so the atlas
  layout and the UVs must agree.
* **Generate mips down to 1×1** with a box filter, and never let a mip level
  sample across an island boundary.
* **Normal maps** must be tangent-space, OpenGL (+Y up) convention, matching
  the `Tangent` channel the engine reads.

### 9.3 Colour space

* `DiffuseSampler`: sRGB.
* `BumpSampler` (`_n`): linear, never gamma-corrected.
* `SpecSampler` (`_s`): linear.
* `TextureSamplerDiffPal` (`_dpal`): linear; it is a mask, not colour.

The engine's `crates/render/src/material.rs` has a metallic-roughness
parameterisation; GTA 5 uses a specular map instead. Bridge the two in the
material: treat `_s` as the specular/roughness source and derive the
metallic-roughness pair from it.

### 9.4 Authoring the deferred detail inputs

The deferred geometry pass reads two optional per-material maps: a detail
albedo map, sampled at `uv * detail_scale` and multiplied into the base albedo
(`crates/render/src/gpu_deferred.rs:271`), and a tangent-space wrinkle normal
map, blended into the shading normal by `wrinkle_strength` (clamped to
`0..=1`, `crates/render/src/gpu_deferred.rs:280-290`). Both values are authored
per material in glTF, in the material's `extras` object
(`crates/asset/src/model.rs:263-330`, read by `crates/asset/src/loader.rs:189`):

```json
"extras": { "detail_scale": [4.0, 2.0], "wrinkle_strength": 0.25 }
```

* `detail_scale` accepts a two-component array (tiling per axis) or a single
  number, which is used on both axes. It multiplies the authored UV, so
  `[4, 2]` tiles the detail map four times horizontally and twice vertically;
  larger values give finer high-frequency detail. A material with no detail
  map bound is unaffected.
* `wrinkle_strength` is the blend weight of the wrinkle normal map, not a
  multiplier on detail albedo: `0` leaves the shading normal untouched, `1` is
  full strength. It has no effect unless a wrinkle map is bound (`u_has_wrinkle`
  is only set when one is).
* Both keys are optional and independent. Absent or wrongly typed values (an
  array of the wrong length, a string, `null`, a number outside `f32`) are
  dropped at load, so the material keeps the engine defaults (`detail_scale`
  `(1.0, 1.0)`, `wrinkle_strength` `1.0`) and an older GLB without extras keeps
  its previous appearance. The renderer additionally sanitises at property
  level: a non-finite `detail_scale` component becomes `1.0` and a non-finite
  `wrinkle_strength` becomes `0.0` (`crates/render/src/gpu_deferred.rs:1014-1018`),
  so a bad value disables the effect instead of corrupting the material.
* The Prologue material carries both values into the GPU and forward paths
  (`prologue/src/assets.rs:86-101`); nothing is authored inside the `.ytd`
  texture dictionaries, which have no field for either value.

---

## 10. Export

### 10.1 What the exporter writes

`export.glb` uses a **purpose-built** glTF writer rather than Blender's
generic exporter, so that:

* the attribute set is exactly `POSITION, NORMAL, TANGENT, TEXCOORD_0,
  COLOR_0, JOINTS_0, WEIGHTS_0`;
* `JOINTS_0` is `VEC4` of `UNSIGNED_BYTE`, matching GTA's 4-byte bone
  indices;
* `WEIGHTS_0` is `VEC4` of `FLOAT`, normalised to sum to 1;
* the tangent keeps its handedness in `w`;
* the export does not depend on Blender's window context, so it works in
  headless mode as well.

The engine reads this file with `ow-asset`'s glTF loader, which already
parses skins, joints and weights.

### 10.2 The drawable descriptor

`export.rage_descriptor` writes the JSON that mirrors a `gr::Drawable`
record. The `9998` distances and `[5, 0, 0, 0]` flags in this example are
**[verified]** for the observed carbine; as a general default they are
this pipeline's (`GTA_DEFAULT_LOD_DISTANCES` / `GTA_DEFAULT_LOD_FLAGS`)
**[inference]**:

```json
{
  "name": "my_carbine",
  "version": 165,
  "layout": "GTAV1",
  "stride": 60,
  "channels": ["Position","BlendWeights","BlendIndices","Normal",
               "Colour0","TexCoord0","Tangent"],
  "bounds": { "sphere_center": [...], "sphere_radius": ...,
              "box_min": [...], "box_max": [...] },
  "lod_distances": [9998.0, 9998.0, 9998.0, 9998.0],
  "lod_flags": [5, 0, 0, 0],
  "shader_samplers": ["DiffuseSampler","DetailSampler",
                      "DiffuseExtraSampler","BumpSampler",
                      "SpecSampler","TextureSamplerDiffPal"],
  "texture_suffixes": { "BumpSampler": "_n", "SpecSampler": "_s",
                        "TextureSamplerDiffPal": "_dpal" },
  "objects": [ { "name": "...", "vertices": 0, "polygons": 0,
                 "materials": [], "vertex_groups": [] } ]
}
```

This is what the engine needs to rebuild the drawable, the shader group and
the LOD chain without re-deriving them from the geometry.

---

## 11. A complete worked example (MCP calls)

A character weapon, start to finish:

```
blender_scene_reset()

# 1. the rig the weapon is attached to
blender_build_humanoid_rig  { "name": "SKEL_ROOT" }

# 2. the weapon mesh is modelled in Blender by hand and named "carbine"
blender_prepare_vertex_data { "name": "carbine" }

# 3. weight the weapon to the hand bone
#    (vertex group "SKEL_R_Hand" created in Blender, weights authored)

# 4. weapon LOD distances 9998 (observed on the carbine; "never switch"
#    is [inference], §2.4)
blender_build_lods { "name": "carbine",
                     "distances": [9998, 9998, 9998, 9998] }

# 5. the drawable bound
blender_compute_bounds { "name": "carbine" }

# 6. a 30 Hz clip
blender_build_clip { "name": "a_reload", "frame_start": 1,
                     "frame_end": 45, "fps": 30 }

# 7. verify the Blender-side per-joint channel report (§8.3; RAGE
#    storage of the mask is [inference], §2.3)
blender_export_animation { "armature": "SKEL_ROOT", "action": "a_reload" }

# 8. export
blender_export_rage_descriptor { "objects": ["carbine"],
                                 "path": "prologue/assets/local/models/carbine.rage.json",
                                 "name": "carbine" }
blender_export_glb { "objects": ["carbine"],
                    "path": "prologue/assets/local/glb/carbine.glb" }
```

---

## 12. Production checklist

### Geometry
- [ ] Metres, origin on the ground plane (characters: soles at Z = 0.98)
- [ ] Triangle budget inside the class budget
- [ ] Four LODs with a real distance ramp for characters and vehicles
- [ ] Normals consistent, no flipped faces, no zero-length normals
- [ ] Tangents generated and consistent with the UV winding

### Rigging
- [ ] Every bone named with the correct family prefix
- [ ] `SKEL_*` hierarchy as in the reduced §2.2 subset shipped by the addon
  (not a complete real-character skeleton — §2.2)
- [ ] `IK_*` and `PH_*` bones present
- [ ] Four influences maximum, weights normalised
- [ ] Joints pinned, root not influencing the head
- [ ] Left/right weights mirrored

### Face
- [ ] One morph target per `FACIAL_*` name
- [ ] Morphs on the correct side (`_L_` / `_R_`)
- [ ] Face mesh on its own draw call

### Textures
- [ ] One atlas per material group, 4-px gutter
- [ ] Correct suffixes: `_n`, `_s`, `_dpal`
- [ ] Mip chain generated, no bleeding
- [ ] Normal maps linear, albedo sRGB

### Animation
- [ ] Clip names `a_<family>_<variant>`
- [ ] 30 Hz
- [ ] No stray translation keys on rotation-only joints
- [ ] First and last keyframes match on loops
- [ ] Action range tight

### Export
- [ ] `mesh.prepare` run after the last weighting change
- [ ] `mesh.bounds` recomputed after the last geometry change
- [ ] `export.glb` and `export.rage_descriptor` both written
- [ ] Engine loads the glTF and the skeleton binds

---

## 13. Troubleshooting

| Symptom | Cause | Fix |
| --- | --- | --- |
| `Operator bpy.ops.object.mode_set.poll() Context missing active object` | the command ran on the socket thread | commands are marshalled onto Blender's main thread; if you call `bpy` yourself, do it from a timer or the main thread |
| `AttributeError: 'Context' object has no attribute 'active_object'` | an operator needs a window | use the built-in `export.glb`; it does not depend on the window |
| Character's limbs shear | weights not normalised, or more than four influences | `mesh.prepare`, then re-weight by hand |
| Character swims through the floor | root at Z = 0 instead of the foot plane | move the rig so the soles are at Z = 0.98 |
| Animation plays too fast / too slow | scene frame rate ≠ 30 | resample the clip to 30 Hz |
| Texture bleeds at mip levels | no gutter | 4-px gutter, box-filtered mips |
| Pop-in at a LOD boundary | LOD distance ramp not tuned, or the LOD is re-authored by decimation | author the LODs by hand for characters |
| `could not enter edit mode` | a stale active object after a scene reset | `scene.reset` then rebuild the rig in the same command sequence |

---

## 14. Related documents

* [`RAGE_FORMAT_NOTES.md`](RAGE_FORMAT_NOTES.md) — the reverse-engineering
  observations the conventions come from.
* `crates/asset/src/rage.rs` — the engine-side RAGE reader.
* `tests/rage_real_assets.rs` — automated cross-checks against real GTA 5
  resources and an independent XML dump.
* `tools/blender_mcp/blender_addon/ferge_gta_pipeline.py` — the Blender addon.
* `tools/blender_mcp/server.py` — the MCP server.
* `tools/blender_mcp/smoke_test.py` — the end-to-end smoke test.
