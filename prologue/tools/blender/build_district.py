"""Build the first district beyond the bank street and export it as a v2 manifest.

Run headless from the repository root (Blender 5.2):

    "C:\\Program Files\\Blender Foundation\\Blender 5.2\\blender.exe" ^
        --background --factory-startup ^
        --python prologue/tools/blender/build_district.py -- ^
        --out prologue/assets/generated/district

What the script does
--------------------
1. Rebuilds the shipped bank street with ``build_level.py``'s own builders
   (the same coordinate table as ``prologue/src/level.rs``) and puts it in
   sector ``bank_street``.  A connector road continues the street from
   ``ROAD_END_Z`` to the district's north edge (z = -450, the exact south edge
   of the street's snow plane) so the two areas share one continuous pavement.
2. Authors three new sectors south of it - ``district_gate``,
   ``district_market`` and ``district_yard`` - from primitives only: a
   north-south avenue, three cross streets, sidewalks, kerbs, snow banks,
   buildings, street lamps, parked cars and trees.  No external asset is read.
3. Exports one ground/road GLB per sector plus a small shared prop kit
   (``kit_building``, ``kit_lamp``, ``kit_car``, ``kit_tree``,
   ``kit_barrier``); every kit placement is a v2 static object with a
   ``transform``, so the manifest exercises translation, ``rotation_y`` and
   non-uniform scale.
4. Authors three enterable interiors - a corner shop, a police station and a
   safehouse - as separate sectors in an annex butted against the district's
   east edge (the shared face is a touching envelope, which the loader's
   disjointness rule allows).  Each room has floor/ceiling/walls, furniture
   with colliders, a front-door collider tagged ``door`` and a two-way portal
   pair linking it to the street.  The manifest declares them in its
   ``interiors`` block, so ``load_district_with_interiors_from_json`` returns a
   populated ``InteriorSet`` (``prologue/src/interiors.rs``).
5. Writes a revision-2 ``level.json`` with sector metadata, spawn points,
   portals, interiors and the road/sidewalk graphs.  The engine reads it with
   ``load_district_from_json`` (``prologue/src/level_data.rs``).

The output is an alternate Prologue assets root::

    prologue/assets/generated/district/generated/level.json
    prologue/assets/generated/district/generated/*.glb

so it loads without touching the shipped manifest::

    cargo run -p ferge-prologue -- --assets prologue/assets/generated/district --no-audio

Every sector stays inside its own z slice (sectors touch, never overlap), which
is what the loader's disjointness rule requires.  The export is deterministic:
running it twice produces byte-identical GLBs and manifest.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path

import bpy
from mathutils import Vector  # noqa: F401  (kept for parity with build_level)

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import build_level as street  # noqa: E402
from build_level import Builder  # noqa: E402

UP = (0.0, 1.0, 0.0)

# ---------------------------------------------------------------------------
# District layout (engine frame: +X right, +Y up, +Z forward/north)
# ---------------------------------------------------------------------------

#: The bank street's snow plane and ground collider end exactly here.
DISTRICT_START_Z = -450.0
#: South edge of the district.
DISTRICT_END_Z = -690.0
#: Half width of the district's ground slab.
DISTRICT_HALF_WIDTH = 130.0

#: Half width of the north-south avenue (the street's road is 12 m half too).
AVENUE_HALF_WIDTH = 12.0
#: Outer edge of the avenue sidewalks.
SIDEWALK_OUTER = 18.0
#: Half width of a cross street.
CROSS_HALF_WIDTH = 6.0
#: Cross-street centre lines; each lies well inside one sector and on an
#: avenue graph node (the avenue runs in 20 m steps from -450).
CROSS_STREETS = (-510.0, -590.0, -670.0)

#: Sector boundaries, north to south: gate, market, yard.
SECTOR_SPLITS = (DISTRICT_START_Z, -555.0, -635.0, DISTRICT_END_Z)
SECTOR_NAMES = ("district_gate", "district_market", "district_yard")

#: Kit canonical sizes; placements scale them.
BUILDING_WIDTH = 10.0
BUILDING_DEPTH = 8.0
BUILDING_HEIGHT = 8.0

#: Enterable interiors live in an annex butted against the district's east
#: edge.  The room floor starts exactly at the ground slab's edge (x = 130),
#: so the two sector envelopes share a face but never overlap - the loader
#: allows touching partitions and rejects strict overlap.
INTERIOR_X0 = DISTRICT_HALF_WIDTH
#: Room footprint and height.
INTERIOR_ROOM_WIDTH = 20.0
INTERIOR_ROOM_DEPTH = 12.0
INTERIOR_HEIGHT = 4.0
#: Wall thickness and the half width of the front-door gap.
INTERIOR_WALL = 0.3
INTERIOR_DOOR_HALF = 1.1
#: Door leaf height (the collider is this tall).
INTERIOR_DOOR_HEIGHT = 2.4

#: One enterable interior per spec.  ``street`` names the district sector the
#: inbound portal lives in; ``z`` is the room centre and the portal line.
INTERIOR_SPECS = (
    {
        "id": "shop",
        "name": "Corner Shop",
        "sector": "interior_shop",
        "street": "district_gate",
        "z": -475.0,
        "door_id": 11,
    },
    {
        "id": "police",
        "name": "Police Station",
        "sector": "interior_police",
        "street": "district_market",
        "z": -580.0,
        "door_id": 12,
    },
    {
        "id": "safehouse",
        "name": "Safehouse",
        "sector": "interior_safehouse",
        "street": "district_yard",
        "z": -660.0,
        "door_id": 13,
    },
)

#: Facade sign colours, one per interior.
INTERIOR_SIGNS = {
    "shop": street.SIGN_FACE,
    "police": (0.18, 0.30, 0.55, 1.0),
    "safehouse": (0.24, 0.42, 0.26, 1.0),
}


# ---------------------------------------------------------------------------
# Manifest helpers
# ---------------------------------------------------------------------------


def static_object(name, glb, texture="snow", metallic=0.05, roughness=0.85, env_mode=1, transform=None):
    entry = {
        "name": name,
        "glb": glb,
        "texture": texture,
        "metallic": metallic,
        "roughness": roughness,
        "env_mode": env_mode,
    }
    if transform is not None:
        entry["transform"] = transform
    return entry


def placed(x, z, yaw=0.0, scale=(1.0, 1.0, 1.0)):
    """A transform that stands a kit at (x, z) on the ground."""
    return {
        "translation": [float(x), 0.0, float(z)],
        "rotation_y": float(yaw),
        "scale": [float(scale[0]), float(scale[1]), float(scale[2])],
    }


class SectorPlan:
    """One sector's geometry, colliders and metadata before it is written."""

    def __init__(self, name: str, z0: float, z1: float) -> None:
        #: North (less negative) and south edges; z0 > z1.
        self.name = name
        self.z0 = z0
        self.z1 = z1
        self.block = Builder()
        self.objects: list = []
        self.colliders: list = []
        self.markers: list = []
        self.spawns: list = []
        self.portals: list = []
        #: Material of this sector's own GLB batch (the loader's texture slot).
        self.texture = "snow"
        self.metallic = 0.05
        self.roughness = 0.85
        self.env_mode = 1

    def mid(self) -> float:
        return (self.z0 + self.z1) * 0.5

    def half_depth(self) -> float:
        return (self.z0 - self.z1) * 0.5

    def inside(self, z: float, margin: float = 0.0) -> bool:
        return self.z1 + margin <= z <= self.z0 - margin


# ---------------------------------------------------------------------------
# Prop kits (authored once, placed many times through manifest transforms)
# ---------------------------------------------------------------------------


def building_kit() -> Builder:
    """A 10 x 8 m footprint, 8 m tall block with a snow roof and windows."""
    m = Builder()
    hw, hd = BUILDING_WIDTH * 0.5, BUILDING_DEPTH * 0.5
    h = BUILDING_HEIGHT
    m.box((0.0, h * 0.5, 0.0), (hw, h * 0.5, hd), street.BRICK)
    m.box((0.0, 0.35, 0.0), (hw + 0.12, 0.08, hd + 0.12), street.STONE)
    m.box((0.0, h + 0.15, 0.0), (hw + 0.30, 0.15, hd + 0.30), street.ROOF)
    m.box((0.0, h + 0.36, 0.0), (hw + 0.40, 0.06, hd + 0.40), street.SNOW_BRIGHT)
    for row in range(2):
        y = 2.2 + row * 2.6
        for col in (-1, 0, 1):
            x = col * 2.6
            m.box((x, y, hd + 0.04), (0.75, 0.85, 0.04), street.WINDOW_GLASS)
            m.box((x, y - 0.95, hd + 0.06), (0.85, 0.08, 0.06), street.STONE)
            m.box((x, y, -hd - 0.04), (0.75, 0.85, 0.04), street.WINDOW_GLASS)
        for side in (-1, 1):
            m.box((side * (hw + 0.04), y, 0.0), (0.04, 0.85, 2.0), street.WINDOW_GLASS)
    return m


def lamp_kit() -> Builder:
    m = Builder()
    m.box((0.0, 0.08, 0.0), (0.16, 0.08, 0.16), street.STONE)
    m.cylinder((0.0, 0.0, 0.0), (0.0, 6.0, 0.0), 0.09, 0.07, 8, street.ROOF)
    m.cylinder((0.0, 5.9, 0.0), (1.3, 6.05, 0.0), 0.06, 0.05, 6, street.ROOF)
    m.box((1.5, 6.0, 0.0), (0.22, 0.10, 0.18), (1.0, 0.86, 0.58, 1.0))
    return m


def car_kit() -> Builder:
    m = Builder()
    colour = street.PARKED_CARS[0]
    m.box((0.0, 0.55, 0.0), (0.95, 0.42, 2.1), colour)
    m.box((0.0, 1.02, 0.1), (0.88, 0.34, 1.2), street.CAR_GLASS)
    m.box((0.0, 1.32, 0.1), (0.90, 0.10, 1.24), colour)
    m.box((0.0, 1.42, 0.05), (0.86, 0.06, 1.15), street.SNOW_BRIGHT)
    for sx in (-0.8, 0.8):
        for sz in (-1.3, 1.3):
            m.box((sx, 0.3, sz), (0.12, 0.3, 0.35), (0.10, 0.10, 0.11, 1.0))
    return m


def tree_kit() -> Builder:
    m = Builder()
    m.cylinder((0.0, 0.0, 0.0), (0.0, 2.2, 0.0), 0.16, 0.10, 6, street.SLEEPER)
    m.cylinder((0.0, 2.0, 0.0), (0.0, 4.2, 0.0), 0.9, 0.12, 6, (0.24, 0.30, 0.24, 1.0))
    m.cylinder((0.0, 3.4, 0.0), (0.0, 5.2, 0.0), 0.6, 0.08, 6, (0.28, 0.34, 0.27, 1.0))
    m.box((0.0, 2.4, 0.0), (0.7, 0.05, 0.7), street.SNOW_BRIGHT)
    return m


def barrier_kit() -> Builder:
    m = Builder()
    m.box((0.0, 0.55, 0.0), (1.4, 0.25, 0.06), street.BARRIER)
    m.box((0.0, 0.85, 0.0), (1.4, 0.08, 0.06), street.BARRIER_WHITE)
    for side in (-1.0, 1.0):
        m.box((side * 1.25, 0.35, 0.0), (0.12, 0.35, 0.30), (0.30, 0.30, 0.32, 1.0))
        m.box((side * 1.25, 0.05, 0.0), (0.30, 0.05, 0.50), (0.20, 0.20, 0.21, 1.0))
    return m


# ---------------------------------------------------------------------------
# The bank street sector (rebuilt with build_level.py's builders)
# ---------------------------------------------------------------------------


def build_street_connector(m: Builder, colliders: list) -> None:
    """Continues the street's road and sidewalks down to the district edge."""
    z0, z1 = street.ROAD_END_Z, DISTRICT_START_Z
    m.plane(
        (-AVENUE_HALF_WIDTH, 0.0, z0),
        (AVENUE_HALF_WIDTH, 0.0, z0),
        (AVENUE_HALF_WIDTH, 0.0, z1),
        (-AVENUE_HALF_WIDTH, 0.0, z1),
        UP,
        street.TARMAC,
    )
    z = z0 - 4.0
    while z > z1 + 2.0:
        m.box((0.0, 0.012, z), (0.16, 0.008, 1.4), street.LANE_LINE)
        z -= 8.0
    mid = (z0 + z1) * 0.5
    half = (z0 - z1) * 0.5
    for side in (-1.0, 1.0):
        m.plane(
            (side * AVENUE_HALF_WIDTH, 0.01, z0),
            (side * SIDEWALK_OUTER, 0.01, z0),
            (side * SIDEWALK_OUTER, 0.01, z1),
            (side * AVENUE_HALF_WIDTH, 0.01, z1),
            UP,
            street.SNOW_DIRTY,
        )
        colliders.append(
            {"center": [side * 14.0, 0.09, mid], "half_extents": [2.0, 0.09, half], "tag": "floor"}
        )


def export_bank_street(out_dir: Path, exporter) -> tuple:
    """Rebuilds the shipped street exactly as build_level.py's main() does."""
    colliders: list = []
    bank, street_b, props, train, door = Builder(), Builder(), Builder(), Builder(), Builder()

    street.build_bank_interior(bank, colliders)
    street.build_bank_exterior(bank, street_b, colliders)
    street.build_street(street_b, props, colliders)
    street.build_town(street_b, colliders)
    street.build_train_crossing(street_b, props, train, colliders)
    street.build_vault_door(props, door, colliders)
    street.build_street_props(props, colliders)

    connector = Builder()
    build_street_connector(connector, colliders)

    groups = [
        ("level_bank", bank, "bank", 0.10, 0.72, 2),
        ("level_street", street_b, "snow", 0.02, 0.90, 1),
        ("level_props", props, "snow", 0.45, 0.50, 1),
        ("level_train", train, "snow", 0.55, 0.42, 1),
        ("vault_door", door, "bank", 0.65, 0.35, 2),
        ("street_connector", connector, "snow", 0.02, 0.90, 1),
    ]

    objects = []
    for name, builder, texture, metallic, roughness, env_mode in groups:
        if not builder.tris:
            continue
        street.export_group(name, builder, out_dir, exporter)
        objects.append(static_object(name, f"{name}.glb", texture, metallic, roughness, env_mode))

    for i, (pos, _value) in enumerate(street.CASH_PILES):
        pile = Builder()
        street.build_cash_pile(pile, pos)
        name = f"cash_{i}"
        street.export_group(name, pile, out_dir, exporter)
        objects.append(static_object(name, f"{name}.glb", "bank", 0.05, 0.75, 2))

    return objects, colliders, street.markers()


# ---------------------------------------------------------------------------
# District sectors
# ---------------------------------------------------------------------------


def build_sector_block(plan: SectorPlan) -> None:
    """Ground, avenue, sidewalks, kerbs, cross street and snow banks."""
    z0, z1 = plan.z0, plan.z1
    hw = DISTRICT_HALF_WIDTH

    # Snow ground (visual) over a walkable floor slab whose top is y = 0,
    # the same surface the bank street's snow plane provides.
    plan.block.plane(
        (-hw, -0.02, z0), (hw, -0.02, z0), (hw, -0.02, z1), (-hw, -0.02, z1), UP, street.SNOW
    )
    plan.colliders.append(
        {
            "center": [0.0, -0.5, plan.mid()],
            "half_extents": [hw, 0.5, plan.half_depth()],
            "tag": "floor",
        }
    )

    # Avenue.
    aw = AVENUE_HALF_WIDTH
    plan.block.plane((-aw, 0.0, z0), (aw, 0.0, z0), (aw, 0.0, z1), (-aw, 0.0, z1), UP, street.TARMAC)
    z = z0 - 4.0
    while z > z1 + 2.0:
        plan.block.box((0.0, 0.012, z), (0.16, 0.008, 1.4), street.LANE_LINE)
        z -= 8.0

    # Sidewalks and kerb strips (floor colliders, top y = 0.18 like the street).
    for side in (-1.0, 1.0):
        x0 = side * aw
        x1 = side * SIDEWALK_OUTER
        lo_x, hi_x = min(x0, x1), max(x0, x1)
        plan.block.plane(
            (lo_x, 0.01, z0), (hi_x, 0.01, z0), (hi_x, 0.01, z1), (lo_x, 0.01, z1), UP,
            street.SNOW_DIRTY,
        )
        plan.colliders.append(
            {
                "center": [side * 14.0, 0.09, plan.mid()],
                "half_extents": [2.0, 0.09, plan.half_depth()],
                "tag": "floor",
            }
        )

    # Cross streets (only the ones inside this sector).
    for cross in CROSS_STREETS:
        if plan.inside(cross, CROSS_HALF_WIDTH + 1.0):
            plan.block.plane(
                (-hw, 0.002, cross + CROSS_HALF_WIDTH),
                (hw, 0.002, cross + CROSS_HALF_WIDTH),
                (hw, 0.002, cross - CROSS_HALF_WIDTH),
                (-hw, 0.002, cross - CROSS_HALF_WIDTH),
                UP,
                street.TARMAC,
            )

    # Dirty snow banks between the sidewalk and the blocks.
    z = z0 - 3.0
    while z > z1 + 3.0:
        height = 0.55 + abs(math.sin(z * 0.37)) * 0.25
        plan.block.ridge((21.5, 0.0, z), 2.4, 1.4, height, False, 4, street.SNOW_DIRTY)
        plan.block.ridge((-21.5, 0.0, z), 2.4, 1.4, height * 0.9, False, 4, street.SNOW_DIRTY)
        z -= 7.0


def build_gate_arch(plan: SectorPlan) -> None:
    """A stone entrance arch over the avenue at the district's north edge."""
    z = plan.z0 - 5.0
    for side in (-1.0, 1.0):
        x = side * 15.0
        plan.block.box((x, 3.0, z), (0.5, 3.0, 0.5), street.STONE)
        plan.colliders.append(
            {"center": [x, 3.0, z], "half_extents": [0.5, 3.0, 0.5], "tag": "solid"}
        )
    plan.block.box((0.0, 6.2, z), (15.5, 0.4, 0.5), street.STONE)


def place_buildings(plan: SectorPlan) -> None:
    """Rows of scaled building-kit placements, clear of the avenue and cross streets."""
    index = 0
    z = plan.z0 - 12.0
    while z > plan.z1 + 12.0:
        near_cross = any(abs(z - cross) < 14.0 for cross in CROSS_STREETS)
        if not near_cross:
            for side in (-1.0, 1.0):
                for offset in (46.0, 92.0):
                    width = 14.0 + 4.0 * abs(math.sin(z * 0.11 + offset * 0.7))
                    depth = 10.0
                    height = 7.0 + 5.0 * abs(math.sin(z * 0.07 + offset * 0.31))
                    x = side * offset
                    # Footprint must stay inside this sector and off the road.
                    if not plan.inside(z - depth * 0.5, 2.0) or not plan.inside(z + depth * 0.5, 2.0):
                        continue
                    if abs(x) - width * 0.5 < SIDEWALK_OUTER + 2.0:
                        continue
                    plan.objects.append(
                        static_object(
                            f"building_{index}",
                            "kit_building.glb",
                            metallic=0.08,
                            roughness=0.82,
                            transform=placed(
                                x,
                                z,
                                yaw=0.0,
                                scale=(
                                    width / BUILDING_WIDTH,
                                    height / BUILDING_HEIGHT,
                                    depth / BUILDING_DEPTH,
                                ),
                            ),
                        )
                    )
                    plan.colliders.append(
                        {
                            "center": [x, height * 0.5, z],
                            "half_extents": [width * 0.5, height * 0.5, depth * 0.5],
                            "tag": "solid",
                        }
                    )
                    index += 1
        z -= 28.0


def place_props(plan: SectorPlan) -> None:
    """Street lamps, parked cars and trees, each with a matching collider."""
    z = plan.z0 - 8.0
    lamp = 0
    while z > plan.z1 + 8.0:
        side = -1.0 if lamp % 2 == 0 else 1.0
        x = side * 16.0
        # The kit's arm points +X; the east sidewalk mirrors it.
        yaw = 0.0 if side < 0.0 else math.pi
        plan.objects.append(
            static_object(f"lamp_{lamp}", "kit_lamp.glb", transform=placed(x, z, yaw=yaw))
        )
        plan.colliders.append(
            {"center": [x, 3.0, z], "half_extents": [0.15, 3.0, 0.15], "tag": "solid"}
        )
        z -= 24.0
        lamp += 1

    z = plan.z0 - 20.0
    car = 0
    while z > plan.z1 + 10.0:
        side = 1.0 if car % 2 == 0 else -1.0
        x = side * 15.2
        yaw = 0.0 if car % 2 == 0 else math.pi
        plan.objects.append(
            static_object(f"car_{car}", "kit_car.glb", metallic=0.35, roughness=0.45,
                          transform=placed(x, z, yaw=yaw))
        )
        plan.colliders.append(
            {"center": [x, 0.8, z], "half_extents": [1.0, 0.8, 2.2], "tag": "solid"}
        )
        z -= 40.0
        car += 1

    z = plan.z0 - 24.0
    tree = 0
    while z > plan.z1 + 10.0:
        for side in (-1.0, 1.0):
            x = side * 70.0
            scale = 0.8 + 0.4 * abs(math.sin(z * 0.13 + x))
            plan.objects.append(
                static_object(
                    f"tree_{tree}",
                    "kit_tree.glb",
                    transform=placed(x, z, scale=(scale, scale, scale)),
                )
            )
            plan.colliders.append(
                {"center": [x, 2.5 * scale, z], "half_extents": [0.2, 2.5 * scale, 0.2],
                 "tag": "solid"}
            )
            tree += 1
        z -= 32.0


def plan_metadata(bank_portals: list, plans: list) -> None:
    """Spawns, markers and portals; every portal target is a real sector."""
    gate, market, yard = plans

    bank_portals.append(
        {"name": "portal_bank_to_district", "from": [0.0, 0.0, -448.0],
         "to": [0.0, 0.0, -452.0], "target": gate.name, "radius": 4.0}
    )

    gate.portals += [
        {"name": "portal_district_to_bank", "from": [0.0, 0.0, -452.0],
         "to": [0.0, 0.0, -448.0], "target": "bank_street", "radius": 4.0},
        {"name": "portal_gate_to_market", "from": [0.0, 0.0, -553.0],
         "to": [0.0, 0.0, -557.0], "target": market.name, "radius": 3.0},
    ]
    market.portals += [
        {"name": "portal_market_to_gate", "from": [0.0, 0.0, -557.0],
         "to": [0.0, 0.0, -553.0], "target": gate.name, "radius": 3.0},
        {"name": "portal_market_to_yard", "from": [0.0, 0.0, -633.0],
         "to": [0.0, 0.0, -637.0], "target": yard.name, "radius": 3.0},
    ]
    yard.portals.append(
        {"name": "portal_yard_to_market", "from": [0.0, 0.0, -637.0],
         "to": [0.0, 0.0, -633.0], "target": market.name, "radius": 3.0}
    )

    gate.markers.append(
        {"name": "district_gate_waypoint", "kind": "waypoint", "pos": [0.0, 0.0, -470.0],
         "radius": 2.0}
    )
    gate.spawns += [
        {"name": "district_player_spawn", "kind": "player", "pos": [0.0, 0.0, -456.0],
         "yaw": math.pi},
        {"name": "district_vehicle_spawn", "kind": "vehicle", "pos": [-6.0, 0.0, -462.0],
         "yaw": math.pi},
    ]
    market.markers.append(
        {"name": "district_market_pickup", "kind": "pickup", "pos": [-40.0, 0.5, -590.0],
         "radius": 1.5, "value": 2500.0}
    )
    market.spawns.append(
        {"name": "district_police_spawn", "kind": "police", "pos": [0.0, 0.0, -590.0]}
    )
    yard.markers.append(
        {"name": "district_yard_trigger", "kind": "trigger", "pos": [0.0, 0.0, -680.0],
         "radius": 6.0}
    )
    yard.spawns.append(
        {"name": "district_companion_spawn", "kind": "companion", "pos": [4.0, 0.0, -660.0]}
    )


# ---------------------------------------------------------------------------
# Enterable interiors
# ---------------------------------------------------------------------------


class InteriorPlan(SectorPlan):
    """One enterable room: a sector with a front door and two-way portals."""

    def __init__(self, spec: dict) -> None:
        half = INTERIOR_ROOM_DEPTH * 0.5
        super().__init__(spec["sector"], spec["z"] + half, spec["z"] - half)
        self.interior_id = spec["id"]
        self.interior_name = spec["name"]
        self.street_sector = spec["street"]
        self.door_id = spec["door_id"]
        #: Manifest door entries; each ``collider`` is local to this sector.
        self.doors: list = []
        # Interiors use the bank texture slot: warm plaster, not snow.
        self.texture = "bank"
        self.metallic = 0.15
        self.roughness = 0.65
        self.env_mode = 2


def _box_with_collider(plan, center, half, colour, tag="solid", **extra) -> None:
    """Draws a box and records the matching collider (same centre/extents)."""
    plan.block.box(center, half, colour)
    collider = {
        "center": [float(center[0]), float(center[1]), float(center[2])],
        "half_extents": [float(half[0]), float(half[1]), float(half[2])],
        "tag": tag,
    }
    collider.update(extra)
    plan.colliders.append(collider)


def furnish_shop(plan: InteriorPlan, xc: float, zc: float, hd: float) -> None:
    """A sales counter and a stocked shelf wall."""
    m = plan.block
    _box_with_collider(plan, (xc + 2.0, 0.55, zc + 2.0), (3.5, 0.55, 0.5), street.COUNTER)
    m.box((xc + 2.0, 1.13, zc + 2.0), (3.6, 0.06, 0.6), street.COUNTER_TOP)
    m.box((xc + 2.0, 0.7, zc + 2.0), (0.5, 0.2, 0.52), street.GLASS)  # till window
    _box_with_collider(
        plan, (INTERIOR_X0 + INTERIOR_ROOM_WIDTH - 1.2, 1.0, zc),
        (0.5, 1.0, hd - 1.5), street.TRIM,
    )
    for row in range(2):
        y = 0.45 + row * 0.85
        for col in range(-2, 3):
            colour = street.PARKED_CARS[(row + col) % len(street.PARKED_CARS)]
            m.box((INTERIOR_X0 + INTERIOR_ROOM_WIDTH - 1.65, y, zc + col * 1.5),
                  (0.28, 0.16, 0.45), colour)


def furnish_police(plan: InteriorPlan, xc: float, zc: float, hd: float) -> None:
    """A duty desk, a filing wall and a holding bench."""
    m = plan.block
    _box_with_collider(plan, (xc - 1.0, 0.5, zc + 2.5), (2.5, 0.5, 1.0), street.COUNTER)
    m.box((xc - 1.0, 1.03, zc + 2.5), (2.6, 0.05, 1.1), street.COUNTER_TOP)
    _box_with_collider(
        plan, (INTERIOR_X0 + INTERIOR_ROOM_WIDTH - 1.0, 1.1, zc - 2.0),
        (0.4, 1.1, 2.2), street.DARK_STEEL,
    )
    for row in range(3):
        m.box((INTERIOR_X0 + INTERIOR_ROOM_WIDTH - 1.45, 0.5 + row * 0.65, zc - 2.0),
              (0.06, 0.22, 1.9), street.STEEL)
    _box_with_collider(plan, (xc + 1.0, 0.4, zc - 4.0), (3.0, 0.4, 0.5), street.SLEEPER)
    m.box((xc + 1.0, 0.85, zc - 4.0), (3.1, 0.05, 0.6), street.STONE)


def furnish_safehouse(plan: InteriorPlan, xc: float, zc: float, hd: float) -> None:
    """A bed, a table and a rug."""
    m = plan.block
    _box_with_collider(plan, (xc + 3.0, 0.35, zc - 3.5), (2.0, 0.35, 1.2), street.SLEEPER)
    m.box((xc + 3.0, 0.75, zc - 3.5), (1.9, 0.08, 1.1), street.SNOW_BRIGHT)  # mattress
    _box_with_collider(plan, (xc - 2.0, 0.45, zc + 3.0), (1.2, 0.45, 0.8), street.COUNTER)
    m.box((xc - 2.0, 0.93, zc + 3.0), (1.3, 0.05, 0.9), street.COUNTER_TOP)
    m.plane(
        (xc - 4.0, 0.02, zc - 1.0),
        (xc + 2.0, 0.02, zc - 1.0),
        (xc + 2.0, 0.02, zc + 1.0),
        (xc - 4.0, 0.02, zc + 1.0),
        UP,
        (0.42, 0.20, 0.18, 1.0),
    )


FURNISHERS = {
    "shop": furnish_shop,
    "police": furnish_police,
    "safehouse": furnish_safehouse,
}


def build_interior(plan: InteriorPlan) -> None:
    """Floor, ceiling, walls around a front door, the door collider, furniture."""
    m = plan.block
    zc = plan.mid()
    x0 = INTERIOR_X0
    x1 = x0 + INTERIOR_ROOM_WIDTH
    xc = (x0 + x1) * 0.5
    hw = INTERIOR_ROOM_WIDTH * 0.5
    hd = INTERIOR_ROOM_DEPTH * 0.5
    h = INTERIOR_HEIGHT
    wall = INTERIOR_WALL

    # Floor top at y = 0, the street's walking surface.  It butt-joins the
    # district ground slab at x = 130: touching envelopes, no overlap.
    _box_with_collider(plan, (xc, -0.25, zc), (hw, 0.25, hd), street.BANK_FLOOR, tag="floor")
    _box_with_collider(plan, (xc, h + 0.15, zc), (hw, 0.15, hd), street.BANK_CEILING)

    # East, north and south walls.
    _box_with_collider(plan, (x1 - wall * 0.5, h * 0.5, zc), (wall * 0.5, h * 0.5, hd), street.BANK_WALL)
    _box_with_collider(plan, (xc, h * 0.5, zc + hd - wall * 0.5), (hw, h * 0.5, wall * 0.5), street.BANK_WALL)
    _box_with_collider(plan, (xc, h * 0.5, zc - hd + wall * 0.5), (hw, h * 0.5, wall * 0.5), street.BANK_WALL)

    # West facade, split around the front-door gap.
    segment = (hd - INTERIOR_DOOR_HALF) * 0.5
    for sign in (-1.0, 1.0):
        z = zc + sign * (INTERIOR_DOOR_HALF + segment)
        _box_with_collider(plan, (x0 + wall * 0.5, h * 0.5, z), (wall * 0.5, h * 0.5, segment), street.BANK_WALL)

    # The front door: a `door` collider the interior runtime opens by name.
    # Its index is recorded now, before furniture, so the manifest entry is
    # local to this sector's colliders array.
    plan.doors.append({"name": "front", "sector": plan.name, "collider": len(plan.colliders)})
    _box_with_collider(
        plan,
        (x0 + wall * 0.5, INTERIOR_DOOR_HEIGHT * 0.5, zc),
        (wall * 0.5, INTERIOR_DOOR_HEIGHT * 0.5, INTERIOR_DOOR_HALF),
        street.TRIM,
        tag="door",
        id=plan.door_id,
    )

    # Sign on the back wall (kept off the shared x = 130 face: any vertex west
    # of it would strictly overlap the district sector's envelope).
    m.box((x1 - wall - 0.06, h - 0.8, zc), (0.06, 0.4, INTERIOR_DOOR_HALF + 0.5),
          INTERIOR_SIGNS[plan.interior_id])

    FURNISHERS[plan.interior_id](plan, xc, zc, hd)


def plan_interior_portals(street_plans: dict, interior_plans: list) -> None:
    """Two-way portal pairs between each street sector and its interior.

    The arrival point is the exit portal's ``from``, so the arrival portal is
    latched on arrival and cannot bounce the player straight back out.
    """
    for plan in interior_plans:
        street_plan = street_plans[plan.street_sector]
        zc = plan.mid()
        outside = [INTERIOR_X0 - 2.0, 0.0, zc]
        inside = [INTERIOR_X0 + 4.0, 0.0, zc]
        street_plan.portals.append(
            {
                "name": f"portal_street_to_{plan.interior_id}",
                "from": outside,
                "to": inside,
                "target": plan.name,
                "radius": 2.5,
            }
        )
        plan.portals.append(
            {
                "name": f"portal_{plan.interior_id}_to_street",
                "from": inside,
                "to": outside,
                "target": street_plan.name,
                "radius": 2.5,
            }
        )


# ---------------------------------------------------------------------------
# Road and sidewalk graphs
# ---------------------------------------------------------------------------


def road_graph() -> dict:
    nodes = []
    edges = []
    avenue = []
    z = DISTRICT_START_Z
    while z >= DISTRICT_END_Z:
        name = f"ave_{abs(int(z))}"
        nodes.append({"name": name, "pos": [0.0, 0.0, z]})
        avenue.append(name)
        z -= 20.0
    for pair in zip(avenue, avenue[1:]):
        edges.append({"from": pair[0], "to": pair[1], "width": 24.0})

    for cross in CROSS_STREETS:
        junction = f"ave_{abs(int(cross))}"
        for side, label in ((-1.0, "w"), (1.0, "e")):
            previous = junction
            for x in (40.0, 80.0, 120.0):
                name = f"cross_{abs(int(cross))}_{label}_{int(x)}"
                nodes.append({"name": name, "pos": [side * x, 0.0, cross]})
                edges.append({"from": previous, "to": name, "width": 12.0})
                previous = name
    return {"nodes": nodes, "edges": edges}


def sidewalk_graph() -> dict:
    nodes = []
    edges = []
    for side, label in ((-1.0, "w"), (1.0, "e")):
        previous = None
        z = DISTRICT_START_Z
        while z >= DISTRICT_END_Z:
            name = f"walk_{label}_{abs(int(z))}"
            nodes.append({"name": name, "pos": [side * 16.0, 0.0, z]})
            if previous is not None:
                edges.append({"from": previous, "to": name})
            previous = name
            z -= 20.0
    return {"nodes": nodes, "edges": edges}


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def parse_args() -> argparse.Namespace:
    argv = sys.argv
    argv = argv[argv.index("--") + 1:] if "--" in argv else []
    parser = argparse.ArgumentParser(description="Build the first district beyond the bank street")
    parser.add_argument("--out", default="prologue/assets/generated/district")
    return parser.parse_args(argv)


def main() -> int:
    args = parse_args()
    repo_root = Path(__file__).resolve().parents[3]
    out_root = (repo_root / args.out).resolve()
    out_dir = out_root / "generated"
    out_dir.mkdir(parents=True, exist_ok=True)

    addon_dir = repo_root / "tools" / "blender_mcp" / "blender_addon"
    if str(addon_dir) not in sys.path:
        sys.path.insert(0, str(addon_dir))
    import ferge_gta_pipeline as exporter  # noqa: E402

    bpy.ops.wm.read_factory_settings(use_empty=True)

    # ---- the bank street, rebuilt from build_level.py --------------------
    bank_objects, bank_colliders, bank_markers = export_bank_street(out_dir, exporter)

    # ---- shared prop kits ------------------------------------------------
    kits = {
        "kit_building": building_kit(),
        "kit_lamp": lamp_kit(),
        "kit_car": car_kit(),
        "kit_tree": tree_kit(),
        "kit_barrier": barrier_kit(),
    }
    for name, builder in kits.items():
        street.export_group(name, builder, out_dir, exporter)

    # ---- district sectors ------------------------------------------------
    plans = [
        SectorPlan(name, z0, z1)
        for name, z0, z1 in zip(SECTOR_NAMES, SECTOR_SPLITS, SECTOR_SPLITS[1:])
    ]
    for plan in plans:
        build_sector_block(plan)
        place_buildings(plan)
        place_props(plan)
    build_gate_arch(plans[0])

    # ---- enterable interiors ---------------------------------------------
    interiors = [InteriorPlan(spec) for spec in INTERIOR_SPECS]
    for plan in interiors:
        build_interior(plan)

    bank_portals: list = []
    plan_metadata(bank_portals, plans)
    plan_interior_portals({plan.name: plan for plan in plans}, interiors)

    # ---- manifest --------------------------------------------------------
    sectors = [
        {
            "name": "bank_street",
            "static_objects": bank_objects,
            "colliders": bank_colliders,
            "markers": bank_markers,
            "spawn_points": [],
            "portals": bank_portals,
        }
    ]
    for plan in plans + interiors:
        name = plan.name
        street.export_group(name, plan.block, out_dir, exporter)
        sectors.append(
            {
                "name": name,
                "static_objects": [
                    static_object(
                        f"{name}_ground",
                        f"{name}.glb",
                        texture=plan.texture,
                        metallic=plan.metallic,
                        roughness=plan.roughness,
                        env_mode=plan.env_mode,
                    )
                ] + plan.objects,
                "colliders": plan.colliders,
                "markers": plan.markers,
                "spawn_points": plan.spawns,
                "portals": plan.portals,
            }
        )

    interior_entries = [
        {
            "id": plan.interior_id,
            "name": plan.interior_name,
            "sectors": [plan.name],
            "doors": plan.doors,
        }
        for plan in interiors
    ]

    manifest = {
        "version": 2,
        "generator": "ferge prologue build_district.py",
        "units": "metres",
        "sectors": sectors,
        "interiors": interior_entries,
        "road_graph": road_graph(),
        "sidewalk_graph": sidewalk_graph(),
    }
    path = out_dir / "level.json"
    path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

    total_objects = sum(len(sector["static_objects"]) for sector in sectors)
    total_colliders = sum(len(sector["colliders"]) for sector in sectors)
    total_portals = sum(len(sector["portals"]) for sector in sectors)
    total_doors = sum(len(entry["doors"]) for entry in interior_entries)
    print(
        f"[district] {len(sectors)} sectors, {total_objects} static objects, "
        f"{total_colliders} colliders, {total_portals} portals, "
        f"{len(interior_entries)} interiors, {total_doors} doors, "
        f"{len(manifest['road_graph']['nodes'])} road nodes, "
        f"{len(manifest['sidewalk_graph']['nodes'])} sidewalk nodes"
    )
    print(f"[district] wrote {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
