# Physics / Streaming Architecture — String-Level Observations

Complement to `docs/RAGE_BINARY_NOTES.md` §6.4 for the user-owned
`D:\Games\Grand Theft Auto V\GTA5.exe`. Architectural facts only: store
organisation, request/counter shapes, RPF mount layout, and physics
WorldState pools. No code, pseudocode or assembly was retrieved or is
recorded here; only short identifiers and addresses.

## Method and evidence status (read this first)

- **Live REA identity check succeeded**: `open_binary` on the game executable
  with the existing snapshot returned SHA-256
  `bcb728432e0c15af3d77bf322f52d57236e6920f4d04a914e344741aa5a31f69`
  (PE, x86_64), identical to `RAGE_BINARY_NOTES.md` §1.
- **Live REA queries then timed out.** `trace_feature(fwClothStore)`,
  `xrefs(0x141a2c330)`, `inspect_address_context(0x141a2c330)` and a literal
  `search_strings(fwClothStore)` each failed with
  `provider_timeout` (`timeout_ms: 330000`, operations `search_strings` /
  `xrefs` / `list_documents`). No Evidence IDs were issued for these calls.
- **Procedure-cluster counts obtained: 0.** Every cluster statement below is
  an *address-neighbourhood* cluster in the string inventory, not a verified
  procedure cluster. That distinction is maintained throughout.
- The local snapshot `.rea-analysis/gta5.snapshot` was inspected read-only:
  it contains exactly two cached records — a regex `.*` string inventory
  (Evidence `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1`,
  19,816 entries / 18,766 unique) and a `binary_overview` record (Evidence
  `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106`,
  93,768 procedures / 13 segments). Its `entries` list is empty: there is no
  cached xref or procedure evidence to reuse.
- All counts below were recomputed locally from that string record
  (substring/regex matches over the 19,816 entries; segment ranges from the
  overview record). Address neighbourhoods are sorted string addresses.
- **Therefore: findings in this report are string-level only.** A string's
  presence proves the bytes exist in the image; it does not prove the code
  path runs, and string adjacency does not prove a shared procedure.
- The pre-existing `classified.txt` bucket `streaming_asset`
  (352 matches / 318 unique) was **not** reused: its first entries are
  unrelated crypto/heap import names, so it over-counts. Targeted recounts
  below supersede it.
- Nothing was written to the game installation or to `.rea-analysis/`.

## 1. Observations

### 1.1 One contiguous diagnostic string region

The `.rdata` range `0x141a2b8f8`–`0x141a2ccf0` (first `.rdata` segment starts
`0x141a18000`) contains, in address order, a complete set of debug-report
section headings and their field/format strings:

| Address | Content (short identifiers only) |
|---|---|
| `0x141a2b8f8` / `0x141a2b918` | DEBUG INFO / SYSTEM INFO headings |
| `0x141a2ba70` | streaming-requests count (`Streaming Requests (%d)`) |
| `0x141a2bac0` + `bae0`/`bb10`/`bb40` | memory-occupancy heading, then Physical / Virtual / External used-vs-available lines (Mb) |
| `0x141a2bb78`–`bca8` | system-memory lines (load %, physical/pagefile/virtual totals and free) |
| `0x141a2bcd0` | MISC INFO heading |
| `0x141a2bf30` / `bfb0` / `c050` / `c140` | ped, car, object and dummy-object occupancy breakdown lines (mission/scenario/ambient/reuse-pool/reused sub-counts for peds; ambient/mission/parked/reuse-pool/net and real/dummy splits for cars) |
| `0x141a2c160` | physics-instance counters: active/total for objects, cars, peds (one line) |
| `0x141a2c1c0` / `c1e8` | POOL INFO heading; header naming per-pool fields StorageSize / Size / Used / Free |
| `0x141a2c210`–`c280` | five script-resource pool names (`CScriptEntityExtension`, `CGameScriptHandler`, `CGameScriptHandlerNetComponent`, `CGameScriptHandlerNetwork`, `CGameScriptResource`) |
| `0x141a2c298` / `c2c8` | ASSET STORES INFO heading; header naming per-store fields Size / Used |
| `0x141a2c400` / `c428` / `c438` | PACK INFO heading; pack format (`0x%X : %s`); pack total line |
| `0x141a2c450` | STREAMING INFO heading; see §1.3 |
| `0x141a2c598` | NETWORK INFO heading; the WorldState pool lines (§1.5) lie further along the same region at `0xc980`–`0xcbc0` |
| `0x141a2cc30` | SCALEFORM INFO heading (region continues) |

### 1.2 Asset-store registry block (dense cluster)

Immediately under the ASSET STORES INFO header, 15 name strings sit at
`0x141a2c2e0`–`0x141a2c3e8`, mostly exactly `0x10` bytes apart, in this
order (a `%s, %d, %d` format string at `0x141a2c2f0` is interleaved after
the first name):

1. `CutSceneStore` `0x141a2c2e0`
2. `ScaleformStore` `0x141a2c300`
3. `StreamedScripts` `0x141a2c310` (not a `*Store` name; sits inside the block)
4. `MetaDataStore` `0x141a2c320`
5. `DrawableStore` `0x141a2c330`
6. `DwdStore` `0x141a2c340`
7. `FragmentStore` `0x141a2c350`
8. `MapDataStore` `0x141a2c360`
9. `TxdStore` `0x141a2c370`
10. `fwStaticBoundsStore` `0x141a2c380`
11. `fwTextStore` `0x141a2c398`
12. `fwClothStore` `0x141a2c3a8`
13. `crFrameFilterDictionaryStore` `0x141a2c3b8`
14. `ptfxAssetStore` `0x141a2c3d8`
15. `fwClipDictionaryStore` `0x141a2c3e8`

So the physics/streaming-relevant stores named in the §6.4 anchors —
`DrawableStore`, `FragmentStore`, `fwClothStore`, `ptfxAssetStore` — are
all members of this one block, alongside texture (`TxdStore`), map/bounds,
metadata, cutscene, Scaleform and clip-dictionary stores.

### 1.3 Second, scattered store-name set

Eleven further store names exist at scattered `.rdata` addresses in
`0x141beb698`–`0x141bef680`, mostly with **no** other defined string within
`0x40` bytes (isolated literals, unlike the dense block above):
`AnimStore` (`beb698`), `ClothStore` (`beb990`), `ExprDictStore`
(`bebc80`), `FrameFilterStore` (`bebe00`), `fwMapDataStore` (`bec268`),
`MapTypesStore` (`bec278`, the one adjacent pair, `0x10` apart, preceded by
map-data diagnostic fields), `NetworkDefStore` (`bec400`),
`PoseMatcherStore` (`bec6f0`), `BoundsStore` (`bec908`, near static-bounds
diagnostic fields), `TextStore` (`becb90`, near entity-container names),
`PtFxAssetStore` (`bef680`). `ScriptStore` is a further isolated instance
at `0x141af2aa0`.

Reconciled counts: case-sensitive strings ending in `Store` excluding the
Windows crypto-API names (`CertCloseStore`, `CertFindCertificateInStore`,
addresses in `.text`/`.data`, i.e. import-name strings) and the verb
`RemoveFromStore` give **27 unique engine store names**. The dense block
contributes 14 of them; the scattered set contributes 11 disjoint names
plus `ScriptStore`. `CommerceStore` (`0x141a445c0`, neighbours are
storefront-UI strings) is a UI storefront, not an asset store, and is
excluded from the 27.

### 1.4 Streaming counters and per-request record shape

Within the STREAMING INFO part of §1.1:

- Aggregate counter: `Streaming Requests (%d)` at `0x141a2ba70` (SYSTEM INFO part).
- Loader counters: `Loader(%d) : Count %d` at `0x141a2c4f0` — i.e. requests
  are counted **per indexed loader**, not as one global list.
- State lines at `0xc488`/`c4a8`/`c4c8`: a "loading all requested" flag, a
  "loading requested" count, and an "is out of memory" flag-plus-count.
- Per-request printed fields at `0xc508`–`0xc580`, in order: Object,
  Archive, Name, Status, Flags, Device, Dependents (all integer `%d`
  fields), followed by an indexed status line (`%d : Status : %d`). The
  Archive field at `0x141a2c518` is the same noun as the PACK INFO block
  (§1.1), i.e. requests are attributed to archives/packs.

Settings-name strings for a streaming-in-flight limit exist in three case
variants in graphics-settings name lists: `HdStreamingInFlight`
(`0x141ab8cb8`), `HDStreamingInFlight` (`0x141abb9e8`), and
`GFX_HDStreamingInFlight` (`0x141abbe00`) — settings parameters, not queue
objects.

No string literally names a request queue: `RequestQueue` and
`request.*queue` match **0** strings. The only `queue` strings (5) are
`FrameQueueLimit`, a free-queue object-id warning, an array-update-history
queue-full warning, and `NT_INV_JOIN_QUEUE` / `NT_INV_JOIN_QUEUE_SAVE`.

### 1.5 RPF mounts and virtual-filesystem roots

All 17 `*.rpf` strings lie in `.rdata`, in four neighbourhood clusters:

- **Base packs** (`0x141abb488`–`bb5a8`): the literals `commonpack`,
  `platformpack`, `audiopack`, `userdir` (`0x10` apart), then
  `common.rpf` (`0x141abb4f0`), `x64/audio/audio_rel.rpf` and its
  `%s`-prefixed template, then the root literals `common:/`, `commoncrc:/`,
  `platform:/`, `platformcrc:/`, `appdata:/`, `gamecache:/`, then
  `audio:/config/packlist_rel.txt`.
- **Update packs** (`0x141ade4b8`–`ade580`): templates `update:/%s`,
  `update2:/%s`, `update:/%s/audio`; then `update/update2.rpf`
  (`0x141ade4f0`) listed **before** `update2:/` (`ade508`) and
  `update/update.rpf` (`ade518`); then `update/x64/dlcpacks/`,
  `dlcpacks:/`, `update:/x64/dlcpacks/`, `update2:/common`, `update:/common`.
  Further along: `setup2.xml` and a cache-loader template mentioning
  `%PLATFORM%` and `cacheLoaderData_DLC%s`.
- **Script packs** (`0x141ade700`–`ade728`): `script.rpf`,
  `script_install.rpf`, `script_release.rpf`, plus `BgScript.rpf` and
  `bgscripts/bg_ng.rpf` / `bgscripts/bg_ng_jp.rpf` at `0x141a9dd68`–`ddc0`,
  and `platform:/levels/gta5/script/script.rpf` at `0x141b7f2c0`.
- **Language-pack templates** (`0x141b44bf8`–`b44c78`, `0x20` apart):
  `platform:/data/lang/%s%s.rpf`, `update:/x64/data/lang/%s%s.rpf`,
  `update2:/x64/data/lang/%s%s.rpf`, `/patch/data/lang/%s%s.rpf`,
  `/data/lang/%sdlc.rpf`.

Root census (unique values, recomputed; agrees with notes §6.1):
`common:/` 122, `platform:/` 50, `audio:/` 10, `commoncrc:/` 10,
`update:/` 10, `update2:/` 6, `platformcrc:/` 5, `user:/` 5, `appdata:/` 3,
`replay:/` 3, plus singletons/rare roots including `dlcpacks:/` (1).
DLC mount strings present: `common:/data/dlclist.xml`,
`platform:/dlcPacks/`, `update/x64/dlcpacks/`, `update:/x64/dlcpacks/`,
`dlcpacks:/`. Note both conventions coexist: bare relative archive paths
(`common.rpf`, `update/update.rpf`) and rooted virtual paths
(`update:/…`, `update2:/…`).

### 1.6 Physics WorldState pools

Twelve strings match `WorldState`. Ten of them are consecutive at
`0x141a2c980`–`0x141a2cbc0` (inside the NETWORK INFO part of §1.1), in
this order: a script WorldState-manager array-counts line (WorldState /
PendingHostResponse / PendingHostMigration counts), then **nine pool
lines**, every one with the same used/max shape (`… pool: %d / %d:`):

1. `CNetworkEntityAreaWorldStateData` (`0xc9f8`)
2. `CNetworkPtFXWorldStateData` hash count (`0xca28`), then its pool line (`0xca50`)
3. `CNetworkCarGenWorldStateData` (`0xca80`)
4. `CNetworkPopGroupOverrideWorldStateData` (`0xcab0`)
5. `CNetworkPopMultiplierAreaWorldStateData` (`0xcae8`)
6. `CNetworkRoadNodeWorldStateData` (`0xcb20`)
7. **`CNetworkRopeWorldStateData` (`0xcb50`)**
8. `CNetworkScenarioBlockingAreaWorldStateData` (`0xcb80`)
9. `CNetworkVehiclePlayerLockingWorldState` (`0xcbc0`)

The twelfth `WorldState` string is a per-entry PtFX detail line (hash,
asset hash, count, duplicate-event count) at `0x141b80000`, in a different
neighbourhood: immediately followed by road-node enable/disable labels and
then rope-object property labels — Script/Network Rope ID, Max/Init/Min
Length, Length Change Rate, Collision On, Breakable, Blocks Peds /
Vehicles / Animals — before the labels switch to vehicle-locking fields.

Absence check: `(Cloth|Fragment|Drawable).*WorldState` matches **0**
strings. There is no cloth- or fragment-WorldState pool line in this
series; rope is the only physics-adjacent pool enumerated there.

### 1.7 Physics packet families (`CPacket*`)

Substring count: 321 entries; 315 are exact `CPacket…` identifiers
(§6.1's figure). Address bands: 14 at `0x141a2fba0`+, **283 in the 64 KiB
band `0x141a3xxxx`**, 24 in a second band at `0x141a8xxxx` (the second band
also holds XML-tag-shaped variants of two destroyed-map-objects packet
names). All packet-family names below are in `.rdata`.

**Rope packets — one contiguous block of 15** at `0x141a320a0`–`0x141a32200`
(`0x10`–`0x20` apart), in address order: `CPacketAddRope`,
`CPacketDeleteRope`, `CPacketAttachRopeToEntity`,
`CPacketAttachEntitiesToRope`, `CPacketDetachRopeFromEntity`,
`CPacketAttachObjectsToRopeArray`, `CPacketPinRope`, `CPacketUnPinRope`,
`CPacketRappelPinRope`, `CPacketLoadRopeData`, `CPacketRopeWinding`,
`CPacketRopeUpdateOrder`, then three `_OLD` variants (`AddRope_OLD`,
`DeleteRope_OLD`, `DetachRopeFromEntity_OLD`) — legacy forms exist only
for the add/delete/detach verbs within this block.

**Glass / fragment / collision packets** sit inside the main band but not
contiguously: `CPacketEntityFragBreakFx` (`0x141a31410`),
`CPacketPtFxFragmentDestroy` (`31460`), `CPacketDecalFragmentDestroy`
(`31480`), `CPacketMiscGlassSmashFx` (`314a0`), `CPacketSmashableExplosion`
(`31870`), `CPacketSmashableCollision` (`31890`),
`CPacketMiscGlassGroundFx` (`31c20`), `CPacketCreateBreakableGlass`
(`31d90`), `CPacketHitGlass` (`31db0`), `CPacketTransferGlass` (`31dc0`),
`CPacketCollisionPlayPacket` (`32308`), `CPacketCollisionUpdatePacket`
(`32328`), `CPacketVehiclePedCollisionPacket` (`326b8`),
`CPacketCreateVehicleGlassComponent` (`32cf0`). Filtered physics-named
packet count (rope 15 + cloth 2 + fragment/frag-break 3 + glass 6 +
collision 4 + entity attach/detach 1) = **31**.

Cloth packets are **not** in the main band: `CPacketClothPieces` is at
`0x141a85a18` in the second band, adjacent to `CPacketWaterFrame`
(`85878`) / `CPacketWaterSimulate` (`85890`); `CPacketPedClothSound` is
the second cloth packet. Water-named packets total 20 unique (including
under-water *stream* packets, whose noun is plausibly audio); there is
**no** buoyancy packet name (`CPacket.*Buoy` = 0).

### 1.8 Cloth / rope / fragment / drawable / buoyancy term families

- `Cloth` (case-sensitive substring): 24 unique, all `.rdata` — including
  `fwClothStore`, `ClothStore`, `CPacketClothPieces`, `CPacketPedClothSound`,
  `customClothCollision`, `clothVertices`, `clothParentMatrix`,
  `common:/data/cloth/`, and texture/material-style names
  (`ped_cloth`, `vehicle_cloth`, …).
- `Rope`: 67 entries / 64 unique raw, but most matches are the substring
  `rope` inside `Property`. Excluding `*ropert*` false positives leaves
  **38** true rope terms, including the 15 packets above, rope-length /
  attach labels (§1.6), `common:/data/ropedata`, `platform:/textures/rope`.
- `Fragment`: 17 unique — `FragmentStore`, the two destroy packets,
  `FRAGMENTFX_BREAK/DESTROY_*_START/END` event labels (decal and PTFX
  pairs), `common:/data/fragment.xml`, `assets:/fragments`.
- `Drawable`: 5 unique — `DrawableStore`, `Drawable`, a drawable-dictionary
  label, `InstanceClothDrawableTask`, and one mangled identifier mentioning
  a drawable type.
- `buoyancy` (case-insensitive): exactly 3 unique, in **two** distinct
  contexts: (a) `buoyancy` (`0x141b13050`) and `chestBuoyancy`
  (`0x141b13080`) inside a dense behaviour-parameter name list (impulse,
  damping, righting, relaxation, surface point/normal, … at `0x10`–`0x18`
  spacing, `0x141b12f58`–`13148`); (b) `buoyancyFactor:` (`0x141bde5f8`)
  inside a colon-suffixed shape-property label list — mass, density,
  angular inertia, inertia box/scale, gravity factor, **buoyancy factor**,
  linear/angular damping variants (`0x141bde580`–`de658`).

## 2. Inferences (separate from observations)

- The §1.1 region is most plausibly **one debug-report text layout** whose
  sections are emitted in address order (system → misc → pools → asset
  stores → packs → streaming → network). String adjacency alone cannot
  prove a single function; with REA xref queries timing out, the emitting
  procedure count is unknown.
- The dense store block (§1.2) is most plausibly a **registry/diagnostic
  enumeration**: the Size/Used header plus the interleaved `%s, %d, %d`
  format fits one line per store (name, size, used). Whether the list
  order is registration order is **not** established.
- The dense and scattered store sets (§1.2–1.3) form six concept pairs
  with different naming styles — `fwClothStore`/`ClothStore`,
  `ptfxAssetStore`/`PtFxAssetStore`, `fwStaticBoundsStore`/`BoundsStore`,
  `MapDataStore`/`fwMapDataStore`, `fwTextStore`/`TextStore`,
  `crFrameFilterDictionaryStore`/`FrameFilterStore` (and
  `StreamedScripts`/`ScriptStore`). Inference: two registration or
  diagnostic contexts use different naming conventions for the same store
  concepts. The dense list is therefore **not** the exhaustive store set.
- Per-request fields (§1.4) suggest a request record carrying integer
  archive id, name id, status, flags, device and a dependents count, with
  requests additionally grouped by indexed loader. This is the *printed*
  shape; the underlying struct/queue data structure is not proven (no
  queue-type name exists in the inventory).
- Mount clusters (§1.5) suggest base packs are mounted first
  (common/platform/audio pack literals precede their `.rpf` paths and
  roots), with `update2` strings listed before `update` strings in both
  the filename and root positions. Inference: update2 likely takes
  precedence over update in the mount order; precedence itself is not
  proven by strings.
- WorldState pools (§1.6) have a uniform used/max diagnostic shape,
  consistent with fixed-capacity pools enumerated for a network debug
  dump. Rope has such a pool; cloth and fragment have none in this series,
  yet all three have packet names (§1.7) — inference: cloth/fragment
  state is replicated by packets rather than by a WorldState pool, while
  rope is both.
- `buoyancyFactor:` (§1.8b) sits among shape mass/inertia/gravity labels,
  consistent with a per-shape physics property; `buoyancy`/`chestBuoyancy`
  (§1.8a) sit among ped behaviour parameters, consistent with a separate
  character-level buoyancy. Both roles are inferences from list context.

## 3. Unknowns / not established

- Procedure clusters, call sites and registration order for every store,
  pool and loader above (REA live queries timed out; 0 clusters obtained).
- Whether the §1.1 diagnostics are produced by one function or several.
- The request-queue data structure, scheduling and device abstraction
  behind the printed fields in §1.4.
- Runtime mount precedence among `common`/`update`/`update2`/`platform`
  roots and DLC packs; strings show candidates, not order of application.
- Any cloth/fragment WorldState replication beyond the packet names.
- Runtime behaviour of any of the above; nothing here was executed.

## 4. Evidence index

| Item | Evidence / source |
|---|---|
| Target identity (SHA-256, PE x86_64) | Live `open_binary` result; notes §1; overview record below |
| String inventory (19,816 / 18,766 unique) | `ev_404523e5a9c52359bf743db7d06ef271a4db5bb0206c1a8fc87937cdfb3316a1` (snapshot record 1 in `.rea-analysis/gta5.snapshot`; local copy `gta5_strings.json`) |
| Segments / procedure & string counts (93,768 / 19,816) | `ev_ddffb22f5daf16644852ffe872ce6a5759ce7e4bf90bdab5c13e81cac759c106` (snapshot record 2; local copy `gta5_overview.json`) |
| Snapshot contains no xref/procedure records | Snapshot structure: `entries` = 0; records are exactly the two above |
| Procedure clusters for this subsystem | **None obtained** — `trace_feature`, `xrefs`, `inspect_address_context`, `search_strings` all `provider_timeout` (330 s) after successful open |
| All counts/addresses in §1 | Recomputed locally from the string-inventory record; segment ranges from the overview record |
