# GTA5 audio / UI / network — static investigation of `GTA5.exe`

Read-only explorer report, complementing `docs/RAGE_BINARY_NOTES.md` §§6.3–6.5.
No game files, no `.rea-analysis/` files, and no source files were modified.
The only file written is this report. Architectural facts only: counts,
short identifiers, and address clusters. No code, keys, or long strings are
reproduced.

## Target identity

| Item | Value |
|---|---|
| Path | `D:\Games\Grand Theft Auto V\GTA5.exe` |
| Size | 54,386,152 bytes |
| SHA-256 | `bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69` |
| Format | PE32+ x86-64, image base `0x140000000` |

The SHA-256 was reproduced three ways: the REA session subject in this
session, `gta5_overview.json`, and the identity table in
`docs/RAGE_BINARY_NOTES.md` §1. All agree.

## Method and evidence base

1. **Retained REA Evidence (snapshot).** `binary_session` reported the target
   already open with the SHA-256 above (Ghidra 12.1.4), and
   `get_evidence_bundle` (summary, filtered by that SHA-256) returned exactly
   2 retained records and 0 others:
   - `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`
     — `binary_overview`, derived, 13 segments, 93,768 procedures,
     19,816 strings. Identical to `.rea-analysis/gta5_overview.json`.
   - `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`
     — `search_strings`, observed, 19,816 address/value records. Identical
     to `.rea-analysis/gta5_strings.json`.
   Neither retained record is a procedure/xref operation, so the snapshot
   carries no procedure-cluster evidence.
2. **Live REA attempt.** One `search_strings` call (literal
   `audNorthAudioEngine`) failed with `provider_timeout` after 330,000 ms
   and issued no Evidence ID. It was not repeated (the sibling script-VM
   pass, `docs/re/script_vm.md`, recorded three identical timeouts; the
   REA limitation text notes a cancelled request discards the ephemeral
   analysis database, forcing re-import on the next query — a consistent
   explanation, labelled inference, not established cause).
3. **Local read-only scans (this pass, analyst observations, not REA
   Evidence):** census over `gta5_strings.json` (19,816 entries, 18,766
   unique), corroboration against the keyword buckets in `classified.txt`,
   and a `pefile` entropy sample of the target.

**Critical limitation: findings below are string-level only.** Both `.text`
regions sample at Shannon entropy ≈ 8.0 (7.999 / 7.998 over the first
256 KiB) — ciphertext-like, i.e. packed on disk, matching the sibling
script-VM report — while `.rdata` samples at ≈ 5.7 and holds the inventoried
strings. A string's presence proves the bytes exist in the image; it does
not prove the code path runs. Counts are substring matches over the
defined-string inventory unless stated; an empty count does not prove text
is absent from the artifact (packed/undefined bytes are outside the
inventory). `classified.txt` buckets are keyword-assembled and overlap the
same string in several buckets (e.g. the world-state pool lines appear in
streaming, physics, gameplay and network buckets), so bucket counts are
not a partition.

### Procedure-cluster counts (requested metric)

| Operation | Result in this pass |
|---|---|
| `binary_overview` (retained) | 93,768 procedures in image (derived count, `ev_ddffb22f…`) |
| `search_strings` (retained) | 19,816 strings (`ev_404523e5…`) |
| Live `search_strings` / `xrefs` / `trace_feature` / `search_procedures` | 1 attempt, `provider_timeout` (330 s); **0 procedure clusters obtained** |

In place of procedure clusters, this report uses **`.rdata` address-adjacency
clusters** of inventoried strings (name/registration tables). These are
string clusters, explicitly not procedure clusters.

## Observations

### 1. Audio: engine, controller, threads, mixer groups

Evidence: `ev_404523e5…`; addresses are `.rdata` unless stated.

- **Engine/controller name cluster, `0x141a680d8`–`0x141a68250`.** Adjacent
  entries: a sounds-data path (`audio:/config/sp_sounds.dat`,
  `0x141a681c0`), `NorthAudioUpdateThread` (`0x141a681e0`),
  `audNorthAudioEngine` (`0x141a681f8`), `audController` (`0x141a68210`,
  24 bytes after the engine name), followed by several `*Apply`-suffixed
  names. `NorthAudio` substring: 3 entries. Identifiers beginning `aud`
  (under 40 chars): 22, mostly the `audio:/config/…` paths below.
- **Thread names (4).** `NorthAudioUpdateThread`, `RageAudioMixThread`
  (`0x141bb39d0`), `RageAudioEngineThread` (`0x141bb4340`), `AudioThread`,
  plus the settings key `engineSettings_AudioThreadCommandBuffer`.
- **Mix groups (exactly 3 `MixGroup`-containing entries).**
  `VehicleMixGroup` (`0x141a69f80`; neighbours are stream-engine format
  names before it and vehicle-class/passby names after it), a ped-group
  name at `0x141a6845d` (its inventoried value carries a two-character
  prefix artifact — spelling beyond `PedMixGroup` should not be relied
  on), and the bare `MixGroup` at `0x141a82f58` in an unrelated
  neighbourhood (ratio/velocity/emitter names).
- **Dynamic mixer (3 `DynamicMixer` entries).** The bare identifier, the
  metadata key `metadataPaths_DynamicMixer`, and the packet name
  `CPacketDynamicMixerScene` (`0x141a325c0`). `DynamicMixerScene` occurs
  only as that packet name, inside a packet-name cluster (stream/sound
  packet names on both sides), not as a standalone class string.
- **Data-driven configuration keys.**
  - `metadataPaths_*` (7): Categories, Curves, Effects, Sounds, Speech,
    Speech2, DynamicMixer.
  - `driverSettings_*` audio keys (8): physical/virtual/physical-buffer
    voice counts, a reduced-voice variant, max physical stereo voices,
    granular decoder count, wave root path, wave-slots config.
  - `engineSettings_*` audio keys: sounds-per-bucket, speed of sound,
    audio-thread command buffer (plus bucket-count keys).
  - Paths: the 10 `audio:/` entries are `config/` data files —
    `game.dat`, `sp_sounds.dat`, `dynamix.dat`, `optamp.dat`,
    `packlist_rel.txt`, and a `dlc_gtao_*` set (game/mix/sounds/speech) —
    plus bare `config/{sounds,speech,speech2}.dat` and
    `config/waveslots2.xml`. One generic audio-config filename pattern.
- **Sound/speech packet vocabulary.**
  - `CPacketSound*` prefix: 28 entries. `SoundUpdate*`: 12 distinct names
    covering volume, pitch, pitch+position, pitch+volume, position,
    position+volume, Doppler, low-pass cutoff, post-submix, settings,
    and persistent variants.
  - `CPacketSoundCreate*`: 6 (base, positional, misc, misc-with-vars,
    misc-old, persistent).
  - Speech: 6 `CPacket*Speech*` names (base, pain, stop, scripted,
    scripted-update, play-preloaded). Wave-bank loading: 1 packet name
    (`…LoadScriptWaveBank`) plus wave-load format names (2 `WaveBank`
    substring hits).
  - Cutscene/synch audio packets use a different prefix shape: 4 names
    (`CCutSceneAudioPacket`, stop variant, `CSynchSceneAudioPacket`,
    stop variant).
  - Bink tie-in: `BinkSetSound*` (2 unique), `BinkOpenDirectSound`, and
    mono/stereo Bink sound constants in the audio keyword bucket.
- **Dependencies in strings:** `DSOUND.dll` and `WINMM.dll` (2 entries /
  1 unique each, bare and import-style addresses). `XAudio` substring:
  **0** in the defined-string inventory (contrast the live-process module
  list in RAGE_BINARY_NOTES §8.1, which is runtime evidence, not strings).
  One diagnostic name, `?Fake Audio Mixer` (1 entry), suggests a stub/
  fallback mixer path exists as a named entity.
- **Voice:** `voice_chat` (3), one voice-chat worker class name, and 4
  `tox_add_audio_*` variants (float/short × realtime/non-realtime) within
  the 26-entry `tox_*` family (see §3).
- Keyword corroboration: `classified.txt` audio bucket = 366 matches /
  360 unique (overlapping bucket, not a partition).

### 2. UI: Scaleform boundary and pause-menu data

Evidence: `ev_404523e5…`.

- **`GFxMovieRoot` method-name table (18 entries), `0x141c0a6c0`–
  `0x141c0a988`.** Contiguous `GFxMovieRoot::<method>` names in four
  groups: display/frame (Display, Advance, AdvanceFrame, DoActions),
  input (ProcessInput, ProcessKeyboard, ProcessMouse, GetTopMostEntity),
  and ActionScript binding (Invoke, InvokeArgs, InvokeAlias,
  InvokeAliasArgs, SetVariable[Array][Size], GetVariable[Array][Size]).
- **`GFxMovieView` (2 entries)** immediately after that block
  (`0x141c0a9b0`): only Invoke / InvokeArgs names. The view surface named
  in strings is a strict subset of the root surface.
- **Wider GFx surface:** `GFx` substring = 100 entries / 100 unique
  (RAGE_BINARY_NOTES §6.1's "70" appears to count distinct class families;
  64 values start with `GFx` and are under 50 chars). Notable sub-families:
  `GFxValue::ObjectInterface::*` (28 distinct), `GFxLoader` (8 hits,
  including open/read failure messages whose themes are SWF-header and
  compressed-SWF handling), `GFxFont*` (8), `FontLib` (4), and Display
  methods on mesh/texture/video/fill providers. `Scaleform` spellings:
  4 entries total — a store name (`ScaleformStore`, `0x141a2c300`, in the
  asset-store name block), a preallocation XML path, a shader-group name,
  and a "Scaleform Movie" resource label.
- **Pause menu (native + XML).** `CPauseMenu` substring: 5 entries —
  persistent-data class plus 4 method names (render-phase reset, two
  close paths, pause-time) at `0x141a382f8`–`0x141a38c30`.
  `common:/data/ui/pausemenu.xml` (`0x141a38c10`) sits *inside* that
  cluster, among menu-command names. `frontend.xml` (`0x141a5db08`) and
  `gamestream.xml` (`0x141a6b830`) are isolated singletons elsewhere.
  The full `.xml` UI set under `common:/data/ui/` is 5 paths: fontmap,
  frontend, gamestream, pausemenu, reportplayer.
- **Noise warning:** `VEUI_*` = 304 entries — video-editor UI vocabulary,
  not pause-menu evidence; excluded from the boundary above.

### 3. Network: packet families, world-state pools, session, platform

Evidence: `ev_404523e5…`. Family counts below are substring overlaps,
**not additive**.

- **`CPacket*` family: 317 unique values begin `CPacket`.** Subtracting
  the 2 `::`-suffixed values (a vehicle-update bone-data pair) gives
  315 plain identifiers, reconciling RAGE_BINARY_NOTES §6.1. Six values
  carry version markers: 4 `_OLD` names (rope ×3, fire-fx, sound-create)
  and the 2 `::` names. Overlapping substring families (unique values):
  Sound 40 (prefix-defined `CPacketSound*` = 28), Veh 31 (Vehicle 19),
  Ped 28, Script 23, Weapon 22, Water 20, Entity 15, Rope 15, Fire 14,
  PtFx 12, Object 12, Blood 10, Explosion 7, Speech 6, Frag 6, Interior
  5, Audio 4, Cutscene 4, Bone 4, Cloth 2, Weather 1, Traffic 1.
- **Networked-object classes:** `CNetObj` substring = 8 entries, naming
  per-type update paths (Ped, Physical, Pickup, Player, Object) plus a
  pickup-pool exhaustion diagnostic (paraphrased).
- **World-state pools (one contiguous diagnostics cluster).** Heading at
  `0x141a2c960`, a script world-state manager line (array counts themed
  on pending host response / pending host migration) at `0x141a2c980`,
  then 10 `CNetwork*WorldState*` pool lines at
  `0x141a2c9f8`–`0x141a2cbc0`: EntityArea, PtFX (hash-count line + pool
  line), CarGen, PopGroupOverride, PopMultiplierArea, RoadNode, Rope,
  ScenarioBlockingArea — each a `*WorldStateData` pool printing
  used/max — plus `…VehiclePlayerLockingWorldState` (no `Data` suffix).
  A separate per-entry PtFX line sits far away at `0x141b80000`
  (telemetry-style block). Total `WorldState` substring: 12 entries.
- **Session lifecycle vocabulary (counts only):** `session` (any case)
  71 entries / 69 unique; `migrat*` 34; `participant` 21; host-token
  phrasing 5. Diagnostic themes in the network keyword bucket
  (546 matches / 532 unique, overlapping) include opening/open/closing/
  close-pending states, session-valid/active flags, an in-transition
  flag with a transition member count, and network event usage counts.
  The word stem `replicat*` occurs **0** times — replication is carried
  by the `CPacket*`/`CNetObj*` names, not by that vocabulary.
- **Platform services.**
  - Social Club: `socialclub.dll` occurs once, as a path-prefixed value
    (`…\Social Club\socialclub.dll`, `0x141bd5550`); a cluster of 13
    service-endpoint path names under a `socialclub.asmx/` prefix at
    `0x141bd67f0`–`0x141bdc880` (themes: account creation, email/
    nickname checks, password validation/requirements/reset, auth
    token, text-chat evaluation, feed posting, tox-mod player id,
    video access token), one tutorials URL string, and a
    `SocialClubJoin` identifier.
  - Steam: `steam_api64.dll` 2 entries (bare + path-prefixed), a
    Steam-helper executable name, and STEAM_* failure tags (auth/error).
  - Tox (voice transport): `libtox.dll` 1 entry (`0x141b83450`);
    `tox_*` 26 entries naming instance/session create-join-leave,
    internal player/session UUIDs, proximity-chat setters, mute setters,
    and the 4 audio-feeding variants noted in §1.
  - `EOS_Auth*`: 9 entries — an auth-family name cluster whose role is
    not established here.
  - Socket/platform DLL strings: `WS2_32.dll`, `WININET.dll`,
    `IPHLPAPI.DLL`, `WTSAPI32.dll` — 2 entries / 1 unique each.
    WinINet-style request API names (4) appear in the network bucket.
    `WINHTTP` substring: **0** in defined strings (bounded negative;
    RAGE_BINARY_NOTES §8.1 lists WINHTTP among live loaded modules —
    runtime loading need not leave a defined string). Two
    crash-reporting endpoint strings sit in the network bucket
    (counted, not reproduced).

## Inferences (not observations)

Confidence is analyst inference from the string evidence; nothing below
was observed executing, and the packed code sections were not decoded.

1. **Audio thread split (medium).** Two update/mix thread names plus an
   engine-thread name and a command-buffer settings key suggest game-side
   threads queue commands to dedicated NorthAudio update/mix threads
   rather than mixing inline — consistent with the `audController` name
   sitting beside the engine name in one registration cluster.
2. **Mixer organisation (medium).** A generic `MixGroup` with named
   Ped and Vehicle groups, a data-driven dynamic-mixer subsystem
   (its own metadata path and `.dat` file), and a packet that carries
   mixer-scene changes suggest: static bus groups per emitter class,
   plus a runtime-swappable scene layer. The 12 `SoundUpdate*` names
   suggest replicated sound objects synchronise volume/pitch/3D
   position/Doppler/low-pass/post-submix parameters, and the separate
   speech/wave-bank packets suggest speech is streamed and loaded
   through its own channel. Bink sound-system hooks suggest video
   audio is routed through Bink's selection calls, separately from the
   game mixer (low–medium).
3. **Scaleform boundary (medium–high for the surface, low for routing).**
   `GFxMovieRoot`'s 18-name table (display, frame advance, input,
   variable binding) is the middleware control surface;
   `GFxMovieView` exposing only Invoke names suggests the game holds a
   thin view object and drives the root. Loader error themes (missing
   font library/provider, SWF read failures) suggest movie loading
   requires host-installed font/video providers. The pause menu pairs a
   native `CPauseMenu` lifecycle (close paths, pause-time, render-phase
   reset) with XML page data (`pausemenu.xml` inside the same name
   cluster, `frontend.xml` separate) — i.e. data-driven pages rendered
   through Scaleform, lifecycle owned natively. Which movies live in
   which RPF is outside this evidence.
4. **Replication model (medium).** 315 plain `CPacket*` identifiers with
   entity-then-aspect naming (sound, ped, weapon, vehicle, water, rope…)
   and `_OLD` variants suggest per-event packet classes with retained
   legacy schemas. `CNetObj*` per-type names suggest a networked-object
   layer above the packets, one class family per entity kind.
5. **Session state (medium).** Bounded `*WorldStateData` pools
   (used/max diagnostics) for entity area, PTFX, car-gen, pop groups/
   multipliers, road nodes, ropes, scenario blocking and vehicle
   locking, plus a script world-state manager tracking pending host
   response/migration counts, suggest session state is held in
   fixed-capacity pools that snapshot and restore world state across
   host migration. Session open/close/transition diagnostics suggest a
   lifecycle state machine around membership changes (low–medium on
   exact transitions).
6. **Platform layering (low–medium).** Three separable name families —
   Social Club account/auth endpoints, Steam API/helper names, and Tox
   session/voice calls (join/leave session, proximity, audio feed) —
   suggest account/auth, platform presence, and voice transport are
   distinct layers. The `EOS_Auth*` family's role is unresolved.

## Mission checklist

| Question | Status |
|---|---|
| Audio mixer groups/images organisation | Partial — 3 mix-group names, dynamic-mixer metadata + packet, 12 update dimensions, config-key split; routing graph and numeric limits unresolved (runtime values / packed code) |
| Scaleform movie-root boundary | Partial — 18-name `GFxMovieRoot` table vs 2-name `GFxMovieView`, loader/font/video provider themes, `CPauseMenu` + XML data pairing; movie assets and call routing unresolved |
| Network session/packet replication families | Partial — 315 plain `CPacket*` names by family, `CNetObj*` set, 10 world-state pool lines, session/migration vocabulary counts, Social Club/Steam/Tox DLL boundaries; wire format and state machine unresolved |
| Procedure-cluster counts | **Unresolved — 0 obtained** (live REA provider timeout; retained snapshot has no procedure operations). String-adjacency clusters substituted and labelled as such |

## What would be needed next (out of scope here)

Procedure clusters, packet serialisation, mixer routing and the session
state machine all live in code that is packed in the file (§Method).
Resolving them requires an unpacked/runtime image or a REA session whose
analysis completes within its timeout (e.g. a snapshot carrying procedure
records) — the retained snapshot records `ev_ddffb22f…` (overview) and
`ev_404523e5…` (strings) remain reusable for the string-level facts above.
