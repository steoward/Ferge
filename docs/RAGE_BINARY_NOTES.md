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

Observed strings name a **deferred pipeline**: `gbufferTexture0..3Global`,
`gbufferTextureDepthGlobal`, `gbufferStencilTextureGlobal`, `deferredLightTexture*`,
`deferredLightParams`, `deferredProjectionParams`, `deferredLOD0..2_draw` and
`..._drawshadow`, `PostFxTexture0/1`, `BloomParams`, and a mip chain (`Bloom Buffer
Half 1`, `Quarter 0/1`, `Eighth 0/1`, `Sixteenth 0/1`). Shadow cascades are
configured (`Set Cascade Shadow Bounds`), with MSAA and a `TXAAResolve` target.
Referenced graphics libraries include `D3DCOMPILER_43.dll`,
`GFSDK_ShadowLib.win64.dll`, `GFSDK_TXAA_AlphaResolve.win64.dll`, `d3d9.dll`, and
AMD driver DLLs (`atiadlxx.dll`, `atidxx64.dll`).
Inference: Direct3D 11-class rendering with vendor shadow/TXAA helpers and a
Scaleform-driven UI. The exact API feature level is not proven by strings alone.

### 6.3 Audio

Observed: `audNorthAudioEngine`, `audController`, `MixGroup`, `VehicleMixGroup`,
`PedMixGroup`, plus packet names for `SoundUpdateVolume`, `Pitch`, `Doppler`,
`Position`, `LPFCutoff`, `PostSubmix`, `DynamicMixerScene`, wave-bank loading,
speech/visemes, and `BinkSetSoundSystem` / `BinkOpenDirectSound`.
Data files: `audio:/config/game.dat`, `sp_sounds.dat`, `dynamix.dat`,
`optamp.dat`, `packlist_rel.txt`. Dependencies: `DSOUND.dll`, `WINMM.dll`.
Inference: a multi-bus mixer with 3D positional voices, low-pass filtering,
Doppler, speech/wave banks and a dynamic mix scene, integrated with Bink video.

### 6.4 Physics, animation, streaming, script, network

- **Physics**: `fwClothStore`, custom cloth, rope world-state and attach/pin
  packets, breakable glass, fragments, buoyancy and collision packets.
- **Animation**: `fwClipDictionaryStore`, blend states, `Skel_Spine3`, facial
  overlays, viseme data, animated UVs, bone-data packets, conditional-animation
  metadata.
- **Streaming**: `DrawableStore`, `FragmentStore`, `ptfxAssetStore`, RPF mounts
  (`common.rpf`, `update.rpf`/`update2.rpf`, `x64/audio/audio_rel.rpf`,
  `platform:/dlcPacks/`), memory occupancy counters and request queues.
- **Script VM**: `scrThread`, `scrThreads`, active-thread diagnostics with
  PC/handler/state and stack traces, `CGameScriptHandler*`, `StreamedScripts`.
- **Network**: session lifecycle logging, `CNetwork*WorldStateData` pools
  (entity area, rope, vehicle locking, pop groups, road nodes, scenarios,
  PTFX), `CPacket*` replication classes, Social Club/Steam/cloud references.
- **UI middleware**: Scaleform GFx (`GFxMovieRoot`, `GFxMovieView`, ...), with
  XML UI data (`pausemenu.xml`, `frontend.xml`, `gamestream.xml`).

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

## 7. Follow-Up Ledger

| Question | Evidence needed | Status |
| --- | --- | --- |
| Which subsystems are named in the string table? | Complete string inventory, then local categorization | answered (section 6) |
| Which strings are referenced by which functions? | REA `xrefs` on selected string addresses | pending |
| What are the graphics/audio/network dependencies? | Import table and string families | answered (sections 6.5 and 8.1) |
| Which modules does the shipped game load at runtime? | Live process module inventory compared with the static imports | answered (section 8.1) |
| How is the script VM organized? | Procedure clusters around script/native strings | pending |

Every future entry must cite its Evidence ID and keep observations, inferences
and unknowns separate.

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


