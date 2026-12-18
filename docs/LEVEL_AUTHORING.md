# Level authoring

How the Prologue's level is authored in Blender, exported as a manifest, loaded
by the engine and verified. The shipped bank street is one sector of a
revision-2 district; this document is the entry point for adding more.

- Loader: `prologue/src/level_data.rs` (`load_from_json`,
  `load_district_from_json`)
- Data model: `prologue/src/level.rs` (`Level`, `District`, `Sector`, `Portal`,
  `NavGraph`)
- Schema: `prologue/assets/schema/level.schema.json` (revisions 1 and 2)
- Street builder: `prologue/tools/blender/build_level.py`
- District builder: `prologue/tools/blender/build_district.py`

## 1. Coordinate frame and units

Metres, engine frame: **+X right, +Y up, +Z forward** (into the bank). Blender
is Z-up, so the builders keep geometry in engine space and convert once at the
Blender boundary (`to_blender` in `build_level.py`); the exporter maps Blender
`(x, y, z)` back to engine `(x, z, -y)`.

The bank street runs from the bank at `z = 0` south to the train crossing at
`z = -360`; its snow plane ends at `z = -450`. The district continues south from
`z = -450` to `z = -690`.

## 2. Pipeline

```
build_level.py / build_district.py          (Blender, headless)
        │  Builder primitives (boxes, planes, cylinders, ridges)
        ▼
   Blender mesh objects (one per draw group)
        │  ferge_gta_pipeline.export_gta_glb (basis="ferge")
        ▼
   <out>/generated/*.glb  +  level.json      (manifest v1 or v2)
        │  load_from_json / load_district_from_json
        ▼
   Level (flattened)  /  District (Level + sectors + graphs)
        │
        ├─ collision / terrain (prologue/src/collision.rs)
        ├─ streaming (prologue/src/world_stream.rs)
        ├─ navigation (prologue/src/navigator.rs)
        └─ render (prologue/src/render.rs)
```

The GLBs carry positions, normals, tangents, one UV set and per-vertex colours
(`Col`); the engine multiplies the colour into the albedo. The manifest names
the texture slot (`bank`, `snow`, …) and the metallic/roughness/env-mode values
per batch.

## 3. Where the files live

`prologue/assets/generated/` is **gitignored**: it holds machine-generated
output, like the shipped `level.json` and `level_*.glb`. The *source* that
produces it is tracked:

| Path | Tracked | Role |
| --- | --- | --- |
| `prologue/tools/blender/build_level.py` | yes | builds the bank street (v1 manifest) |
| `prologue/tools/blender/build_district.py` | yes | builds the bank street sector + the district (v2 manifest) |
| `prologue/assets/schema/level.schema.json` | yes | manifest schema |
| `prologue/assets/generated/**` | no (gitignored) | exported GLBs and manifests |
| `docs/LEVEL_AUTHORING.md` | yes | this document |

The district fixture is written to an **alternate assets root** so the shipped
level is never touched:

```
prologue/assets/generated/district/
└── generated/
    ├── level.json           revision 2
    ├── level_bank.glb       … the bank street batches
    ├── street_connector.glb
    ├── kit_building.glb     shared prop kits
    ├── kit_lamp.glb
    ├── kit_car.glb
    ├── kit_tree.glb
    ├── kit_barrier.glb
    └── district_*.glb       one ground/road batch per district sector
```

`AssetRoots::resolve` (`prologue/src/assets.rs`) maps `--assets DIR` to
`DIR/generated`, so the fixture loads with:

```powershell
cargo run -p ferge-prologue -- --assets prologue/assets/generated/district --no-audio
```

## 4. Running the exporters

Blender 5.2, headless, from the repository root:

```powershell
# the shipped bank street (writes prologue/assets/generated/level.json, v1)
& 'C:\Program Files\Blender Foundation\Blender 5.2\blender.exe' `
    --background --factory-startup `
    --python prologue/tools/blender/build_level.py -- `
    --assets prologue/assets/local --out prologue/assets/generated

# the district fixture (writes prologue/assets/generated/district/generated/*, v2)
& 'C:\Program Files\Blender Foundation\Blender 5.2\blender.exe' `
    --background --factory-startup `
    --python prologue/tools/blender/build_district.py -- `
    --out prologue/assets/generated/district
```

Both scripts never write outside `--out`, and a failed export leaves the
previous artefacts untouched. The export is deterministic: running
`build_district.py` twice produces byte-identical GLBs and manifest (verified by
hashing all 21 output files of two runs).

`build_district.py` imports `build_level.py` as a module and calls its builders,
so the bank street sector is the exact geometry of the shipped level (same
coordinate table as `prologue/src/level.rs`), not a copy that can drift.

## 5. Manifest revision 2

The schema accepts revision 1 (one street) and revision 2 (a multi-sector
district). Absent `version` means revision 1. Revision 2 shape:

```json
{
  "version": 2,
  "generator": "ferge prologue build_district.py",
  "units": "metres",
  "sectors": [
    {
      "name": "district_gate",
      "static_objects": [
        { "name": "lamp_0", "glb": "kit_lamp.glb", "texture": "snow",
          "transform": { "translation": [16, 0, -456], "rotation_y": 3.14159,
                         "scale": [1, 1, 1] } }
      ],
      "colliders": [
        { "center": [0, -0.5, -502.5], "half_extents": [130, 0.5, 52.5],
          "tag": "floor" }
      ],
      "markers": [
        { "name": "district_gate_waypoint", "kind": "waypoint",
          "pos": [0, 0, -470], "radius": 2 }
      ],
      "spawn_points": [
        { "name": "district_player_spawn", "kind": "player",
          "pos": [0, 0, -456], "yaw": 3.14159 }
      ],
      "portals": [
        { "name": "portal_district_to_bank", "from": [0, 0, -452],
          "to": [0, 0, -448], "target": "bank_street", "radius": 4 }
      ]
    }
  ],
  "road_graph": { "nodes": [ … ], "edges": [ … ] },
  "sidewalk_graph": { "nodes": [ … ], "edges": [ … ] }
}
```

Rules the loader enforces (`load_v2`), rejecting the whole manifest on any
violation:

- `sectors` is a non-empty array; sector names are unique.
- **Sectors are disjoint spatial partitions.** Each sector's envelope is the
  union of *its own* colliders and static vertices. Envelopes may touch but not
  strictly overlap. Put shared ground into per-sector slabs, not one plane
  spanning two sectors.
- Marker names are unique across the district, and a marker radius must be
  positive.
- Spawn-point and portal names are unique; a portal `target` must name a
  sector of the same manifest.
- `interiors` (optional) groups sectors into enterable spaces:
  `{ "id", "name"?, "sectors": [...], "doors": [{ "name", "sector", "collider" }] }`.
  Ids are unique, a sector belongs to at most one interior, at least one portal
  must target one of its sectors, and a door's `collider` is an index into that
  sector's own `colliders` array naming a box tagged `door` or `open_door`.
  `load_district_from_json` ignores the field;
  `load_district_with_interiors_from_json` returns the parsed `InteriorSet`
  (`prologue/src/interiors.rs`).
- `road_graph` / `sidewalk_graph` edges name nodes that the same graph
  declares; no self loops; widths are positive.
- A static object's `glb` must exist next to `level.json`; its optional
  `transform` is baked into the mesh at load time (translation, `rotation_y` in
  radians, positive number or vec3 scale). Unknown transform fields are
  rejected.
- `bounds` is optional. Absent (the default) the level envelope is exactly the
  geometry union; present it must be finite, ordered and contain the geometry,
  and it is then honoured exactly as written.

The `interiors` block is declared beside the sectors:

```json
"interiors": [
  { "id": "bank", "name": "Bank interior", "sectors": ["bank_street"],
    "doors": [{ "name": "vault", "sector": "bank_street", "collider": 3 }] }
]
```

`collider` counts inside that sector's own `colliders` array; the loader
resolves it to a global index in the flattened level.

### The authored interiors

`build_district.py` authors three enterable interiors in an annex attached to
the district's east edge (all at `x = 130 … 150`, floor top `y = 0`):

| Interior id | Name | Sector | Street sector | Room centre (x, z) | Portal pair |
| --- | --- | --- | --- | --- | --- |
| `shop` | Corner Shop | `interior_shop` | `district_gate` | 140, -475 | `portal_street_to_shop` / `portal_shop_to_street` |
| `police` | Police Station | `interior_police` | `district_market` | 140, -580 | `portal_street_to_police` / `portal_police_to_street` |
| `safehouse` | Safehouse | `interior_safehouse` | `district_yard` | 140, -660 | `portal_street_to_safehouse` / `portal_safehouse_to_street` |

Each room is its own sector and GLB batch with floor, ceiling, walls split
around a front door, furniture colliders and one `front` door entry (local
collider 7, tag `door`, ids 11-13). The outbound portal's `from` is the inbound
portal's `to`, so the arrival portal is latched on arrival and cannot bounce the
player straight back out.

Pipeline rules the annex pins:

- The room floor butts against the district ground slab at `x = 130`. The two
  sector envelopes share that face - touching is allowed, strict overlap
  rejects the whole manifest.
- Every interior vertex and collider must stay at `x >= 130`. A facade sign
  protruding 0.1 m west of the shared face made `district_gate` and
  `interior_shop` overlap; signs now sit on the room's back wall.
- Interior sectors are ordinary streaming chunks: the arrival point is a
  different 100 m streaming sector from the street, so a crossing swaps
  residency like the `interiors.rs` fixtures.

Revision 1 keeps its historical leniency (unknown fields ignored, duplicate
marker names kept, procedural fallback for missing pieces) because old
manifests must keep loading unchanged. **A revision-2 district is strict.**

## 6. The shipped district

`build_district.py` authors seven sectors: the four street/district sectors and
three enterable interior rooms.

| Sector | z range | Content |
| --- | --- | --- |
| `bank_street` | -450 … 54 | the shipped bank, street, town, train crossing, cash, vault door; connector road from `z = -390` to `-450` |
| `district_gate` | -555 … -450 | avenue, sidewalks, cross street at `z = -510`, entrance arch, buildings, lamps, cars, trees; portal to the shop |
| `district_market` | -635 … -555 | same, cross street at `z = -590`; portal to the police station |
| `district_yard` | -690 … -635 | same, cross street at `z = -670`; portal to the safehouse |
| `interior_shop` | -481 … -469 | shop room at `x = 130 … 150`: floor/ceiling/walls, front door, counter, stocked shelves |
| `interior_police` | -586 … -574 | police room: front door, duty desk, filing wall, holding bench |
| `interior_safehouse` | -666 … -654 | safehouse room: front door, bed, table, rug |

- The avenue is the street's road continued: 24 m wide (`x = ±12`), sidewalks
  to `x = ±18`, kerb floor colliders at `x = ±14`, snow banks at `x = ±21.5`.
- Buildings are the shared `kit_building.glb` mesh placed with a transform
  (non-uniform scale for width/height/depth) at `x = ±46` and `±92`; each
  placement also authors a matching `solid` collider box.
- Portals chain `bank_street ↔ district_gate ↔ district_market ↔
  district_yard`, and each district sector has a two-way portal into its
  interior room; spawn points cover player, vehicle, police and companion.
- Interiors are separate sectors in the annex east of the district
  (`x = 130 … 150`), declared in the manifest's `interiors` block; see §5.
- `road_graph` follows the avenue in 20 m nodes with cross-street arms;
  `sidewalk_graph` follows both sidewalks.

## 7. Adding a sector

1. In `build_district.py`, add a name to `SECTOR_NAMES` and a boundary to
   `SECTOR_SPLITS` (they must stay the same length as pairs). Boundaries are
   z values; the sector owns `(z0, z1]`-style touching slices.
2. Keep every collider, mesh vertex and kit placement inside the sector's z
   slice (`SectorPlan::inside`). The loader rejects overlapping envelopes.
3. Give it a ground floor slab whose top is `y = 0` so terrain queries and the
   walker agree with the street.
4. Add markers/spawns/portals with district-unique names.
5. Export, then verify (§8).

Interior rooms (§5) are the exception to the z-slice rule: they are separate
sectors outside the district's z slices, kept disjoint by x instead. Butt them
against a district sector's face (touching envelopes) or leave a gap, but never
let a vertex or collider cross into the district's envelope.

## 8. Verification

Schema check (Python with `jsonschema`):

```powershell
python -c "import json; from jsonschema import Draft7Validator; s=json.load(open('prologue/assets/schema/level.schema.json', encoding='utf-8')); m=json.load(open('prologue/assets/generated/district/generated/level.json', encoding='utf-8')); print(len(list(Draft7Validator(s).iter_errors(m))))"
```

Loader and traversal: `prologue/tests/level_tests.rs` already loads
`prologue/assets` through `load_from_json` and holds the street invariants, but
it points at the shipped root and has no district fixture or v2 district test.
The permanent pin for this fixture belongs there (a file W24-23 does not own):

- `district_fixture_loads_through_the_loader` — `load_district_from_json` on
  `prologue/assets/generated/district`, asserting the seven sector names,
  portal targets, spawn points and both graphs;
- `district_fixture_interiors_load` — `load_district_with_interiors_from_json`
  on the same root, asserting the three interior ids (`shop`, `police`,
  `safehouse`), one `front` door each resolving to a `door` collider, and every
  interior's sector reachable through a portal;
- `bank_to_district_is_walkable` — sample the polyline bank hall → bank door →
  street → connector → district avenue every 0.25 m and assert
  `ground_height(p, 0.6)` is `Some` and `point_in_solid` is false at body
  heights 0.3/0.9/1.6 m.

A throwaway copy of the first two tests was run during authoring:
`cargo test -p ferge-prologue --test tmp_w24_23_district -j 2 -- --nocapture`
→ **2 passed** (2,807 walk samples from the bank to `z = -685`).

Until that pin lands, the fixture can be loaded end-to-end with the existing
binary (one frame, exits immediately):

```powershell
cargo run -p ferge-prologue -j 2 -- --assets prologue/assets/generated/district --no-audio --frames 1
# [LEVEL] Loaded Blender-authored level from prologue/assets/generated/district
```

The loader is strict, so "Loaded" also proves the `interiors` block parsed:
a bad door index, an unknown sector or an interior with no inbound portal
would print `level.json rejected (...)` and fall back to the procedural level.

The loader's own revision-2 unit tests:

```powershell
cargo test -p ferge-prologue level_data -j 2
```

## 9. Known gaps (routed, not owned here)

- ~~`load_v2` does not read the revision-1 top-level `camera_paths` or
  `vehicle_paths`.~~ Fixed: both are carried through shared helpers and the
  shipped street's full round trip is pinned
  (`a_shipped_street_manifest_survives_a_v2_round_trip`, `366371c`). Converting
  the shipped `level.json` itself to revision 2 is still a separate decision.
- ~~Nothing consumes `Portal` at runtime yet (interiors and doors are a later
  package).~~ Fixed by `c71f69e`: `InteriorSession`
  (`prologue/src/interiors.rs`) consumes the district portals. Crossings are
  edge-triggered and latched - entering a portal radius crosses once, and the
  arrival portal cannot re-trigger until the player leaves it, so cyclic
  two-way doors do not ping-pong. A crossing swaps the streaming sector
  (`WorldStream`) and makes the owning interior current; `set_door` retags a
  door collider and calls `Navigator::sync`, which updates the baked
  navigation grid incrementally. Pinned by
  `entering_each_interior_swaps_the_streamed_sectors`,
  `a_door_opening_updates_the_nav_grid` and
  `a_smoke_run_walks_into_the_shop_and_back_out`
  (`prologue/src/interiors.rs`).
- The district's own render batching/LOD is `prologue/src/render.rs`'s
  `DistrictScene`; this document only covers authoring and loading.
- Clean-room: the district is authored from primitives only. No GTA V asset is
  read, extracted or copied by `build_district.py`.
