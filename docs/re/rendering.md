# GTA5 rendering pipeline — complement to `docs/RAGE_BINARY_NOTES.md` §6.2

Scope: deferred G-buffer / deferred lighting organization, shadow cascades,
TAA/MSAA resolve, post-FX chain, and the Scaleform UI boundary in the
user-owned `GTA5.exe` (SHA-256
`bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69`, PE32+
x86-64, 54,386,152 bytes — identity as in `RAGE_BINARY_NOTES.md` §1).

**Evidence level of this pass: string-level only.** REA tools are registered
and the target/session check succeeded (see §1), but every provider-backed
operation attempted in this pass timed out, so no procedure/xref clusters
were obtained. Counts below are therefore *string-inventory* and
*address-cluster* counts, not procedure-cluster counts. Observations,
inferences and unknowns are kept separate throughout. Only short
identifiers are quoted; no code, long strings, keys or assets are reproduced.

---

## 1. Sources and REA attempt log

| Source | Evidence / fact |
| --- | --- |
| REA overview (pre-existing) | `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106` — 13 segments, 93,768 procedures, 19,816 strings |
| REA string inventory (pre-existing) | `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1` — 19,816 entries, 18,766 unique values, defined-data coverage |
| Local snapshot (present, untouched) | `.rea-analysis/gta5.snapshot`, 2,194,630 bytes |
| Local classified inventory | `.rea-analysis/classified.txt` (`### render` family: 516 matches, 432 unique by that classifier) |
| REA `binary_session` (this pass) | **Succeeded**: target already open, same SHA-256, Ghidra 12.1.4 binding. Not reopened or closed (shared session). |
| REA `trace_feature("gbufferTexture0Global")` | `provider_timeout`, 330,000 ms, no Evidence ID produced |
| REA `search_strings` literal `"gbufferTexture0Global"` | `provider_timeout`, 330,000 ms, no Evidence ID produced |
| REA `xrefs({address:"0x141a87ea8"})` (address of the above string in the local inventory), attempted twice | `provider_timeout`, 330,000 ms each time, no Evidence ID produced |

Counting method for §2–§3: substring/regex search over the 18,766 unique
values of the string inventory above, recomputed locally in this pass.
"Hits" = matching entries including duplicates; "unique" = distinct values.
Different counters (e.g. the classifier in `classified.txt`, §6.1 of the
parent notes) group differently, so counts are only comparable within the
stated method.

All anchor strings below live in `.rdata`
(`0x141a18000`–`0x141d89a00`), mostly in one window
`0x141a87d78`–`0x141a8f768`. **[O]**

---

## 2. Observations — quantified families

| Family (search) | Hits | Unique | Notes |
| --- | ---: | ---: | --- |
| `gbuffer` | 13 | 13 | Texture0–3 + Depth + Stencil, each also as `…Global`; plus plain `gbufferTextureSSAODepth` |
| `deferred` (any) | 46 | 46 | See §3.1 breakdown |
| `deferredLight` | 8 | 8 | Texture{,1,2,0P,1P}, Params, ScreenSize, VolumeParams |
| `deferredLOD` | 6 | 6 | LOD0/1/2 × `_draw`, `_drawshadow` |
| `^DL_` | 28 | 28 | contiguous table, §3.5 |
| `Bloom`/`bloom` | 23 | 23 | 9 `Bloom Buffer…` render targets, §3.4 |
| `PostFx` | 10 | 10 | Texture0–3, V0/V1, HH, MotionBlur, Bokeh, FilmEffect |
| `PostFX` | 4 | 4 | `PostFX`, `AnimatedPostFX`, 2× AdaptiveDof params |
| `^postfx_` | 58 | 58 | tuning keys, §3.4 |
| `TXAA` | 6 | 5 | §3.3 |
| `[Cc]ascade` | 24 | 23 | incl. 7 `cascadeshadows…` |
| `cascadeshadows` | 7 | 7 | plain + `processing/rendering` × {plain, MS, MS0} |
| `ShadowLib` | 22 | 11 | 10 `NV_ShadowLib_*` import symbols + the DLL name |
| `GFSDK` | 4 | 2 | `GFSDK_ShadowLib.win64.dll`, `GFSDK_TXAA_AlphaResolve.win64.dll` (2 hits each) |
| `gCSM` | 12 | 12 | CSM shader variables, §3.2 |
| `shadowprocessing` | 11 | 11 | soft-shadow blur chain, §3.2 |
| `SHADOW_MAP` | 9 | 9 | CSM render-target names, §3.2 |
| `MSAA` | 18 | 18 | incl. generic `RenderTexMSAA*` targets |
| `SSAO` | 34 | 34 | subchain in §3.1 |
| DOF-ish (`DOF`/`Dof`) | 78 | 70 | includes false positives (`CAR_RADOFF`, `MO_RADOFF`) and script/editor keys; pipeline subset in §3.4 |
| motion blur | 15 | 15 | §3.4 |
| `GFx` substring | 100 | 100 | whole Scaleform inventory; §3.6 |
| `GFxMovieRoot` | 18 | 18 | method-name strings, §3.6 |
| `(UI\|Headshot) Deferred` | 15 | 15 | 9 UI + 6 Headshot render targets, §3.6 |

### 2.1 Address clustering (replaces, for now, procedure clustering)

- **Shader-variable block** `0x141a87d78`–`0x141a87f40`: `deferredLightTexture1/2`,
  `deferredLightParams`, `deferredLightTexture`, `deferredProjectionParams`,
  `deferredLightScreenSize`, `deferredPerspectiveShearParams0/1/2`,
  `deferredLightVolumeParams`, then `gbufferTexture0Global`…`3Global`,
  `gbufferTextureDepthGlobal`, `gbufferStencilTextureGlobal`, at a mostly
  even 0x18-byte stride. **[O]**
- **`DL_` block** `0x141a8d880`–`0x141a8daa8` (552 bytes, 28 names). **[O]**
- **UI deferred block** `0x141a8d298`–`0x141a8d390`, immediately below the
  `DL_` block. **[O]**
- **Bloom block** `0x141a89780`–`0x141a89840` (the 9 `Bloom Buffer…` names). **[O]**
- **Cascade/shadow block** `0x141a8ec80`–`0x141a8f768`: `ShadowRender*`,
  `gCSM*`, `shadowprocessing_*`, `cascadeshadows_*`, NV/AMD shadow targets. **[O]**
- `Set Cascade Shadow Bounds` (+ `… Properties`) sits at `0x141a2a678` —
  far from the shadow block, in a different `.rdata` neighbourhood. **[O]**

Inference (low-moderate confidence): even-stride, thematically grouped
`.rdata` runs like these are registration tables (render-target / shader
variable / phase-name tables), not coincidence. Their *order* is not proven
to be execution order.

---

## 3. Observations — pass organization by subsystem

### 3.1 Deferred G-buffer, SSAO, lighting, volume

- G-buffer targets named: `gbufferTexture0..3`, `gbufferTextureDepth`,
  `gbufferStencilTexture` — each also registered as a `…Global` shader
  variable — plus `gbufferTextureSSAODepth`. **[O]**
- G-buffer *writers* named by LOD: `deferredLOD0_draw`, `deferredLOD1_draw`,
  `deferredLOD2_draw` and shadow variants `…_drawshadow` (6 names). Related
  technique names: `deferredalphaclip`, `deferredsubsamplealpha`,
  `deferredsubsamplealphaclip`, `deferredsubsamplewritealpha`,
  `deferredcutscene`, `deferred_furgrasstriCombo`, `imposterdeferred`. **[O]**
- Lighting targets/params: `deferred_lighting`, `deferred_ambient`, and
  MSAA-suffixed variants `deferred_lightingMS`, `deferred_lightingMS0`,
  `deferred_ambientMS` (7 MS-suffixed names across lighting/ambient/cascade
  in total); outputs `deferredLightTexture`, `deferredLightTexture1`,
  `deferredLightTexture2`, `deferredLightTexture0P`, `deferredLightTexture1P`. **[O]**
- Lighting inputs: `deferredLightParams`, `deferredProjectionParams`,
  `deferredLightScreenSize`, three `deferredPerspectiveShearParams0..2`. **[O]**
- Volumetric/shaft sub-pass: `deferred_volume` plus 10 `deferredVolume*`
  params (position, direction, tangents with shaft radius/length, colour,
  shaft planes/gradient/gradient-colour-inverse/composite matrix,
  depth buffer). **[O]**
- SSAO subchain (34 names): a G-buffer depth downscale
  (`SSAO Down scale from G-buffer`), QS and CP process variants, blur X/Y,
  upscale, per-LOD position/normal/AO textures, continuity mask (+dilated),
  `SSAO History`, `SSAO Temporal Copy`, depth downsample; settings files
  named `QS_SSAOSettings`, `MR_SSAOSettings`, `CPQSMix_SSAOSettings`. **[O]**

### 3.2 Shadows: cascades, soft blur, local lights, vendor split

- Cascade pass names: `cascadeshadows`, `cascadeshadows_processing`,
  `cascadeshadows_rendering`, each also with `MS` and `MS0` suffixes (7). **[O]**
- Render variants: `ShadowRender`, `ShadowRenderFirstThreeCascades`,
  `ShadowRenderLastCascade`, and `NoSoft` versions of all three, plus
  `ShadowRenderCloudShadows` (7). **[O]**
- CSM targets: `SHADOW_MAP_CSM_DEPTH`, `…_DEPTH_ReadOnly`,
  `SHADOW_MAP_CSM_MINI`, `SHADOW_MAP_CSM_MINI 2`,
  `SHADOW_MAP_CSM_SOFT_SHADOW_INTERMEDIATE1` (+`_RESOLVED`),
  `SHADOW_MAP_CSM_SOFT_SHADOW_EARLY_OUT1/2`, `SHADOW_MAP_PARTICLES` (9). **[O]**
- CSM shader vars (12): shadow texture (+VS variant), params, depth bias,
  depth slope bias, resolution, dither/smooth-step/cloud/particle-shadow
  textures, shared and deferred var sets. **[O]**
- Soft-shadow processing chain (11 `shadowprocessing*`): base blur, two
  `Optimised` variants, particle-combine variants, `EarlyOut` family
  (create early-out 1/2, early-out, early-out-with-particle-combine,
  show-early-out), `ResolveDepth`. **[O]**
- Configuration keys observed: `dir_shadow_num_cascades`,
  `dir_shadow_distance_multiplier`, `dir_shadow_softness`,
  `dir_shadow_cascade0_scale`; settings-style keys `Shadow_SplitZStart/End`,
  `Shadow_Distance`, `Shadow_LongShadows`, `Shadow_SoftShadows`,
  `Shadow_ParticleShadows`, `Shadow_aircraftExpWeight`,
  `Shadow_DisableScreenSizeCheck`, `shadow_distance_mult`, plus
  `activeShadowCascades` / `numActiveShadowCascades`. Editor-style command
  `Set Cascade Shadow Bounds` (+ `Properties`). **[O]**
- Local lights: format-style names `POINT_SHADOW_%s_%d`, `SPOT_SHADOW_%s_%d`,
  `gLocalLightShadowSpot%d`, `gLocalLightShadowCM%d` (cube-map),
  `gLocalLightShadowData`; targets `RenderPointMap`, `RenderPointMapINT`,
  `RenderCubeMap`, `RenderTexArray`; technique `tiled_shadow`. **[O]**
- Paraboloid path: phase `DL_PARABOLOID_SHADOWS`, target
  `Paraboloid Shadows`. **[O]**
- Vendor split: NVIDIA — DLL `GFSDK_ShadowLib.win64.dll` with 10 imported
  `NV_ShadowLib_*` symbols (open/init against a D3D11 device+context per the
  mangled signatures, add/clear/remove/modulate/finalize/render buffer,
  version query, two dev-mode debug toggles); targets `NV Shadow Reveal`,
  `NV Render Buffer`, `NV Dev Mode Cascade Shader`, `NV Dev Mode depth`.
  AMD — targets `AMD Shadow Reveal`, `AMD Shadow Render`, `AMD Shadow Copy`
  and AMD reveal/stencil shader-state names in the classified inventory. **[O]**

### 3.3 MSAA and TXAA resolve

- MSAA targets/variants: `RenderTexMSAA`, `RenderTexMSAAINT`,
  `RenderTexMSAAParam`, reflection MSAA names, `MSAAQuality` /
  `GFX_MSAAQuality` flags, and the 7 MS-suffixed deferred/cascade names
  above; `DoF MSAA Blend`, `… (edges)`, `… (non-edges)`. **[O]**
- TXAA names (5 unique): render target `TXAAResolve`, target `NV TXAA resolve`,
  flags `TXAA_Enabled`, `GFX_SUPPORT_TXAA`, and DLL
  `GFSDK_TXAA_AlphaResolve.win64.dll`. **[O]**

### 3.4 Post-FX chain

- Ping-pong targets: `PostFxTexture0..3`, `PostFxTextureV0/V1`,
  `PostFxHHTexture`, `PostFxMotionBlurTexture`; named effects
  `PostFx_Bokeh`, `PostFx_FilmEffect`, `AnimatedPostFX` with data path
  `platform:/data/effects/animpostfx`. **[O]**
- Bloom: bright-pass/luminance inputs (`BloomParams`, `BloomTexelSize`,
  `BloomTexture`, `BloomTextureG`, `bloomLum`, vendor `nv_bloomLum`;
  threshold keys `bloom.threshold.min/power` and exposure-diff min/max,
  `postfx_bright_pass_thresh{,_width}`); mip target chain of 9:
  `Bloom Buffer`, `Bloom Buffer Unfiltered`, `Bloom Buffer Half 1`,
  `Bloom Buffer Quarter 0/1`, `Bloom Buffer Eighth 0/1`,
  `Bloom Buffer Sixteenth 0/1`; three radial weights
  `bloom.blurblendmult.large/med/small`; master `postfx_intensity_bloom`. **[O]**
  Note the asymmetry: a `Half 1` exists but no `Half 0` string was found. **[O]**
- DOF: separable compute (`DOF Compute - H/V`), circle-of-confusion spread
  H/V, `DOF_Diffusion`, `DOFOutputTexture`, `DOFTargetSize`, `DOFBlendParams`;
  adaptive family: `AdaptiveDOF{ParamsBuffer,Texture,TextureDepth,ExposureTexture}`,
  `AdaptiveDofParams0..3`, focus-distance damping params 1/2, depth
  downsample params, `PostFXAdaptiveDofEnvBlurParams`,
  `PostFXAdaptiveDofCustomPlanesParams`, `fourPlaneDof`. **[O]**
- Motion blur: `DirectionalMotionBlurParams` + `…IterParams`,
  `PostFxMotionBlurTexture`, first-person set (`fpvMotionBlurVelocity/Size/Weights`,
  `fpv.motionblur.weight0..3`, `fpv.motionblur.max.velocity`), tuning
  `postfx_motionblurlength`, `defaultmotionblur.enabled/strength`. **[O]**
- Lens distortion appears twice as phases: `DL_LENSDISTORTION` and
  `DL_RENDERPHASE_LENSDISTORTION`. **[O]**
- Final grade tuning (58 `postfx_*` keys, all unique): exposure
  (value/min/max); filmic tonemap — 18 keys = coefficients a–f, exposure,
  override flag and `w`, each in dark and bright variants; colour correct
  (rgb + cutoff); colour shift (rgb + cutoff); desaturation; noise (+size);
  vignetting (intensity/radius/contrast/rgb); three-stop gradient overlay
  (top/middle/bottom rgb + three midpoints); scanlines
  (intensity, frequency 0/1, speed); bright-pass threshold (2); bloom
  intensity; motion-blur length. **[O]**

### 3.5 Frame organization: the `DL_` phase table

28 phase names in one contiguous table (address order shown; this is
**table order, not proven execution order**): `DL_LIGHTING`, `DL_RADAR`,
`DL_PRE_RENDER_VP`, `DL_TIMEBARS`, `DL_SCRIPT`, `DL_TREE`, `DL_DRAWSCENE`,
`DL_WATER_SURFACE`, `DL_WATER_REFLECTION`, `DL_REFLECTION_MAP`,
`DL_SEETHROUGH_MAP`, `DL_PARABOLOID_SHADOWS`, `DL_CASCADE_SHADOWS`,
`DL_PHONE`, `DL_FRONTEND`, `DL_PREAMBLE`, `DL_HEIGHT_MAP`, `DL_CLOUD_GEN`,
`DL_PED_DAMAGE_GEN`, `DL_PLAYER_SETTINGS`, `DL_RAIN_UPDATE`,
`DL_RAIN_COLLISION_MAP`, `DL_MIRROR_REFLECTION`, `DL_DEBUG`,
`DL_LENSDISTORTION`, `DL_RENDERPHASE_LENSDISTORTION`, `DL_BEGIN_DRAW`,
`DL_END_DRAW`. **[O]**

### 3.6 Scaleform UI boundary

- Movie control surface: 18 `GFxMovieRoot::…` method strings —
  `Advance`, `AdvanceFrame`, `Display`, `DoActions`, `Invoke`,
  `InvokeArgs`, `InvokeAlias`, `InvokeAliasArgs`, `GetVariable`,
  `GetVariableArray{,Size}`, `SetVariable`, `SetVariableArray{,Size}`,
  `ProcessInput`, `ProcessKeyboard`, `ProcessMouse`, `GetTopMostEntity`;
  plus `GFxMovieView::Invoke{,Args}` (2). **[O]**
- UI has its **own deferred-style target set** (9): `UI Deferred Buffer 0..3`,
  `UI Deferred Light Buffer` (+Copy), `UI Deferred Composite Buffer`,
  `UI Deferred Composite Lum Buffer` (+Copy). **[O]**
- A separate capture path mirrors part of it (6): `Headshot Deferred Buffer 0..3`,
  `Headshot Deferred Light Buffer`, `Headshot Deferred Composite Buffer`. **[O]**
- Supporting names: `scaleform_shaders`, `ScaleformStore`,
  `common:/data/ScaleformPreallocation.xml`, a cutscene-overlay owner
  prefix, and `GFxValue`-family strings (28 identifiers starting `GFxValue`
  in this counting method). **[O]**

---

## 4. Inferences (labelled, not observed)

1. **Deferred core.** Four colour G-buffer targets (0–3) plus separate
   depth and stencil, written by three LOD-tier draw variants with matching
   shadow-depth variants, then lit by a deferred lighting (+ambient) pass
   producing `deferredLightTexture*` outputs. **[I]**
2. **SSAO is a G-buffer-fed pre-pass** with temporal history (`SSAO History`,
   `SSAO Temporal Copy` imply frame-to-frame reuse) and two algorithm
   variants (QS/CP) over shared settings. **[I]**
3. **Volumetric light shafts** are a distinct deferred volume pass consuming
   the depth buffer (shaft planes/gradient/composite matrix params). **[I]**
4. **Cascade count is a variable, not a constant:** three independent
   signals — the `dir_shadow_num_cascades` key, `numActiveShadowCascades`,
   and the `FirstThreeCascades`+`LastCascade` split (suggesting a 4-cascade
   configuration for that variant). Default value is **not** in the strings. **[I]**
5. **Soft shadows are a multi-pass blur with early-out optimisation**
   (intermediate, resolved and early-out targets; `ShowEarlyOut` debug view),
   with particle shadows merged into the CSM result. **[I]**
6. **Three shadow families coexist:** directional CSM (with NV ShadowLib or
   AMD reveal/render/copy alternatives), local point/spot maps (point/cube/
   array targets, per-light indexed names, plus a tiled variant), and
   paraboloid shadows for point lights. **[I]**
7. **AA is mode-based, with a vendor resolve step:** MSAA-suffixed buffer
   variants duplicate lighting/ambient/cascade processing work;
   `TXAAResolve` + the GFSDK *AlphaResolve* helper suggest TXAA is applied
   as an optional resolve (handling alpha-tested edges the helper exists
   for), gated by `TXAA_Enabled`/`GFX_SUPPORT_TXAA`. Whether MSAA and TXAA
   are mutually exclusive modes or sequential steps is not established. **[I]**
8. **Post chain order (partial):** bright-pass → bloom mip down/up chain
   (9 targets, 3 radial composite weights) → DOF (separable compute + COC
   spread + diffusion, adaptive focus) → motion blur (directional, iterative
   params) → lens distortion (named as its own phase) → filmic tonemap
   grade (58 tuning keys). Exact ordering of DOF vs motion blur vs bloom is
   **not** proven by strings. **[I]**
9. **UI is not a plain 2D overlay:** it owns a 4-buffer deferred set mirroring
   the G-buffer count, a light buffer and a composite+luminance pair — i.e.
   UI movies are rendered/composited through deferred-style targets before
   entering the main composite. The engine↔movie contract is the
   `GFxMovieRoot/View` surface (variable get/set, invoke, input forwarding,
   display/advance). Compositing order vs. scene/PostFX is unknown. **[I]**
10. **`DL_` names are frame phases** (bookended by `BEGIN_DRAW`/`END_DRAW`),
    mixing scene passes (water, reflections, cascade/paraboloid shadows),
    generators (cloud, ped damage, height map, rain), and UI-adjacent draws
    (`FRONTEND`, `PHONE`, `RADAR`, `TIMEBARS`). **[I]**

## 5. What this does not establish / unknowns

- **Procedure clusters per pass** — the main open item. Needs REA
  `trace_feature`/`xrefs` per anchor once the Ghidra provider stops timing
  out (4 attempts, 330 s each, this pass). No procedure counts are claimed.
- Execution order of the 28 `DL_` phases; whether table order = run order;
  what `DL_` abbreviates.
- G-buffer target formats/channel packing, resolutions, and whether
  `…Global` vs plain names are aliases or distinct registrations
  (both exist for all six targets). **[O that both exist; I that they alias]**
- Default cascade count, split distances (`Shadow_SplitZStart/End` values),
  and cascade0 scale — tuning *values*, not present in a string inventory.
- Meaning of `PostFxTextureV0/V1` (`V` = velocity is a guess), `PostFxHHTexture`,
  the `0P/1P` light-texture suffixes, and the three perspective-shear params
  (stereo, portal and off-centre uses are all unproven).
- Why bloom has `Half 1` but no `Half 0` string (ping-pong naming would
  predict both).
- NV vs AMD shadow-path selection criteria; whether both helpers are
  present for vendor/camera reasons or debug views.
- Whether `Headshot` targets serve photos/headshots, replay, or pause-menu
  capture; purpose not established by the name alone.
- Relation of `DL_FRONTEND/PHONE/RADAR` phases to Scaleform
  `Display`/`Advance` calls and to the UI deferred buffers.

## 6. Relation to §6.2 of the parent notes

- **Confirmed and quantified:** 13 gbuffer names, deferred light/projection
  params, `deferredLOD0..2` + drawshadow, PostFx textures, the bloom mip
  chain (now exact: 9 targets including `Unfiltered`), cascade-shadow
  configuration command, MSAA + `TXAAResolve`, both GFSDK DLLs.
- **Added:** the 28-name `DL_` phase table; SSAO subchain (34 names);
  volumetric `deferredVolume*` pass (10 params); soft-shadow blur/early-out
  chain (11 names, 9 CSM targets, 12 `gCSM` vars); local point/spot and
  paraboloid shadows; MSAA-suffixed pass duplication (7 names); the full
  58-key `postfx_*` grade surface incl. 18 filmic-tonemap keys; vendor
  NV-vs-AMD shadow target split; and the UI/Headshot deferred target sets
  (9 + 6) with the 18-method `GFxMovieRoot` surface.
- **Unchanged:** §6.2's caution stands — strings prove the names exist in
  this image, not that any given path executes. Live-process facts
  (D3D11 loaded, GFSDK modules loaded) remain §8.1 of the parent notes.
