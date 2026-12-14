# RAGE Binary Architecture Notes

Clean-room observations extracted from the user-owned `GTA5.exe` with REA
(Ghidra 12.1.4, headless). This document records **non-copyrightable physical
and architectural facts only**: image layout, counts, imported middleware
identities and subsystem boundaries. No code, strings or assets from the
binary are copied into the engine.

## 1. Target Identity

| Property | Value |
| --- | --- |
| Path | `D:\Games\Grand Theft Auto V\GTA5.exe` |
| Size | 54,386,152 bytes (54.4 MB) |
| SHA-256 | `bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69` |
| Format | PE32+ (x86-64) |
| Analysis provider | Ghidra 12.1.4, official headless script |
| REA overview Evidence | `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106` |
| Snapshot | `.rea-analysis/gta5.snapshot` (local, gitignored) |

The SHA-256 is the identity anchor: every later observation is only valid for
this exact image.

## Runtime observations

On 2026-12-14 the image backing the running GTA V process matched the
SHA-256 above. Windows reported file version `1.0.3411.0`. The
[REA](https://github.com/morluto/rea) 6.4.0 PE resource parser examined
55 directory entries and reported 26 resources, with complete coverage of
that directory. Evidence ID
`ev_6caaf8bdd0b880718b84c9d561c188c77ac7ef38efe24e95c4a3e3fd13e5e3bb`.
These counts describe the PE resource directory. They say nothing about the
number of loaded world assets or the internal renderer.

To repeat the observation, run
[`tools/measure_engine_processes.ps1`](../tools/measure_engine_processes.ps1)
from PowerShell 7 with the REA CLI installed. By default it samples an
existing GTA V process. Add `-IncludeFerge` when one Ferge Prologue
process is also running. It emits JSON without capturing the screen,
starting either application or sending input. Divide byte counts by
1,048,576 for MiB and subtract the first CPU reading from the last for
the CPU time in milliseconds.

Windows supplied 11 samples per process, roughly one second apart, on the
same machine. Ranges are sample minima and maxima. CPU time is the change
in cumulative user and kernel time across all threads. The table is the
earlier two-process record and is kept as recorded; the next subsection
re-samples the GTA V side only.

| Process and workload | Interval | Working set (MiB) | Private bytes (MiB) | CPU seconds | Threads |
|---|---:|---:|---:|---:|---:|
| Ferge Prologue, debug build, procedural level, scripted smoke test, audio off | 10.127 s | 594.7–598.7 | 794.1–798.1 | 12.625 | 13 |
| GTA V, running in the background | 10.116 s | 2358.3 | 8325.3 | 1.8125 | 95 |

These samples predate the Blender exporter fix. The Prologue log recorded a
procedural fallback with 18,202 triangles. After repairing the GLB headers,
the separate render test loaded eight Blender batches with 19,106 triangles.
Do not attribute the sampled memory to that later run.

GTA V's scene, graphics settings and frame cadence were uncontrolled. An
earlier background-only window even recorded a different working set of
2063.1 MiB. The two workloads cannot establish relative performance, frame
rate, engine overhead, or equivalent functionality. The table includes
whole processes, including runtime and driver allocations.

### Refresh sample, 2026-12-14 13:00 local (UTC+04:00)

A second read-only pass ran
[`tools/measure_engine_processes.ps1`](../tools/measure_engine_processes.ps1)
with its default sampling (11 samples, 1 s apart) against the already-running
game, plus one `Get-Process` counter read for start time and virtual size. It
ran under Windows PowerShell 5.1.26100 (the paragraph above names PowerShell 7,
which is what the script was written for; the output schema is the same). The
raw JSON is kept locally at `.rea-analysis/w17_process_samples_2026-12-14.json`
(gitignored). The
sampler reads Windows process counters and runs `rea inspect-pe-resources`
against the installed image file; it does not attach to the process, capture
the screen, start either application or send input. The probe
[`tools/gta_live_probe.ps1`](../tools/gta_live_probe.ps1) was used with its
`status` action only, which reads pid, window handle, rect, CPU and working
set and exits before the `ShowWindow`/`SetForegroundWindow` path. Its
`capture` and `key` actions bring the window to the foreground and, for `key`,
inject keystrokes, so neither was run. At HEAD `547f6d4` that is now enforced
rather than merely avoided: both actions are refused unless `-AllowInteractive`
is passed ([`tools/gta_live_probe.ps1`](../tools/gta_live_probe.ps1):48-63, with
the observation-only rule stated in its header at lines 1-18), while `status`
keeps the same read-only path (lines 103-106).

| Property | Observed |
| --- | --- |
| Process | `GTA5`, PID 18808, session 1, priority Normal |
| Image path / version | `D:\Games\Grand Theft Auto V\GTA5.exe`, file version `1.0.3411.0` |
| Image SHA-256 | `bcb728…a31f69` — identical to section 1 |
| PE resources (REA) | 55 directory entries, 26 resources, coverage complete, Evidence `ev_6caaf8bd…e3bb` — the same Evidence ID as the earlier pass |
| Window | title `Grand Theft Auto V`, 1920x1081 at (0,0), visible |
| Session start / uptime | 12:25:58 local; 34 min at sample time |
| Working set | 2359.7 MiB in all 11 samples (peak 2359.8 MiB) |
| Private bytes | 8325.5 MiB in all 11 samples |
| Virtual size | 12824.6 MiB (peak 12832 MiB) |
| Handles / threads | 2691 / 97, constant in all 11 samples |
| CPU time over the window | 627.69 s → 629.64 s, i.e. 1.953 s across all threads in 10.124 s wall |

Host: Intel Core i7-9700K (8 cores / 8 logical), 31.9 GB RAM, Windows 11 Pro
build 26300 — the same host as `docs/reviews/benchmark-run-2026-12-11.md`.

What this sample does not establish:

- **It was not an active-frame sample.** 1.953 s of CPU across all threads in
  10.124 s of wall time is about 0.19 of one core on average, so the window
  was largely idle. Process counters in this state say nothing about a
  rendering or simulation frame, and nothing here is a frame rate.
- **The Ferge row was not re-measured.** No `ferge-prologue` process was
  running, and starting one would take the foreground window and CPU time
  away from the observed game, so no Ferge benchmark run was launched during
  this sample. The most recent recorded Ferge run remains
  `docs/reviews/benchmark-run-2026-12-11.md` (HEAD `2209574`, a different tree
  from the current HEAD), not a measurement of the current tree.
- **The other limits above still apply.** Scene, graphics settings and frame
  cadence were uncontrolled, the installed mod stack is part of the measured
  process and not part of RAGE, and per-operation internal throughput of the
  game is not observable from process counters.

### Baseline re-verification and second sample, 2026-12-14 18:27-18:30 local

The recorded identity still describes this machine. Re-running the sanctioned
sampler (31 samples, 1 s apart; its JSON was written at 18:29:48) and
`gta_live_probe.ps1 status` (18:27:17) returned the same image digest
`bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69`,
file version `1.0.3411.0`, 55 PE directory entries / 26 resources and Evidence
`ev_6caaf8bdd0b880718b84c9d561c188c77ac7ef38efe24e95c4a3e3fd13e5e3bb`. Nothing in
section 1 is restated as new; only the counters below changed. Raw JSON:
`.rea-analysis/w18_laneE1_gta5_2026-12-14_second.json` (gitignored). The sampler
does not stamp its own start time, so the sampling window is bounded by the
18:27:17 status read and the 18:29:48 file write rather than asserted as an
exact start.

The same process (PID 18808, started 12:25:58) is in a different window state
than at 13:00, and that is the interesting part:

| Observed | 13:00, window visible 1920x1081 | 18:27-18:30, window minimized `-32000,-32000` 160x28 |
|---|---:|---:|
| Working set (MiB) | 2359.7 | 74.3-74.4 |
| Private bytes (MiB) | 8325.5 | 8326.0-8326.1 |
| Virtual size (MiB) | 12824.6 | 12827.6 |
| Threads | 97 | 99-101 |
| Handles | 2691 | 2642 |
| CPU over the sampling window | 1.953 s / 10.124 s | 7.156 s / 30.239 s |
| CPU duty (core-equivalents) | 0.193 | 0.237 |
| Cumulative CPU at sample | 629.64 s | 4572.16 s |

Observed consequence for the earlier table: working set is trim-sensitive.
Identical PID, start time and image, 32x apart, while private commit moved by
0.6 MiB. The two rows of the earlier table therefore must not be read as a
memory-footprint comparison of the two engines; in both states *private bytes*
is the stable quantity and working set is not. Separately, minimizing the
window did not lower the observed CPU duty in these windows (0.193 -> 0.237 of
one core); the cause is not established here. Derived only from the two counter
reads: between the 13:00 sample and the 18:27 status read (19,630 s of wall
time) cumulative CPU advanced by 3913 s, about 0.199 core-equivalents on
average.

Engine-side shape in the same session (Ferge, not RAGE):

- No `ferge-prologue` process was running, and the GUI Prologue was not
  launched: it would take the desktop foreground away from the observed game.
- The only engine artifact obtainable without a build was
  `target/release/benchmark.exe`, mtime 2026-12-12 00:11 local. A rebuild from
  HEAD `547f6d4` was attempted in this session and failed with `E0425`/`E0063`
  in `crates/render/src/deferred.rs`, a file that was modified in the worktree at
  that moment (other work in progress), so that failure is an artefact of an
  in-flight edit and not a property of HEAD. The available binary's source
  state is **not established**, so **no timing number from it is quoted here —
  only process shape**:

| Suite (binary above) | Samples @ interval | Wall | Threads | Working set (MiB) | Private (MiB) | Handles |
|---|---|---:|---:|---:|---:|---:|
| `audio` | 80 @ 25 ms | 2806 ms | 1 -> 2 | 8.2 -> 10.8 | 2.2 -> 4.4 | 144 -> 156 |
| `navigation` | 49 @ 25 ms | 1593 ms | 1 -> 2 | 2.2 -> 15.9 | 0.4 -> 9.5 | 40 -> 158 |

- Control: GTA V counters read immediately before and after those two runs were
  unchanged (working set 74.4 MiB, private 8326.1 MiB, 101 threads, cumulative
  CPU +0.08 s), so the engine runs did not perturb the observed process.
- Not established: this is a headless single-suite microbenchmark process, not
  the Prologue. The Prologue's own thread and memory shape was not re-measured,
  and no rate is inferred from these numbers.

First-minute file activity, writes only: the process started at 12:25:58, and a
top-level metadata listing of the install directory (names, sizes and
timestamps only; no file content opened, nothing written) shows six files
written inside the first 80 s:

| File | Bytes | Written |
|---|---:|---|
| `ReShade.log` | 0 | 12:26:01 |
| `menyooLog.txt` | 0 | 12:26:01 |
| `openCameraV.log` | 68 | 12:26:02 |
| `OpenIV.log` | 0 | 12:26:02 |
| `asiloader.log` | 1022 | 12:26:02 |
| `ScriptHookV.log` | 4413 | 12:27:18 |

These are the mod-stack logs of section 8.2, not game archives; no `.rpf` in
that listing was written. The first minute's *reads* are not recoverable:
NTFS last-access updates are disabled on this volume
(`fsutil behavior query disablelastaccess` -> `DisableLastAccess = 1`), so the
metadata records writes only. Top level was listed; subdirectories were not
enumerated.

Refused observations, and why:

- **Module load ordering.** No recorded module-order artifact exists in the
  repository, and a live one requires a module enumeration of the running
  process (`EnumProcessModules`), which is outside the single sanctioned
  read-only script. The 164-module count of section 8.1 therefore stays as
  recorded and unrefreshed here. Note also that any such ordering would
  describe the user mod stack as much as RAGE.
- **A frame rate or per-operation throughput for either engine.** No
  like-for-like harness exists; process counters cannot supply frame times.
- **An idle engine process to sample.** None existed, and starting the
  Prologue changes the desktop foreground.

Engine-capability cross-check — no capability claim in this document needed
correction: this document never says Ferge lacks a two-peer netplay driver, a
canonical per-cascade shadow normal offset, glTF material `extras` authoring, or
enforced v3 HELLO cookies. At HEAD `547f6d4` those exist at
`prologue/src/netplay.rs:1`, `crates/render/src/deferred.rs:805-821`
(`MIN_SHADOW_NORMAL_OFFSET`, `shadow_normal_offset`), `crates/asset/src/model.rs:283`
with `crates/asset/src/loader.rs:189`, and `crates/net/src/auth.rs:40-51` with
`crates/net/src/session.rs:83-94`. The asset-pipeline claim in section 8.4 was
re-verified at HEAD in this session:
`python prologue/tools/build_assets.py --check` -> `[check] 41 present, 0
missing`, `[check] all assets present`, exit 0, `level.json (8 static objects)`;
`--check` never writes (`prologue/tools/build_assets.py:17`).

## 2. Observed Image Layout

Thirteen segments were reported by the loader.

| # | Name | Start | End | Length |
| --- | --- | --- | --- | ---: |
| 1 | Headers | `0x140000000` | `0x140000600` | 1,536 |
| 2 | `.text` | `0x140001000` | `0x141a15200` | 27,345,408 |
| 3 | BINK | `0x141a16000` | `0x141a16c00` | 3,072 |
| 4 | BINKBSS | `0x141a17000` | `0x141a17060` | 96 |
| 5 | `.rdata` | `0x141a18000` | `0x141d89a00` | 3,611,136 |
| 6 | `.data` | `0x141d8a000` | `0x143066888` | 19,777,672 |
| 7 | `.pdata` | `0x143067000` | `0x143172400` | 1,094,656 |
| 8 | `.tls` | `0x143173000` | `0x143175c00` | 11,264 |
| 9 | BINKCONS | `0x143176000` | `0x143176200` | 512 |
| 10 | `.rsrc` | `0x143177000` | `0x1431a4e00` | 187,904 |
| 11 | `.reloc` | `0x1431a5000` | `0x143224400` | 521,216 |
| 12 | `.text` | `0x143225000` | `0x1444bc400` | 19,493,888 |
| 13 | `tdb` | `0xff00000000` | `0xff00001850` | 6,224 |

Observations:

- **Two `.text` regions**, 27.3 MB and 19.5 MB, split around data and resource
  segments. Hot game code and a second code region are separated in the address
  space, matching a large multi-module monolithic build rather than one flat
  text section.
- **`.data` is 19.8 MB**, the single largest writable segment.
- **BINK / BINKBSS / BINKCONS** are the Bink Video middleware segments
  (video playback for cutscenes, TV and loading movies).
- **`tdb`** is a loader-level block at a very high address (`0xff00000000`).
  Its name is an observation; its meaning is not established here.

## 3. Scale Metrics

| Metric | Observed |
| --- | ---: |
| Segments | 13 |
| Procedures recovered | 93,768 |
| Strings recovered | 19,816 |

The procedure count is what Ghidra recovered under the default analyzer
preset, not a claim about every function in the binary. Terminal-call
boundaries and disabled no-return repair on Windows leave known limitations,
so 93,768 is a lower-bound style observation rather than a complete inventory.

## 4. What This Establishes

- The image is a PE32+ x86-64 executable with a multi-region layout and Bink
  middleware.
- Code, read-only data, writable data, exception data, TLS, resources,
  relocations and two code regions are all present and sized as above.
- The procedure and string inventories are large enough that any subsystem
  claim must be grounded in specific Evidence IDs, not in vague "the binary
  contains it" statements.

## 5. What This Does Not Establish

- It does not identify original source files, class names or function names.
- It does not prove runtime behavior; static analysis never observed execution.
- Segment names come from the loader/headers and may group several logical
  modules.
- Counts depend on the analyzer preset and its limitations.
- The `tdb` block's purpose is unknown.

## 6. String Inventory Observations

Evidence: `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
(complete defined-data string inventory: 19,816 entries, 18,766 unique, for the
same SHA-256). A string's presence proves the bytes exist in the image; it does
**not** prove the code path runs.

### 6.1 Quantified families

| Family | Unique identifiers | Notable breakdown |
| --- | ---: | --- |
| `CPacket*` | 315 | Sound 28, Ped 22, Weapon 18, Water 16, Vehicle 13 + Veh 9, Blood 8, Fire 5, Entity 5, Object 4, Script 4, Cutscene 4, Interior 4 |
| Scaleform `GFx*` | 70 | `GFxMovieRoot` (18 methods), `GFxMovieView`, `GFxMesh`, `GFxFillStyle`, font cache, video provider |
| Referenced DLL names | 54 | See the middleware list below |
| Virtual filesystem roots | 20+ | `common:/` 122, `platform:/` 50, `commoncrc:/` 10, `update:/` 10, `audio:/` 10, `update2:/` 6, `platformcrc:/` 5, `user:/` 5, `appdata:/` 3, `replay:/` 3, `assets:/`, `gamecache:/`, `dlcpacks:/`, `language:/`, `streampeds:/` |
| DLC pack identifiers | 17 | `dlcbeach`, `dlcbusiness`, `dlchipster`, `dlcmpheist`, `dlcluxe`, `dlclowrider`, `dlcpd03`, `dlcsfx1`, ... |
| Data/config file references | 140 | `Handling.dat`, control `.meta` schemes, `pausemenu.xml`, `frontend.xml`, `gameconfig.xml`, `tunables.json`, `watertune.xml`, `pedperception.meta`, `scenarios.meta`, `fragment.xml`, `PedDamage.xml`, audio `.dat` banks |

Class-name recovery is deliberately incomplete: most RAGE identifiers are
stripped, so absence from the table is not absence from the binary.

### 6.2 Rendering

Source: `docs/re/rendering.md`; retained Evidence
`ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`
(overview) and
`ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
(string inventory). Counts below are substring/regex matches over the
inventory's 18,766 unique values, recomputed locally in that report;
address clusters are string clusters, not procedure clusters (see §6.6).

Observed strings name a **deferred pipeline**: `gbufferTexture0..3Global`,
`gbufferTextureDepthGlobal`, `gbufferStencilTextureGlobal`, `deferredLightTexture*`,
`deferredLightParams`, `deferredProjectionParams`, `deferredLOD0..2_draw` and
`..._drawshadow`, `PostFxTexture0/1`, `BloomParams`, and a mip chain (`Bloom Buffer
Half 1`, `Quarter 0/1`, `Eighth 0/1`, `Sixteenth 0/1`). Shadow cascades are
configured (`Set Cascade Shadow Bounds`), with MSAA and a `TXAAResolve` target.
Referenced graphics libraries include `D3DCOMPILER_43.dll`,
`GFSDK_ShadowLib.win64.dll`, `GFSDK_TXAA_AlphaResolve.win64.dll`, `d3d9.dll`, and
AMD driver DLLs (`atiadlxx.dll`, `atidxx64.dll`).

Quantified refinement of the above (hits / unique in the stated counting
method): `gbuffer` 13/13 (Texture0–3, Depth and Stencil each also as a
`…Global` name, plus plain `gbufferTextureSSAODepth`); `deferred` (any)
46/46; `deferredLight` 8/8; `deferredLOD` 6/6 (LOD0/1/2 × `_draw`,
`_drawshadow`); `Bloom`/`bloom` 23/23; `PostFx` 10/10 plus `PostFX` 4/4
and 58 unique `postfx_` tuning keys; `TXAA` 6 hits / 5 unique; `[Cc]ascade`
24/23 (including 7 `cascadeshadows…`); `ShadowLib` 22 hits / 11 unique
(10 `NV_ShadowLib_*` import symbols plus the DLL name); `GFSDK` 4/2;
`gCSM` 12/12; `shadowprocessing` 11/11; `SHADOW_MAP` 9/9; `MSAA` 18/18;
`SSAO` 34/34; motion-blur names 15/15. The `DOF`/`Dof` count (78 hits /
70 unique) includes false positives, so only the pipeline subset listed
below is used as rendering evidence.

Further observed organization:

- **Lighting and volume inputs/outputs.** Lighting targets include
  `deferred_lighting`, `deferred_ambient` and MSAA-suffixed variants
  (`deferred_lightingMS`, `deferred_lightingMS0`, `deferred_ambientMS`;
  7 MS-suffixed names across lighting/ambient/cascade in total), with
  outputs `deferredLightTexture`, `deferredLightTexture1/2` and
  `…Texture0P/1P`. Inputs include `deferredLightParams`,
  `deferredProjectionParams`, `deferredLightScreenSize` and three
  `deferredPerspectiveShearParams0..2`. A volumetric sub-pass is named by
  `deferred_volume` plus 10 `deferredVolume*` parameters (position,
  direction, tangents/shaft radius and length, colour, shaft
  planes/gradient/composite matrix, depth buffer).
- **SSAO subchain (34 names).** Includes a G-buffer depth downscale, QS
  and CP process variants, blur X/Y, upscale, per-LOD position/normal/AO
  textures, continuity mask (plus dilated), `SSAO History`,
  `SSAO Temporal Copy`, depth downsample, and the settings files
  `QS_SSAOSettings`, `MR_SSAOSettings`, `CPQSMix_SSAOSettings`.
- **Shadows.** Cascade pass names `cascadeshadows`,
  `cascadeshadows_processing`, `cascadeshadows_rendering`, each also with
  `MS` and `MS0` suffixes (7 names); render variants `ShadowRender`,
  `ShadowRenderFirstThreeCascades`, `ShadowRenderLastCascade`, `NoSoft`
  versions of all three, and `ShadowRenderCloudShadows` (7). Nine CSM
  targets (`SHADOW_MAP_CSM_DEPTH`, `…_ReadOnly`, `…_MINI`, `…_MINI 2`,
  soft-shadow intermediate/resolved and early-out targets,
  `SHADOW_MAP_PARTICLES`) and 12 `gCSM*` shader variables are named. The
  11-name `shadowprocessing*` chain covers base blur, two `Optimised`
  variants, particle-combine variants, an `EarlyOut` family and
  `ResolveDepth`. Configuration keys include
  `dir_shadow_num_cascades`, `dir_shadow_distance_multiplier`,
  `dir_shadow_softness`, `dir_shadow_cascade0_scale`, the
  `Shadow_SplitZStart/End`, `Shadow_Distance`, `Shadow_LongShadows`,
  `Shadow_SoftShadows` and `Shadow_ParticleShadows` keys, and
  `activeShadowCascades` / `numActiveShadowCascades`; the editor-style
  command `Set Cascade Shadow Bounds` (+ `Properties`) sits at
  `0x141a2a678`, outside the main shadow-name block. Local-light shadows
  are named by `POINT_SHADOW_%s_%d`, `SPOT_SHADOW_%s_%d`,
  `gLocalLightShadowSpot%d`, `gLocalLightShadowCM%d` (cube-map) and
  `RenderPointMap`/`RenderCubeMap`/`RenderTexArray` targets, with a
  `tiled_shadow` technique; a paraboloid path is named by phase
  `DL_PARABOLOID_SHADOWS` and target `Paraboloid Shadows`.
- **Vendor shadow split.** NVIDIA: `GFSDK_ShadowLib.win64.dll` with 10
  `NV_ShadowLib_*` symbols (the report reads the mangled signatures as
  open/init against a D3D11 device and context, plus add/clear/remove/
  modulate/finalize/render-buffer, version query and two dev-mode debug
  toggles) and targets `NV Shadow Reveal`, `NV Render Buffer`,
  `NV Dev Mode Cascade Shader`, `NV Dev Mode depth`. AMD: targets
  `AMD Shadow Reveal`, `AMD Shadow Render`, `AMD Shadow Copy` and AMD
  reveal/stencil shader-state names.
- **MSAA / TXAA.** MSAA names include `RenderTexMSAA`, `RenderTexMSAAINT`,
  `RenderTexMSAAParam`, reflection-MSAA names, `MSAAQuality` /
  `GFX_MSAAQuality` flags, DoF MSAA blend names and the MS-suffixed
  deferred/cascade names above. The 5 unique TXAA names are
  `TXAAResolve`, `NV TXAA resolve`, `TXAA_Enabled`, `GFX_SUPPORT_TXAA`
  and `GFSDK_TXAA_AlphaResolve.win64.dll`.
- **Post-FX chain.** Ping-pong targets `PostFxTexture0..3`,
  `PostFxTextureV0/V1`, `PostFxHHTexture`, `PostFxMotionBlurTexture`;
  named effects `PostFx_Bokeh`, `PostFx_FilmEffect`, `AnimatedPostFX`
  (data path `platform:/data/effects/animpostfx`). Bloom inputs include
  `BloomParams`, `BloomTexelSize`, `BloomTexture`, `BloomTextureG`,
  `bloomLum`, vendor `nv_bloomLum`, threshold/exposure keys and master
  `postfx_intensity_bloom`; the mip target chain is exactly 9:
  `Bloom Buffer`, `Bloom Buffer Unfiltered`, `Bloom Buffer Half 1`,
  `Bloom Buffer Quarter 0/1`, `Bloom Buffer Eighth 0/1`,
  `Bloom Buffer Sixteenth 0/1`, with three radial weights
  `bloom.blurblendmult.large/med/small`. Asymmetry observed: a
  `Half 1` exists but no `Half 0` string was found. DOF names include
  separable `DOF Compute - H/V`, circle-of-confusion spread, diffusion,
  `DOFOutputTexture` and an adaptive family (`AdaptiveDOF*`,
  `AdaptiveDofParams0..3`, focus-damping and depth-downsample params).
  Motion-blur names include `DirectionalMotionBlurParams` (+ iterative
  params), a first-person `fpvMotionBlur*` / `fpv.motionblur.*` set and
  tuning keys. Lens distortion appears as two phases,
  `DL_LENSDISTORTION` and `DL_RENDERPHASE_LENSDISTORTION`. The 58
  `postfx_*` keys cover exposure, filmic tonemap (18 keys: coefficients
  a–f, exposure, override flag and `w`, each in dark and bright
  variants), colour correction/shift, desaturation, noise, vignetting,
  three-stop gradient overlay, scanlines, bright-pass threshold, bloom
  intensity and motion-blur length.
- **Frame phases.** One contiguous `DL_` table at
  `0x141a8d880`–`0x141a8daa8` holds 28 names in address order:
  `DL_LIGHTING`, `DL_RADAR`, `DL_PRE_RENDER_VP`, `DL_TIMEBARS`,
  `DL_SCRIPT`, `DL_TREE`, `DL_DRAWSCENE`, `DL_WATER_SURFACE`,
  `DL_WATER_REFLECTION`, `DL_REFLECTION_MAP`, `DL_SEETHROUGH_MAP`,
  `DL_PARABOLOID_SHADOWS`, `DL_CASCADE_SHADOWS`, `DL_PHONE`,
  `DL_FRONTEND`, `DL_PREAMBLE`, `DL_HEIGHT_MAP`, `DL_CLOUD_GEN`,
  `DL_PED_DAMAGE_GEN`, `DL_PLAYER_SETTINGS`, `DL_RAIN_UPDATE`,
  `DL_RAIN_COLLISION_MAP`, `DL_MIRROR_REFLECTION`, `DL_DEBUG`,
  `DL_LENSDISTORTION`, `DL_RENDERPHASE_LENSDISTORTION`, `DL_BEGIN_DRAW`,
  `DL_END_DRAW`. **Table order is not proven execution order.**
- **Scaleform UI boundary (rendering targets).** UI owns its own
  deferred-style set (9): `UI Deferred Buffer 0..3`,
  `UI Deferred Light Buffer` (+Copy), `UI Deferred Composite Buffer`,
  `UI Deferred Composite Lum Buffer` (+Copy); a capture path mirrors
  part of it (6 `Headshot Deferred …` names). The movie control surface
  is 18 `GFxMovieRoot::…` method strings (Display, Advance,
  AdvanceFrame, DoActions, input processing, Invoke/Get/SetVariable
  families, `GetTopMostEntity`) plus `GFxMovieView::Invoke{,Args}`.
  Address clustering (shader-variable block at `0x141a87d78`–
  `0x141a87f40`, `DL_` block, UI-deferred block at
  `0x141a8d298`–`0x141a8d390`, Bloom block at `0x141a89780`–
  `0x141a89840`, cascade/shadow block at `0x141a8ec80`–`0x141a8f768`)
  is consistent with registration tables; order within them is not
  proven to be execution order.

Inference: Direct3D 11-class rendering with vendor shadow/TXAA helpers and a
Scaleform-driven UI. The exact API feature level is not proven by strings alone.
Further inferences from `docs/re/rendering.md`: a four-colour G-buffer
plus separate depth/stencil lit by a deferred lighting/ambient pass;
SSAO as a G-buffer-fed pass with temporal history and QS/CP variants;
volumetric shafts as a distinct deferred volume pass; cascade count as
a variable (the `FirstThreeCascades` + `LastCascade` split suggests a
4-cascade configuration for that variant; the default value is not in
the strings); soft shadows as a multi-pass blur with early-out and
particle merge; three coexisting shadow families (directional CSM,
local point/spot, paraboloid); AA resolve as a mode-based step with a
vendor helper (whether MSAA and TXAA are mutually exclusive modes or
sequential steps is not established); a partial post-chain order
(bright-pass → bloom → DOF → motion blur → lens distortion → grade,
exact DOF/motion-blur/bloom ordering not proven); UI rendered through
deferred-style targets before the main composite (compositing order
unknown); and the `DL_` names as frame phases bookended by
`BEGIN_DRAW`/`END_DRAW`.

Unknowns: procedure clusters per pass (none obtained; see §6.6);
execution order of the 28 `DL_` phases and what `DL_` abbreviates;
G-buffer formats/resolutions and whether `…Global` vs plain names alias;
default cascade count and split distances; meanings of
`PostFxTextureV0/V1`, `PostFxHHTexture`, the `0P/1P` suffixes and the
three perspective-shear parameters; why bloom has `Half 1` but no
`Half 0`; NV-vs-AMD path selection criteria; the purpose of the
`Headshot` targets; and the relation of `DL_FRONTEND/PHONE/RADAR` to
Scaleform calls and the UI deferred buffers.

### 6.3 Audio

Source: `docs/re/audio_ui_network.md`; retained Evidence
`ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
(string inventory) and
`ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`
(overview). Counts are substring matches over the defined-string
inventory; keyword buckets in the classified inventory overlap and are
not a partition. String-level only (see §6.6).

Observed: `audNorthAudioEngine`, `audController`, `MixGroup`, `VehicleMixGroup`,
`PedMixGroup`, plus packet names for `SoundUpdateVolume`, `Pitch`, `Doppler`,
`Position`, `LPFCutoff`, `PostSubmix`, `DynamicMixerScene`, wave-bank loading,
speech/visemes, and `BinkSetSoundSystem` / `BinkOpenDirectSound`.
Data files: `audio:/config/game.dat`, `sp_sounds.dat`, `dynamix.dat`,
`optamp.dat`, `packlist_rel.txt`. Dependencies: `DSOUND.dll`, `WINMM.dll`.

Quantified refinement:

- **Engine/controller cluster** (`0x141a680d8`–`0x141a68250`): a
  sounds-data path, `NorthAudioUpdateThread`, `audNorthAudioEngine` and
  `audController` (24 bytes after the engine name) sit adjacent, followed
  by several `*Apply`-suffixed names. `NorthAudio` substring: 3 entries.
  Thread names (4): `NorthAudioUpdateThread`, `RageAudioMixThread`,
  `RageAudioEngineThread`, `AudioThread`, plus the settings key
  `engineSettings_AudioThreadCommandBuffer`.
- **Mix groups: exactly 3 `MixGroup`-containing entries** —
  `VehicleMixGroup`, a ped-group name (its inventoried value carries a
  two-character prefix artifact; spelling beyond `PedMixGroup` should
  not be relied on), and the bare `MixGroup` in an unrelated
  neighbourhood. **Dynamic mixer: 3 entries** — the bare identifier, the
  key `metadataPaths_DynamicMixer`, and the packet name
  `CPacketDynamicMixerScene`; `DynamicMixerScene` occurs only as that
  packet name, inside a packet-name cluster.
- **Data-driven configuration.** `metadataPaths_*` (7): Categories,
  Curves, Effects, Sounds, Speech, Speech2, DynamicMixer.
  `driverSettings_*` audio keys (8): physical/virtual/physical-buffer
  voice counts, a reduced-voice variant, maximum physical stereo voices,
  granular decoder count, wave root path, wave-slots config.
  `engineSettings_*` audio keys include sounds-per-bucket, speed of
  sound and the audio-thread command buffer. The 10 `audio:/` entries
  are `config/` data files (`game.dat`, `sp_sounds.dat`, `dynamix.dat`,
  `optamp.dat`, `packlist_rel.txt` and a `dlc_gtao_*` set), plus bare
  `config/{sounds,speech,speech2}.dat` and `config/waveslots2.xml`.
- **Sound/speech packet vocabulary.** `CPacketSound*` prefix: 28
  entries. `SoundUpdate*`: 12 distinct names covering volume, pitch,
  pitch+position, pitch+volume, position, position+volume, Doppler,
  low-pass cutoff, post-submix, settings and persistent variants.
  `CPacketSoundCreate*`: 6 (base, positional, misc variants,
  persistent). Speech: 6 `CPacket*Speech*` names. Wave-bank loading:
  1 packet name plus wave-load format names (2 `WaveBank` substring
  hits). Cutscene/synch audio packets use a different prefix shape
  (4 names). Bink tie-in: `BinkSetSound*` (2 unique),
  `BinkOpenDirectSound`, and mono/stereo Bink sound constants.
- **Dependencies and bounded negatives.** `DSOUND.dll` and `WINMM.dll`
  (2 entries / 1 unique each). `XAudio` substring: **0** in the
  defined-string inventory — a bounded negative that does not contradict
  §8.1, which is live-process runtime evidence, not strings. One
  diagnostic name, `?Fake Audio Mixer`, is present as a named entity.
  Voice: `voice_chat` (3), one voice-chat worker class name, and 4
  `tox_add_audio_*` variants within the 26-entry `tox_*` family (§6.4).

Inference: a multi-bus mixer with 3D positional voices, low-pass filtering,
Doppler, speech/wave banks and a dynamic mix scene, integrated with Bink video.
Refined inferences (medium confidence unless noted): dedicated
NorthAudio update/mix/engine threads fed by queued commands rather than
inline mixing; static bus groups per emitter class (generic, Ped,
Vehicle) plus a runtime-swappable dynamic-mixer scene layer carried by
packet; the 12 `SoundUpdate*` names as replicated synchronisation of
volume/pitch/position/Doppler/low-pass/post-submix; speech as its own
streamed/wave-bank channel; Bink audio routed through Bink's own
selection calls separately from the game mixer (low–medium). The
routing graph and numeric limits are unresolved (runtime values and
packed code; see §6.6). Unknowns likewise cover packet serialisation
and mixer routing at procedure level.

### 6.4 Physics, animation, streaming, script, network

Sources: `docs/re/physics_streaming.md`, `docs/re/script_vm.md` and
`docs/re/audio_ui_network.md` (network/UI); retained Evidence
`ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
(string inventory) and
`ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`
(overview). Counts were recomputed locally over that inventory.
Neighbourhoods are `.rdata` address-adjacency (string) clusters, not
procedure clusters (see §6.6).

- **Physics**: `fwClothStore`, custom cloth, rope world-state and attach/pin
  packets, breakable glass, fragments, buoyancy and collision packets.
  Quantified refinement: `Cloth` (case-sensitive) 24 unique, including
  `fwClothStore`, `ClothStore`, `CPacketClothPieces`,
  `CPacketPedClothSound`, `customClothCollision`, `clothVertices`,
  `clothParentMatrix`, `common:/data/cloth/` and texture/material names.
  `Rope` is 67 entries / 64 unique raw, but most hits are `rope` inside
  `Property`; excluding those false positives leaves **38** true rope
  terms (including the 15 packets below, rope-length/attach labels,
  `common:/data/ropedata`, `platform:/textures/rope`). `Fragment`:
  17 unique (`FragmentStore`, two destroy packets,
  `FRAGMENTFX_BREAK/DESTROY_*` labels, `common:/data/fragment.xml`,
  `assets:/fragments`). `Drawable`: 5 unique (`DrawableStore`,
  `Drawable`, a dictionary label, `InstanceClothDrawableTask`, one
  mangled identifier). Packets: one contiguous rope block of 15 at
  `0x141a320a0`–`0x141a32200` — `CPacketAddRope`, `CPacketDeleteRope`,
  `CPacketAttachRopeToEntity`, `CPacketAttachEntitiesToRope`,
  `CPacketDetachRopeFromEntity`, `CPacketAttachObjectsToRopeArray`,
  `CPacketPinRope`, `CPacketUnPinRope`, `CPacketRappelPinRope`,
  `CPacketLoadRopeData`, `CPacketRopeWinding`, `CPacketRopeUpdateOrder`,
  plus `_OLD` variants only for add/delete/detach. Glass/fragment/
  collision packets sit non-contiguously in the main packet band
  (14 glass/fragment-fx names listed in the report, among them
  `CPacketCreateBreakableGlass`, `CPacketHitGlass`,
  `CPacketTransferGlass`, `CPacketMiscGlassSmashFx`,
  `CPacketSmashableCollision`); the filtered physics-named count is
  **31** (rope 15 + cloth 2 + fragment/frag-break 3 + glass 6 +
  collision 4 + entity attach/detach 1). The two cloth packets sit in
  the second packet band, adjacent to water packets. Water-named
  packets total 20 unique; there is **no buoyancy packet name**
  (`CPacket.*Buoy` = 0) — refinement of the earlier "buoyancy …
  packets" wording. `buoyancy` (case-insensitive) has exactly 3 unique
  strings in two contexts: `buoyancy` / `chestBuoyancy` inside a ped
  behaviour-parameter list, and `buoyancyFactor:` inside a
  colon-suffixed shape-property list (mass, density, angular inertia,
  gravity factor, damping variants). Absence check:
  `(Cloth|Fragment|Drawable).*WorldState` matches 0 strings; rope is
  the only physics-adjacent pool in the WorldState series (§ Network
  below). _Inference:_ cloth/fragment state is replicated by packets
  rather than a WorldState pool while rope is both; the two buoyancy
  contexts are consistent with a per-shape physics property and a
  separate character-level behaviour parameter (both inferred from
  list context, not observed executing).
- **Animation**: `fwClipDictionaryStore`, blend states, `Skel_Spine3`, facial
  overlays, viseme data, animated UVs, bone-data packets, conditional-animation
  metadata. Additional observed store names in the streaming registry
  below include `AnimStore` and `PoseMatcherStore` (scattered set) and
  the `FrameFilter` concepts (`crFrameFilterDictionaryStore` /
  `FrameFilterStore`); `ExprDictStore` is an isolated store name whose
  role is not established by the name alone.
- **Streaming**: `DrawableStore`, `FragmentStore`, `ptfxAssetStore`, RPF mounts
  (`common.rpf`, `update.rpf`/`update2.rpf`, `x64/audio/audio_rel.rpf`,
  `platform:/dlcPacks/`), memory occupancy counters and request queues.
  Quantified refinement:
  - One contiguous diagnostics region (`0x141a2b8f8`–`0x141a2ccf0`)
    holds, in address order, DEBUG/SYSTEM/MISC INFO headings, memory-
    occupancy and system-memory lines, ped/car/object occupancy lines,
    physics-instance counters, POOL INFO and ASSET STORES INFO headers,
    PACK INFO, STREAMING INFO, NETWORK INFO (WorldState pools) and
    SCALEFORM INFO headings. _Inference:_ plausibly one debug-report
    layout emitted in address order; whether one or several procedures
    emit it is unknown, and string adjacency does not prove a shared
    procedure.
  - Asset-store registry: a dense 15-name block at
    `0x141a2c2e0`–`0x141a2c3e8` (mostly 0x10-byte stride):
    `CutSceneStore`, `ScaleformStore`, `StreamedScripts`,
    `MetaDataStore`, `DrawableStore`, `DwdStore`, `FragmentStore`,
    `MapDataStore`, `TxdStore`, `fwStaticBoundsStore`, `fwTextStore`,
    `fwClothStore`, `crFrameFilterDictionaryStore`, `ptfxAssetStore`,
    `fwClipDictionaryStore` — under a Size/Used header with an
    interleaved `%s, %d, %d` format. A second, scattered set of 11
    isolated store names (`AnimStore`, `ClothStore`, `ExprDictStore`,
    `FrameFilterStore`, `fwMapDataStore`, `MapTypesStore`,
    `NetworkDefStore`, `PoseMatcherStore`, `BoundsStore`, `TextStore`,
    `PtFxAssetStore`) plus isolated `ScriptStore` exists elsewhere in
    `.rdata`. Reconciled total: **27** store names (15 dense including
    `StreamedScripts`, which is not a `*Store` name, + 11 scattered +
    `ScriptStore`; crypto-API `*Store` import names, the verb
    `RemoveFromStore`, and UI-storefront `CommerceStore` are excluded).
    _Inference:_ paired store concepts appear under two naming styles
    (`fwClothStore`/`ClothStore`, `ptfxAssetStore`/`PtFxAssetStore`,
    `fwStaticBoundsStore`/`BoundsStore`, `MapDataStore`/
    `fwMapDataStore`, `fwTextStore`/`TextStore`,
    `crFrameFilterDictionaryStore`/`FrameFilterStore`, and
    `StreamedScripts`/`ScriptStore`), suggesting two registration or
    diagnostic contexts; the dense list is therefore not exhaustive,
    and list order is not proven registration order.
  - Counters and per-request shape: aggregate `Streaming Requests (%d)`;
    per-indexed-loader counts (`Loader(%d) : Count %d`), i.e. requests
    are counted per loader, not one global list; loading/OOM flag and
    count lines; per-request printed fields in order Object, Archive,
    Name, Status, Flags, Device, Dependents (integer `%d` fields) plus
    an indexed status line — requests are attributed to archives/packs.
    Three case variants of an in-flight-limit settings name exist
    (`HdStreamingInFlight`, `HDStreamingInFlight`,
    `GFX_HDStreamingInFlight`; settings parameters, not queue objects).
    Refinement of "request queues": **no string names a request queue**
    (`RequestQueue` and `request.*queue` match 0; the only 5 `queue`
    strings are unrelated, e.g. `FrameQueueLimit`, join-queue names).
    _Inference:_ the printed fields suggest a request record with
    archive/name ids, status, flags, device and dependents grouped by
    loader; the underlying queue structure is not proven.
  - RPF mounts: all 17 `*.rpf` strings lie in `.rdata` in four clusters
    (base packs `common.rpf`, `x64/audio/audio_rel.rpf`; update packs
    `update/update.rpf`, `update2` listed before `update` in both
    filename and root positions; script packs `script.rpf`,
    `script_install.rpf`, `script_release.rpf`, `BgScript.rpf`,
    `bgscripts/bg_ng*.rpf`, `platform:/levels/gta5/script/script.rpf`;
    language-pack templates). The recomputed root census agrees with
    §6.1 (`common:/` 122, `platform:/` 50, `audio:/` 10,
    `commoncrc:/` 10, `update:/` 10, `update2:/` 6, `platformcrc:/` 5,
    `user:/` 5, `appdata:/` 3, `replay:/` 3, `dlcpacks:/` 1 among rare
    roots), and both bare relative paths and rooted virtual paths
    coexist. _Inference:_ `update2` likely takes precedence over
    `update` in mount order; precedence itself is not proven by strings.
- **Script VM**: `scrThread`, `scrThreads`, active-thread diagnostics with
  PC/handler/state and stack traces, `CGameScriptHandler*`, `StreamedScripts`.
  Census refinement (bounded to the defined-string inventory):
  `scrThread` 5 hits; `scrProgram` 0; `opcode` (any case) 0;
  `bytecode`, `interpreter`/`virtual machine` 0; `CGameScriptHandler`
  family 3; `StreamedScripts` 1; one stack-trace/call-stack diagnostic
  and one "static variable" diagnostic. There is no opcode vocabulary,
  native-command vocabulary or `scrProgram` identifier in the inventory.
  Two diagnostic clusters are observed. (1) Thread-info dump
  (`0x141a2cd10`–`0x141a2cdc0`): an active/max thread count line
  (`%d / %d`, runtime-valued maximum), a per-thread line with thread
  name (`%s`), program counter (`PC=` `%d`), handler pointer (`0x%p`)
  and state integer (`%d`), a stack-trace heading and a "no active
  thread" line. (2) Thread Reset/trace cluster
  (`0x141be73d8`–`0x141be7538`): validation failures for an invalid
  program identifier, a caller-vs-script argument-size mismatch
  (`%u` vs `%u`), and too many static variables for a named program
  (`%d > %d` against a required stack size); trace lines by thread
  index, 32-bit hex program id and name, optional script name/index
  and tick field; call-stack frame formatting (name, offset, optional
  qualifier, `pc = %d`); and a `scrThread` self-termination (kill)
  message. A `programCounter` field appears among network-session
  JSON/telemetry keys — weak corroboration only. Pool/store/archive
  identifiers: `CScriptEntityExtension`, `CGameScriptHandler`,
  `CGameScriptHandlerNetComponent`, `CGameScriptHandlerNetwork`,
  `CGameScriptResource` adjacent to a pool-info heading;
  `StreamedScripts` inside the store block above and `ScriptStore`
  in a separate block; archives `script.rpf`, `script_install.rpf`,
  `script_release.rpf`, a platform path for the main level script
  archive, and `bgscripts/` archives. Much other "script" vocabulary
  is networked script-session plumbing (host token, participant/slot
  ids, entity reservations, join/leave/migration, "no handler for
  this script" diagnostics), not VM-core evidence; the classified
  `### script` bucket (420 matches) is mostly that layer plus
  OS-thread API names and was not used as VM evidence. Negative
  results: `maxthreads` sits among job-scheduler/affinity strings and
  is not a script-thread limit; no string states a numeric maximum
  thread count or stack size (runtime values behind `%d`/`%u` fields).
  _Inferences (from `docs/re/script_vm.md`):_ a thread record carries
  at least name, integer program counter (consistent with an
  index/offset rather than a host pointer), handler pointer and
  integer state, with recoverable call-stack information (medium);
  thread stack allocation must accommodate program statics (medium;
  exact layout unresolved); reset/start validates program id,
  argument size and static-count-vs-stack fit, suggesting host code
  supplies an argument block whose size the script entry declares
  (low–medium); programs are identified by 32-bit hex id plus name,
  streamed from RPF archives through a streamed-scripts store with
  pool-allocated handler/resource objects (medium; code/static/global
  sizes and layout not observable); opcode dispatch and native
  registration/lookup are **unresolved** — no handler table, opcode
  names or registration strings exist in the plaintext inventory and
  the interpreter code is packed (§6.6), so no dispatch design is
  asserted; numeric thread/stack limits are likewise unresolved.
- **Network**: session lifecycle logging, `CNetwork*WorldStateData` pools
  (entity area, rope, vehicle locking, pop groups, road nodes, scenarios,
  PTFX), `CPacket*` replication classes, Social Club/Steam/cloud references.
  Quantified refinement: 317 unique values begin `CPacket`; subtracting
  the 2 `::`-suffixed bone-data values gives **315 plain identifiers**,
  reconciling §6.1. Six values carry version markers (4 `_OLD`, 2 `::`).
  Overlapping substring families (unique values, not additive; distinct
  from §6.1's prefix-defined breakdown): Sound 40 (prefix-defined
  `CPacketSound*` 28), Veh 31 (Vehicle 19), Ped 28, Script 23,
  Weapon 22, Water 20, Entity 15, Rope 15, Fire 14, PtFx 12, Object 12,
  Blood 10, Explosion 7, Speech 6, Frag 6, Interior 5, Audio 4,
  Cutscene 4, Bone 4, Cloth 2, Weather 1, Traffic 1. `CNetObj*`: 8
  entries naming per-type update paths (Ped, Physical, Pickup, Player,
  Object) plus a pickup-pool diagnostic. WorldState: 12 strings total
  — a manager line (pending host response/migration counts) and 9 pool
  subjects represented by 10 strings at `0x141a2c9f8`–`0x141a2cbc0`
  (EntityArea; PtFX hash-count + pool lines; CarGen; PopGroupOverride;
  PopMultiplierArea; RoadNode; Rope; ScenarioBlockingArea;
  VehiclePlayerLocking, the last without a `Data` suffix), each
  printing used/max, plus one distant per-entry PtFX detail line at
  `0x141b80000` followed by rope-object property labels. Session
  vocabulary (counts only): `session` (any case) 71 entries / 69
  unique; `migrat*` 34; `participant` 21; host-token phrasing 5;
  `replicat*` occurs **0** times in the defined inventory (bounded
  negative; replication vocabulary is carried by the
  `CPacket*`/`CNetObj*` names). Platform services: `socialclub.dll`
  once as a path-prefixed value, a 13-name endpoint cluster under a
  `socialclub.asmx/` prefix (account/auth/password/token/feed themes),
  one tutorials URL and a `SocialClubJoin` identifier; `steam_api64.dll`
  2 entries (bare + path-prefixed) plus a Steam-helper executable name
  and `STEAM_*` failure tags; `libtox.dll` 1 entry with 26 `tox_*`
  entries (session create/join/leave, proximity, mute, 4 audio-feeding
  variants — see §6.3); `EOS_Auth*` 9 entries (role not established);
  socket DLL strings `WS2_32.dll`, `WININET.dll`, `IPHLPAPI.DLL`,
  `WTSAPI32.dll` (2 entries / 1 unique each); `WINHTTP` substring **0**
  in defined strings (bounded negative; §8.1 lists WINHTTP as a live
  loaded module — runtime loading need not leave a defined string).
  _Inferences:_ per-event packet classes with retained legacy schemas
  under a per-entity-kind networked-object layer (medium); fixed-
  capacity WorldState pools that snapshot/restore world state across
  host migration within a session lifecycle state machine (medium on
  pools, low–medium on exact transitions); three separable platform
  layers — Social Club account/auth, Steam presence, Tox voice
  transport (low–medium; `EOS_Auth*` role unresolved). Wire format
  and the session state machine are unresolved at procedure level.
- **UI middleware**: Scaleform GFx (`GFxMovieRoot`, `GFxMovieView`, ...), with
  XML UI data (`pausemenu.xml`, `frontend.xml`, `gamestream.xml`).
  Counting refinement: `GFx` substring is 100 entries / 100 unique
  (64 values start with `GFx` and are under 50 chars); §6.1's "70"
  appears to count distinct class families under a different method —
  the two figures are method-specific, not contradictory. Observed:
  an 18-entry contiguous `GFxMovieRoot::<method>` table at
  `0x141c0a6c0`–`0x141c0a988` (Display/Advance/DoActions; input
  processing; Invoke and Get/SetVariable families) with only 2
  `GFxMovieView` Invoke names immediately after — the named view
  surface is a strict subset of the root surface; `GFxValue::` family
  (28 identifiers starting `GFxValue`), `GFxLoader` (8 hits, SWF-header
  and compressed-SWF failure themes), `GFxFont*` (8), `FontLib` (4),
  and Display methods on mesh/texture/video/fill providers;
  `Scaleform` spellings total 4 (`ScaleformStore`, a preallocation XML
  path, a shader-group name, a "Scaleform Movie" resource label).
  Pause menu: `CPauseMenu` 5 entries (persistent-data class plus
  render-phase-reset, two close-path and pause-time method names);
  `common:/data/ui/pausemenu.xml` sits inside that cluster, while
  `frontend.xml` and `gamestream.xml` are isolated singletons; the
  full `common:/data/ui/` XML set is 5 paths (fontmap, frontend,
  gamestream, pausemenu, reportplayer). `VEUI_*` (304 entries) is
  video-editor UI vocabulary and is excluded as pause-menu evidence.
  The UI/Headshot deferred target sets are recorded in §6.2.
  _Inference:_ the `GFxMovieRoot` table is the control surface and
  movies are data-driven pages with natively owned lifecycle
  (medium–high for the named surface, low for call routing); which
  movies live in which RPF is outside this evidence.

### 6.5 Middleware and platform dependencies (observed strings)

Bink Video (`bink2w64.dll`, BINK segments) · Scaleform GFx · NVIDIA ShadowLib
and TXAA helper DLLs · D3DCompiler 43 · Media Foundation (`MF.dll`,
`MFPlat.DLL`, `MFReadWrite.dll`) · `DINPUT8.dll`, `XINPUT1_4.dll`,
`DSOUND.dll`, `WINMM.dll` · `WS2_32.dll`, `WININET.dll`, `IPHLPAPI.DLL`,
`WTSAPI32.DLL` · Social Club (`socialclub.dll`) and `steam_api64.dll` ·
`dbghelp.dll` + Breakpad/Backtrace crash reporting · hardware discovery through
WMI (`Win32_VideoController`, `Win32_Processor`, `Win32_BaseBoard`) and a
DirectX 9/10/10.1/11 feature-level table · `mscoree.dll` (CLR host) ·
`libtox.dll` (function not established).

### 6.6 Shared limitation: packed code regions

Applies to `docs/re/script_vm.md`, `docs/re/rendering.md`,
`docs/re/audio_ui_network.md` and `docs/re/physics_streaming.md`.

- **Observed.** Both `.text` regions sample at Shannon entropy ≈ 8.0 —
  packed/encrypted on disk, ciphertext-like rather than plain x86 code
  (`docs/re/script_vm.md`: every sampled 64 KiB window ≥ 7.986;
  `docs/re/audio_ui_network.md`: 7.999 / 7.998 over the first 256 KiB).
  A RIP-relative LEA scan in the script-VM report found only 346 + 144
  candidate patterns across the two regions and zero resolving to any
  script anchor string. `.rdata` is plaintext and holds the inventoried
  strings. The retained snapshot carries exactly two Evidence records
  (overview `ev_ddffb22f…`, strings `ev_404523e5…`) and no xref or
  procedure records.
- **Observed.** Every live provider query attempted in the four reports
  timed out after 330 s (`provider_timeout`) and issued no Evidence ID,
  so **0 procedure clusters** were obtained; all subsystem organization
  above rests on string inventories and `.rdata` address-adjacency
  clusters. The cause of the timeouts is not established by the reports
  and is not asserted here to be the packing.
- **Consequence (bounded).** Procedure-level xrefs, handler tables and
  call clusters are not recoverable from this packed static image: even
  a completed decompilation would operate on ciphertext
  (`docs/re/script_vm.md`). Resolving those items would require an
  unpacked/runtime image or equivalent runtime observation, outside
  this static scope. Consistent with §6's standing caveat, a string's
  presence still proves only that the bytes exist in the image, not
  that the code path runs; an empty count likewise does not prove text
  is absent from the artifact, since packed/undefined bytes lie outside
  the defined-string inventory.

## 7. Follow-Up Ledger

| Question | Evidence needed | Status |
| --- | --- | --- |
| Which subsystems are named in the string table? | Complete string inventory, then local categorization | answered (section 6) |
| Which strings are referenced by which functions? | REA `xrefs` on selected string addresses | blocked by the packed `.text` (section 6.6): live provider queries timed out with no Evidence IDs, and the file code regions are ciphertext at entropy ≈ 8.0, so procedure-level xrefs are not recoverable from this static image |
| What are the graphics/audio/network dependencies? | Import table and string families | answered (sections 6.5 and 8.1) |
| Which modules does the shipped game load at runtime? | Live process module inventory compared with the static imports | answered (section 8.1) |
| How is the script VM organized? | Thread/programme diagnostics and handler/store identifiers in the string inventory; procedure clusters around script/native strings for opcode dispatch and native registration | answered at string/diagnostic level (section 6.4); opcode dispatch, native registration/lookup and procedure clusters blocked by the packed `.text` (section 6.6) |
| What are the per-subsystem procedure clusters (rendering passes, mixer routing, packet/session logic, streaming loaders)? | REA `trace_feature`/`xrefs`/`search_procedures` per anchor string | blocked by the packed `.text` (section 6.6): 0 procedure clusters obtained across the four reports; string/address-adjacency clusters substitute at string level only (sections 6.2–6.4) |

"Blocked" means not recoverable from the packed static image. Resolving
those items would require an unpacked/runtime image or equivalent runtime
observation, outside the static scope of section 6. Every future entry must
cite its Evidence ID and keep observations, inferences and unknowns separate.

## 8. Live Process Observation (2026-12-07)

`GTA5.exe` was running on the analysis machine (PID 6648, ~2.7 GB working set,
command line `GTA5.exe -nobattleye`) while the following facts were collected
from the live process and its file activity. This section complements the static
analysis above; it does not replace it.

### 8.1 Runtime module inventory (164 modules loaded)

Notable modules that the static string inventory did not show directly:

| Module | Meaning |
| --- | --- |
| `XAudio2_7.dll`, `AUDIOSES.dll`, `avrt.dll`, `MMDevApi.dll`, `ResampleDmo.dll` | Audio output stack; XAudio2 is the live mixer behind the engine's audio |
| `D3D11.dll` | The active renderer |
| `D3D10_1.DLL`, `d3d10_1core.dll`, `D3D12.dll`, `d3d9.dll` | Loaded for capability probing/interop rather than as parallel renderers |
| `D3DCOMPILER_43.dll`, `d3dcompiler_47.dll`, `d3dx11_43.dll`, `d3dx9_43.dll` | Shader compilation and legacy helper paths |
| `MF.dll`, `MFPlat.DLL`, `MFReadWrite.dll`, `RTWorkQ.DLL` | Media Foundation (video and cutscene codecs) |
| `bink2w64.dll` | Bink video |
| `GFSDK_ShadowLib.win64.dll`, `GFSDK_TXAA_AlphaResolve.win64.dll` | NVIDIA shadow and TXAA helpers |
| `socialclub.dll`, `launc.dll` | Rockstar Social Club and launcher |
| `XINPUT1_4.dll`, `DINPUT8.dll` | Gamepad and DirectInput |
| `dbghelp.dll`, `dbgcore.dll` | Crash reporting |
| `amsi.dll`, `Oleacc.dll` | Antimalware scan interface and UI accessibility |
| `wbemprox.dll`/`wbemcomn.dll`/`fastprox.dll`, `FirewallAPI.dll`, `WINHTTP.dll`, `WININET.dll`, `WS2_32.dll`, `schannel.dll` | WMI diagnostics, networking and TLS |
| `aticfx64.dll`, `atidxx64.dll`, `atiuxp64.dll`, `amdihk64.dll` | AMD driver components |

The process also loads user mods, which are **environment, not RAGE**:
`ScriptHookV.dll`, `Menyoo.asi`, `NVE.asi`, `OpenIV.asi`,
`GTAV.HeapAdjuster.asi`, `openCameraV.asi`, `dxgi.asi` and a local
`DINPUT8.dll` ASI loader.

Inference: the shipped engine uses D3D11 for rendering, XAudio2 for audio
mixdown, Media Foundation and Bink for video, and Social Club for platform
services. The presence of D3D10.1/D3D12/D3D9 modules is not evidence of
several active renderers.

### 8.2 Files created or updated at runtime

Relative to the 20:07 start time, the running game wrote:

- `D:\Games\Grand Theft Auto V\OpenIV.log`
- `D:\Games\Grand Theft Auto V\asiloader.log`
- `D:\Games\Grand Theft Auto V\ScriptHookV.log`
- `D:\Games\Grand Theft Auto V\menyooLog.txt`, `menyooStuff\menyooConfig.ini`
- `D:\Games\Grand Theft Auto V\openCameraV.log`, `ReShade.log`
- `%TEMP%\ReShade\`: **99 compiled shader files** (56 families, 0.68 MB)
  produced by NVE's ReShade post effects: VolumetricClouds (`Clouds`, `TAA`,
  `TAAHD`, `TAAFull`, `EdgeMask`, `EdgeMaskGrow`, `Final`, `FinalDraw`,
  `FinalDrawHD`, `CloudShadows`, `CloudsFillGap`), Rain (`RainLens`,
  `RainLensFinalPass`), Vignette, GreenScreen, Tonemap (`SDRtoHDR`,
  `HDRtoSDR`), Flip and Noop.

These are runtime artifacts of the installed mod stack, not files shipped by
RAGE.

### 8.3 Concurrent extraction from the running game

While the game held its archives open, the engine's clean-room RPF reader ran a
read-only extraction against the same installation:

| Operation | Result |
| --- | --- |
| `mods/x64e.rpf` | 23 entries opened |
| `levels/gta5/vehicles.rpf` | decompressed to **736.18 MB**, 1118 entries |
| `NVE_vehicles/dlc.rpf` | inner `x64/vehicles.rpf` **487.03 MB**, 483 files |
| `adder.yft` (NVE) | RSC7 v162 decompressed, **1.97 MB** payload |
| `adder.ytd` (NVE) | RSC7 v13 decompressed, **0.51 MB** payload |
| `NVE_lspd/dlc.rpf` | prop drawables listed through the TOC hierarchy |

The reader only opened files for reading; it wrote nothing into the game
directory. Windows shares the archives for read access while the game runs, so
extraction can proceed in parallel with a live session.

### 8.4 Prologue asset pipeline

The Prologue's own extraction/build pipeline was checked in the same live
session: `python prologue/tools/build_assets.py --check` reports
**41 present, 0 missing** (12 models, 12 GLBs, 6 texture atlases, 10 WAVs and
the Blender level manifest). The build is complete and idempotent; no stage
needed to be re-run.


