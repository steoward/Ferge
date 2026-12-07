"""Build the Ludendorff 2004 level in Blender and export it for Ferge.

Run headless from the repository root:

    "C:\\Program Files\\Blender Foundation\\Blender 5.2\\blender.exe" ^
        --background --factory-startup ^
        --python prologue/tools/blender/build_level.py -- ^
        --assets prologue/assets/local --out prologue/assets/generated

What the script does
--------------------
1. Resets to an empty factory scene.
2. Builds the bank interior, the bank shell, the street, the town facades,
   the train crossing and the street furniture from the *same coordinate
   table* that ``prologue/src/level.rs`` uses, so the Blender level and the
   procedural fallback are interchangeable.
3. Bakes a material colour per vertex into a ``FLOAT_COLOR`` attribute named
   ``Col`` — the exporter reads that channel and the engine's PBR shader
   multiplies it into the albedo.
4. Groups the geometry into ``level_bank``, ``level_street``,
   ``level_props``, ``level_train`` and the separately removable
   ``vault_door``.
5. Writes one GLB per group through ``ferge_gta_pipeline.export_gta_glb``
   (``basis="ferge"``) and a ``level.json`` manifest that mirrors the
   collider, marker, camera and navigation data of the Rust level.

The script never writes outside ``--out``. When the export fails the previous
artefacts are left untouched, so the game keeps running on whatever it had.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import sys
from pathlib import Path

import bpy
from mathutils import Vector  # noqa: F401  (kept for parity with the exporter)

# ---------------------------------------------------------------------------
# Landmarks — mirror of prologue/src/level.rs
# ---------------------------------------------------------------------------

PLAYER_SPAWN = (0.0, 0.0, 6.0)
TELLER_POS = (0.0, 0.0, 16.0)
VAULT_DOOR_Z = 36.0
CASH_PILES = [
    ((0.0, 0.0, 40.0), 48_500),
    ((-3.2, 0.0, 42.2), 62_400),
    ((3.1, 0.0, 42.6), 68_100),
]

INTERIOR_MIN_X, INTERIOR_MAX_X = -9.0, 9.0
INTERIOR_MIN_Z, INTERIOR_MAX_Z = 0.0, 46.0
CEILING_Y = 5.2

ROAD_HALF_WIDTH = 12.0
ROAD_START_Z = -6.0
ROAD_END_Z = -390.0

SUV_SPAWN = (0.0, 0.40, -50.0)
SUV_SPAWN_YAW = math.pi
TRAIN_CROSSING_Z = -360.0
TRAIN_TRIGGER = (0.0, 0.0, -320.0)
TRAIN_TRIGGER_RADIUS = 14.0

POLICE_ARRIVAL = [
    ((-7.5, 0.0, -14.0), 0.0),
    ((0.0, 0.0, -18.0), 0.0),
    ((7.5, 0.0, -14.0), 0.0),
]
COP_COVER = [
    (-10.0, 0.0, -16.0),
    (-5.0, 0.0, -21.0),
    (0.0, 0.0, -24.0),
    (5.5, 0.0, -20.0),
    (10.5, 0.0, -16.5),
    (-8.0, 0.0, -27.0),
    (3.0, 0.0, -30.0),
    (-2.5, 0.0, -32.0),
]
COMPANION_ROUTE = [
    (-2.4, 0.0, 9.5),
    (-2.0, 0.0, 14.5),
    (-3.0, 0.0, 20.0),
    (-2.0, 0.0, 30.0),
    (-2.4, 0.0, 38.0),
]
GETAWAY_PATH = [
    (0.0, 0.0, -50.0),
    (0.0, 0.0, -90.0),
    (-1.5, 0.0, -140.0),
    (1.5, 0.0, -200.0),
    (0.0, 0.0, -260.0),
    (0.0, 0.0, -320.0),
    (0.0, 0.0, -345.0),
]
ENEMY_PATH = [
    (-6.0, 0.0, -18.0),
    (-3.0, 0.0, -24.0),
    (1.0, 0.0, -28.0),
    (5.0, 0.0, -22.0),
]

# ---------------------------------------------------------------------------
# Palette (linear-ish sRGB values, same as the procedural build)
# ---------------------------------------------------------------------------

MARBLE = (0.62, 0.60, 0.56, 1.0)
BANK_FLOOR = (0.28, 0.27, 0.26, 1.0)
BANK_WALL = (0.55, 0.52, 0.47, 1.0)
BANK_CEILING = (0.42, 0.41, 0.39, 1.0)
TRIM = (0.30, 0.24, 0.18, 1.0)
COUNTER = (0.34, 0.28, 0.22, 1.0)
COUNTER_TOP = (0.52, 0.48, 0.42, 1.0)
GLASS = (0.70, 0.80, 0.85, 1.0)
VAULT_WALL = (0.30, 0.31, 0.33, 1.0)
SAFE_BOX = (0.42, 0.36, 0.20, 1.0)
LAMP_PANEL = (1.0, 0.98, 0.88, 1.0)

BRICK = (0.40, 0.33, 0.27, 1.0)
STONE = (0.60, 0.57, 0.52, 1.0)
ROOF = (0.20, 0.21, 0.23, 1.0)
WINDOW_GLASS = (0.30, 0.40, 0.46, 1.0)
SIGN = (0.10, 0.18, 0.30, 1.0)
SIGN_FACE = (0.85, 0.78, 0.55, 1.0)

TARMAC = (0.26, 0.27, 0.29, 1.0)
SNOW = (0.88, 0.91, 0.96, 1.0)
SNOW_DIRTY = (0.72, 0.76, 0.82, 1.0)
SNOW_BRIGHT = (0.90, 0.93, 0.97, 1.0)
KERB = (0.52, 0.53, 0.55, 1.0)
LANE_LINE = (0.80, 0.78, 0.62, 1.0)

STEEL = (0.34, 0.35, 0.38, 1.0)
DARK_STEEL = (0.18, 0.19, 0.21, 1.0)
GOLD = (0.72, 0.60, 0.30, 1.0)
NOTE_GREEN = (0.42, 0.56, 0.30, 1.0)
NOTE_STRAP = (0.85, 0.80, 0.60, 1.0)

SLEEPER = (0.24, 0.20, 0.17, 1.0)
RAIL = (0.42, 0.43, 0.46, 1.0)
BALLAST = (0.32, 0.31, 0.29, 1.0)
SIGNAL_RED = (0.85, 0.12, 0.10, 1.0)
SIGNAL_WHITE = (0.92, 0.92, 0.92, 1.0)
SIGNAL_AMBER = (0.95, 0.75, 0.20, 1.0)

BARRIER = (0.62, 0.30, 0.16, 1.0)
BARRIER_WHITE = (0.88, 0.88, 0.86, 1.0)
PARKED_CARS = [
    (0.28, 0.30, 0.34, 1.0),
    (0.45, 0.16, 0.14, 1.0),
    (0.55, 0.55, 0.58, 1.0),
]
CAR_GLASS = (0.12, 0.15, 0.18, 1.0)

TOWN_FACADES = [
    ((0.36, 0.30, 0.26, 1.0), (-26.0, 0.0, -22.0), (5.0, 5.5, 7.0)),
    ((0.30, 0.30, 0.32, 1.0), (26.0, 0.0, -26.0), (5.5, 4.5, 8.0)),
    ((0.42, 0.34, 0.24, 1.0), (-30.0, 0.0, -62.0), (6.0, 6.5, 9.0)),
    ((0.28, 0.30, 0.28, 1.0), (30.0, 0.0, -70.0), (6.5, 5.0, 10.0)),
    ((0.34, 0.28, 0.24, 1.0), (-34.0, 0.0, -130.0), (7.0, 7.5, 11.0)),
    ((0.30, 0.26, 0.24, 1.0), (34.0, 0.0, -180.0), (7.5, 6.0, 12.0)),
]
TOWN_WINDOW = (0.16, 0.20, 0.26, 1.0)

#: One texture repeat every 1 / UV_SCALE metres.
UV_SCALE = 0.06


# ---------------------------------------------------------------------------
# Small vector helpers (plain tuples keep the exporter dependency-free)
# ---------------------------------------------------------------------------


def sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def norm(a):
    length = math.sqrt(dot(a, a)) or 1.0
    return (a[0] / length, a[1] / length, a[2] / length)


def to_blender(p):
    """Engine (X right, Y up, Z forward) -> Blender (X right, Y forward, Z up).

    The exporter maps Blender ``(x, y, z)`` to engine ``(x, z, -y)``, so the
    inverse is ``(x, -z, y)``.
    """
    return (p[0], -p[2], p[1])


def uv_of(p, n):
    """Planar UV projection chosen by the dominant axis of the face normal."""
    if abs(n[1]) > 0.7:
        return (p[0] * UV_SCALE, p[2] * UV_SCALE)
    if abs(n[0]) > abs(n[2]):
        return (p[2] * UV_SCALE, p[1] * UV_SCALE)
    return (p[0] * UV_SCALE, p[1] * UV_SCALE)


# ---------------------------------------------------------------------------
# Geometry accumulator
# ---------------------------------------------------------------------------


class Builder:
    """Collects triangles in engine space, one flat colour per vertex."""

    def __init__(self) -> None:
        self.verts: list[tuple[float, float, float]] = []
        self.normals: list[tuple[float, float, float]] = []
        self.uvs: list[tuple[float, float]] = []
        self.cols: list[tuple[float, float, float, float]] = []
        self.tris: list[tuple[int, int, int]] = []

    # -- primitives ------------------------------------------------------

    def tri(self, a, b, c, n, col) -> None:
        # Keep the winding consistent with the requested outward normal so
        # Blender's computed vertex normals point the right way.
        if dot(cross(sub(b, a), sub(c, a)), n) < 0.0:
            b, c = c, b
        base = len(self.verts)
        self.verts.extend([a, b, c])
        self.normals.extend([n, n, n])
        self.cols.extend([col, col, col])
        self.uvs.extend([uv_of(a, n), uv_of(b, n), uv_of(c, n)])
        self.tris.append((base, base + 1, base + 2))

    def quad(self, a, b, c, d, n, col) -> None:
        self.tri(a, b, c, n, col)
        self.tri(a, c, d, n, col)

    def box(self, center, half, col) -> None:
        cx, cy, cz = center
        hx, hy, hz = half
        x0, x1 = cx - hx, cx + hx
        y0, y1 = cy - hy, cy + hy
        z0, z1 = cz - hz, cz + hz

        self.quad((x0, y1, z0), (x1, y1, z0), (x1, y1, z1), (x0, y1, z1), (0.0, 1.0, 0.0), col)
        self.quad((x0, y0, z1), (x1, y0, z1), (x1, y0, z0), (x0, y0, z0), (0.0, -1.0, 0.0), col)
        self.quad((x0, y0, z1), (x1, y0, z1), (x1, y1, z1), (x0, y1, z1), (0.0, 0.0, 1.0), col)
        self.quad((x1, y0, z0), (x0, y0, z0), (x0, y1, z0), (x1, y1, z0), (0.0, 0.0, -1.0), col)
        self.quad((x1, y0, z1), (x1, y0, z0), (x1, y1, z0), (x1, y1, z1), (1.0, 0.0, 0.0), col)
        self.quad((x0, y0, z0), (x0, y0, z1), (x0, y1, z1), (x0, y1, z0), (-1.0, 0.0, 0.0), col)

    def plane(self, p0, p1, p2, p3, n, col) -> None:
        self.quad(p0, p1, p2, p3, n, col)

    def cylinder(self, base, top, r0, r1, segments, col) -> None:
        """Vertical or slanted cylinder between two points."""
        axis = sub(top, base)
        length = math.sqrt(dot(axis, axis))
        if length < 1e-6:
            return
        axis = norm(axis)
        # Any vector not parallel to the axis works as the first radial.
        helper = (0.0, 0.0, 1.0) if abs(axis[2]) < 0.9 else (1.0, 0.0, 0.0)
        u = norm(cross(helper, axis))
        v = cross(axis, u)

        ring0, ring1 = [], []
        for i in range(segments):
            a = 2.0 * math.pi * i / segments
            du = math.cos(a)
            dv = math.sin(a)
            radial = (u[0] * du + v[0] * dv, u[1] * du + v[1] * dv, u[2] * du + v[2] * dv)
            ring0.append((base[0] + radial[0] * r0, base[1] + radial[1] * r0, base[2] + radial[2] * r0))
            ring1.append((top[0] + radial[0] * r1, top[1] + radial[1] * r1, top[2] + radial[2] * r1))

        for i in range(segments):
            j = (i + 1) % segments
            n = norm(
                (
                    ring0[i][0] - base[0] + ring0[j][0] - base[0],
                    ring0[i][1] - base[1] + ring0[j][1] - base[1],
                    ring0[i][2] - base[2] + ring0[j][2] - base[2],
                )
            )
            self.quad(ring0[i], ring0[j], ring1[j], ring1[i], n, col)

        if r0 > 1e-5:
            for i in range(1, segments - 1):
                self.tri(ring0[0], ring0[i + 1], ring0[i], tuple(-c for c in axis), col)
        if r1 > 1e-5:
            for i in range(1, segments - 1):
                self.tri(ring1[0], ring1[i], ring1[i + 1], axis, col)

    def ridge(self, center, half_len, half_width, height, along_x, segments, col) -> None:
        """A snow bank: a tapered swept profile, like ``MeshBuf::ridge``."""
        d = (1.0, 0.0, 0.0) if along_x else (0.0, 0.0, 1.0)
        side = (0.0, 0.0, 1.0) if along_x else (1.0, 0.0, 0.0)
        profile = [
            (-half_width, 0.0),
            (-half_width * 0.55, height * 0.78),
            (0.0, height),
            (half_width * 0.55, height * 0.78),
            (half_width, 0.0),
        ]
        rows = segments + 1
        grid = []
        for r in range(rows):
            t = r / segments
            along = -half_len + t * half_len * 2.0
            taper = max(math.sqrt(max(0.0, 1.0 - (t * 2.0 - 1.0) ** 2)), 0.15)
            row = []
            for off, h in profile:
                row.append(
                    (
                        center[0] + d[0] * along + side[0] * off * taper,
                        center[1] + h * taper,
                        center[2] + d[2] * along + side[2] * off * taper,
                    )
                )
            grid.append(row)

        for r in range(segments):
            for c in range(len(profile) - 1):
                a, b = grid[r][c], grid[r][c + 1]
                cc, dd = grid[r + 1][c + 1], grid[r + 1][c]
                n = norm(cross(sub(b, a), sub(dd, a)))
                if n[1] < 0.0:
                    n = (-n[0], -n[1], -n[2])
                self.quad(a, b, cc, dd, n, col)


# ---------------------------------------------------------------------------
# Level construction
# ---------------------------------------------------------------------------


def build_bank_interior(m: Builder, colliders: list) -> None:
    minx, maxx = INTERIOR_MIN_X, INTERIOR_MAX_X
    minz, maxz = INTERIOR_MIN_Z, INTERIOR_MAX_Z
    cy = CEILING_Y
    mid = (minz + maxz) * 0.5

    m.plane(
        (minx, 0.0, minz),
        (maxx, 0.0, minz),
        (maxx, 0.0, maxz),
        (minx, 0.0, maxz),
        (0.0, 1.0, 0.0),
        BANK_FLOOR,
    )
    m.plane(
        (minx, cy, maxz),
        (maxx, cy, maxz),
        (maxx, cy, minz),
        (minx, cy, minz),
        (0.0, -1.0, 0.0),
        BANK_CEILING,
    )
    colliders.append(
        {"center": [0.0, -0.25, mid], "half_extents": [9.0, 0.25, 23.0], "tag": "floor"}
    )
    colliders.append(
        {"center": [0.0, cy + 0.25, mid], "half_extents": [9.0, 0.25, 23.0], "tag": "solid"}
    )

    for x, nx in ((minx, 1.0), (maxx, -1.0)):
        m.plane(
            (x, 0.0, minz),
            (x, 0.0, maxz),
            (x, cy, maxz),
            (x, cy, minz),
            (nx, 0.0, 0.0),
            BANK_WALL,
        )
        colliders.append(
            {
                "center": [x + nx * 0.3, cy * 0.5, mid],
                "half_extents": [0.3, cy * 0.5, 23.0],
                "tag": "solid",
            }
        )

    m.plane(
        (maxx, 0.0, maxz),
        (minx, 0.0, maxz),
        (minx, cy, maxz),
        (maxx, cy, maxz),
        (0.0, 0.0, -1.0),
        BANK_WALL,
    )
    colliders.append(
        {"center": [0.0, cy * 0.5, maxz + 0.3], "half_extents": [9.0, cy * 0.5, 0.3], "tag": "solid"}
    )

    door_half = 2.2
    for x0, x1 in ((minx, -door_half), (door_half, maxx)):
        m.plane(
            (x1, 0.0, minz),
            (x0, 0.0, minz),
            (x0, cy, minz),
            (x1, cy, minz),
            (0.0, 0.0, 1.0),
            BANK_WALL,
        )
        cx, hx = (x0 + x1) * 0.5, (x1 - x0) * 0.5
        colliders.append(
            {"center": [cx, cy * 0.5, minz - 0.3], "half_extents": [hx, cy * 0.5, 0.3], "tag": "solid"}
        )
    m.plane(
        (-door_half, 3.4, minz),
        (door_half, 3.4, minz),
        (door_half, cy, minz),
        (-door_half, cy, minz),
        (0.0, 0.0, 1.0),
        BANK_WALL,
    )
    colliders.append(
        {
            "center": [0.0, (3.4 + cy) * 0.5, minz - 0.3],
            "half_extents": [door_half, (cy - 3.4) * 0.5, 0.3],
            "tag": "solid",
        }
    )

    for x in (minx + 0.06, maxx - 0.06):
        m.box((x, 0.09, mid), (0.06, 0.09, 23.0), TRIM)

    # Teller counter.
    counter_z = TELLER_POS[2]
    c_x0, c_x1 = -7.5, 5.2
    c_cx, c_hx = (c_x0 + c_x1) * 0.5, (c_x1 - c_x0) * 0.5
    m.box((c_cx, 0.55, counter_z), (c_hx, 0.55, 0.35), COUNTER)
    m.box((c_cx, 1.13, counter_z), (c_hx + 0.08, 0.05, 0.44), COUNTER_TOP)
    m.box((c_cx, 1.55, counter_z + 0.42), (c_hx - 0.6, 0.40, 0.03), GLASS)
    colliders.append(
        {"center": [c_cx, 0.6, counter_z], "half_extents": [c_hx, 0.6, 0.4], "tag": "solid"}
    )

    m.box((-1.2, 1.4, counter_z + 2.4), (6.4, 1.4, 0.12), BANK_WALL)
    colliders.append(
        {"center": [-1.2, 1.4, counter_z + 2.4], "half_extents": [6.4, 1.4, 0.12], "tag": "solid"}
    )

    for z in (22.0, 28.0, 32.0):
        for x in (-7.6, 7.6):
            m.cylinder((x, 0.0, z), (x, cy, z), 0.28, 0.24, 10, MARBLE)
            colliders.append(
                {"center": [x, cy * 0.5, z], "half_extents": [0.28, cy * 0.5, 0.28], "tag": "solid"}
            )

    # Vault room.
    v_min_z = VAULT_DOOR_Z
    dv = 1.6
    for x0, x1 in ((minx, -dv), (dv, maxx)):
        cx, hx = (x0 + x1) * 0.5, (x1 - x0) * 0.5
        m.box((cx, cy * 0.5, v_min_z), (hx, cy * 0.5, 0.35), VAULT_WALL)
        colliders.append(
            {"center": [cx, cy * 0.5, v_min_z], "half_extents": [hx, cy * 0.5, 0.35], "tag": "solid"}
        )
    m.box((0.0, (3.6 + cy) * 0.5, v_min_z), (dv, (cy - 3.6) * 0.5, 0.35), VAULT_WALL)
    colliders.append(
        {
            "center": [0.0, (3.6 + cy) * 0.5, v_min_z],
            "half_extents": [dv, (cy - 3.6) * 0.5, 0.35],
            "tag": "solid",
        }
    )

    for row in range(5):
        for col in range(9):
            x = -7.0 + col * 1.75
            y = 1.0 + row * 0.72
            m.box((x, y, maxz - 0.22), (0.72, 0.30, 0.22), SAFE_BOX)
    colliders.append(
        {"center": [0.0, 2.0, maxz - 0.25], "half_extents": [8.0, 2.0, 0.25], "tag": "solid"}
    )

    m.box((0.0, cy - 0.03, 41.0), (3.2, 0.03, 3.2), LAMP_PANEL)


def build_bank_exterior(bank: Builder, snow: Builder, colliders: list) -> None:
    hx = 13.0
    z0, z1 = -1.0, 47.0
    h = 9.0
    cz = (z0 + z1) * 0.5
    hz = (z1 - z0) * 0.5

    door_half, door_h = 2.2, 3.4
    for x0, x1 in ((-hx, -door_half), (door_half, hx)):
        cx, hxx = (x0 + x1) * 0.5, (x1 - x0) * 0.5
        bank.box((cx, h * 0.5, z0 - 0.4), (hxx, h * 0.5, 0.4), BRICK)
        colliders.append(
            {"center": [cx, h * 0.5, z0 - 0.4], "half_extents": [hxx, h * 0.5, 0.4], "tag": "solid"}
        )
    bank.box((0.0, (door_h + h) * 0.5, z0 - 0.4), (door_half, (h - door_h) * 0.5, 0.4), BRICK)
    colliders.append(
        {
            "center": [0.0, (door_h + h) * 0.5, z0 - 0.4],
            "half_extents": [door_half, (h - door_h) * 0.5, 0.4],
            "tag": "solid",
        }
    )

    for x in (-door_half, door_half):
        bank.box((x, door_h * 0.5, -0.5), (0.2, door_h * 0.5, 0.5), STONE)
        colliders.append(
            {"center": [x, door_h * 0.5, -0.5], "half_extents": [0.2, door_h * 0.5, 0.5], "tag": "solid"}
        )
    bank.box((0.0, door_h + 0.15, -0.5), (door_half, 0.15, 0.5), STONE)
    bank.box((0.0, 0.02, -0.5), (door_half, 0.02, 0.5), STONE)

    for x in (-hx, hx):
        bank.box((x, h * 0.5, cz), (0.4, h * 0.5, hz), BRICK)
        colliders.append(
            {"center": [x, h * 0.5, cz], "half_extents": [0.4, h * 0.5, hz], "tag": "solid"}
        )
    bank.box((0.0, h * 0.5, z1), (hx, h * 0.5, 0.4), BRICK)
    colliders.append(
        {"center": [0.0, h * 0.5, z1], "half_extents": [hx, h * 0.5, 0.4], "tag": "solid"}
    )

    bank.box((0.0, h + 0.15, cz), (hx + 0.5, 0.15, hz + 0.5), ROOF)
    bank.box((0.0, h - 0.25, z0 - 0.55), (hx + 0.15, 0.25, 0.25), STONE)
    snow.box((0.0, h + 0.34, cz), (hx + 0.35, 0.06, hz + 0.35), SNOW_BRIGHT)

    for wx, wy in ((-11.0, 2.2), (-7.4, 2.2), (-3.8, 2.2), (3.8, 2.2), (7.4, 2.2), (11.0, 2.2)):
        for row in range(2):
            y = wy + row * 2.6
            bank.box((wx, y, z0 - 0.45), (1.05, 0.95, 0.06), STONE)
            bank.box((wx, y, z0 - 0.52), (0.85, 0.78, 0.05), WINDOW_GLASS)
            bank.box((wx, y, z0 - 0.58), (0.05, 0.78, 0.03), STONE)
            bank.box((wx, y, z0 - 0.58), (0.85, 0.05, 0.03), STONE)
            snow.box((wx, y - 0.99, z0 - 0.55), (1.05, 0.07, 0.20), SNOW_BRIGHT)

    for x in (-3.6, 3.6):
        bank.cylinder((x, 0.0, z0 - 2.2), (x, 5.4, z0 - 2.2), 0.34, 0.30, 12, STONE)
        colliders.append(
            {"center": [x, 2.7, z0 - 2.2], "half_extents": [0.34, 2.7, 0.34], "tag": "solid"}
        )
        snow.cylinder((x, 5.42, z0 - 2.2), (x, 5.42 + 0.06, z0 - 2.2), 0.36, 0.36, 12, SNOW_BRIGHT)
    bank.box((0.0, 5.6, z0 - 2.2), (4.4, 0.28, 1.4), STONE)
    snow.box((0.0, 5.92, z0 - 2.2), (4.4, 0.06, 1.4), SNOW_BRIGHT)

    for i in range(3):
        d = float(i)
        hy = 0.06 + d * 0.05
        bank.box((0.0, hy, z0 - 3.0 - d * 0.45), (3.2, hy, 0.45), STONE)
        colliders.append(
            {
                "center": [0.0, hy, z0 - 3.0 - d * 0.45],
                "half_extents": [3.2, hy, 0.45],
                "tag": "floor",
            }
        )

    bank.box((0.0, 7.2, z0 - 0.62), (3.4, 0.7, 0.08), SIGN)
    bank.box((0.0, 7.2, z0 - 0.68), (2.7, 0.30, 0.03), SIGN_FACE)
    bank.cylinder((-4.6, 0.0, -3.6), (-4.6, 1.4, -3.6), 0.10, 0.10, 8, ROOF)


def build_street(snow: Builder, props: Builder, colliders: list) -> None:
    z0, z1 = ROAD_START_Z, ROAD_END_Z
    cz = (z0 + z1) * 0.5
    hz = (z0 - z1) * 0.5

    snow.plane(
        (-220.0, -0.02, z1 - 60.0),
        (220.0, -0.02, z1 - 60.0),
        (220.0, -0.02, z0 + 40.0),
        (-220.0, -0.02, z0 + 40.0),
        (0.0, 1.0, 0.0),
        SNOW,
    )
    colliders.append(
        {"center": [0.0, -0.5, cz], "half_extents": [220.0, 0.5, hz + 60.0], "tag": "floor"}
    )

    snow.plane(
        (-ROAD_HALF_WIDTH, 0.0, z1),
        (ROAD_HALF_WIDTH, 0.0, z1),
        (ROAD_HALF_WIDTH, 0.0, z0),
        (-ROAD_HALF_WIDTH, 0.0, z0),
        (0.0, 1.0, 0.0),
        TARMAC,
    )

    z = z0 - 6.0
    while z > z1 + 6.0:
        props.box((0.0, 0.012, z), (0.16, 0.008, 1.4), LANE_LINE)
        z -= 8.0

    for s in (-1.0, 1.0):
        x = s * (ROAD_HALF_WIDTH + 2.0)
        props.box((x, 0.09, cz), (2.0, 0.09, hz), KERB)
        colliders.append(
            {"center": [x, 0.09, cz], "half_extents": [2.0, 0.09, hz], "tag": "floor"}
        )

        bz = z0 - 4.0
        while bz > z1 + 6.0:
            if not (s < 0.0 and -20.0 < bz < -2.0):
                height = 0.55 + abs(math.sin(bz * 0.37)) * 0.25
                snow.ridge(
                    (s * (ROAD_HALF_WIDTH + 5.2), 0.0, bz),
                    2.6,
                    1.6,
                    height,
                    False,
                    4,
                    SNOW_DIRTY,
                )
            bz -= 5.5

    snow.plane(
        (-9.0, 0.005, -8.0),
        (9.0, 0.005, -8.0),
        (9.0, 0.005, -1.0),
        (-9.0, 0.005, -1.0),
        (0.0, 1.0, 0.0),
        SNOW_DIRTY,
    )

    for x in (-10.5, -6.0, 6.0, 10.5):
        snow.ridge((x, 0.0, -2.2), 1.6, 1.1, 0.45, True, 3, SNOW)


def build_town(snow: Builder, colliders: list) -> None:
    for col, pos, half in TOWN_FACADES:
        center = (pos[0], pos[1] + half[1], pos[2])
        snow.box(center, half, col)
        colliders.append(
            {"center": list(center), "half_extents": list(half), "tag": "solid"}
        )
        snow.box(
            (pos[0], pos[1] + half[1] * 2.0 + 0.12, pos[2]),
            (half[0] + 0.25, 0.12, half[2] + 0.25),
            SNOW_BRIGHT,
        )

        face_x = pos[0] + half[0] + 0.02 if pos[0] < 0.0 else pos[0] - half[0] - 0.02
        cols = 3
        for r in range(3):
            for c in range(cols):
                y = 1.8 + r * 2.1
                if y > half[1] * 1.8:
                    continue
                wz = pos[2] - half[2] + 1.6 + c * (half[2] * 2.0 - 3.2) / max(cols - 1.0, 1.0)
                off = 0.06 if pos[0] < 0.0 else -0.06
                snow.box((face_x + off, y, wz), (0.05, 0.72, 0.62), TOWN_WINDOW)

    z = -18.0
    while z > ROAD_END_Z + 20.0:
        base = (-ROAD_HALF_WIDTH - 3.4, 0.0, z)
        snow.cylinder(base, (base[0], 6.2, base[2]), 0.11, 0.09, 8, ROOF)
        snow.cylinder((base[0], 6.1, base[2]), (base[0] + 1.6, 6.35, base[2]), 0.08, 0.07, 6, ROOF)
        snow.box((base[0] + 1.65, 6.2, base[2]), (0.16, 0.10, 0.16), (1.0, 0.86, 0.58, 1.0))
        colliders.append(
            {"center": [base[0], 3.1, base[2]], "half_extents": [0.15, 3.1, 0.15], "tag": "solid"}
        )
        z -= 34.0

    for x in (-5.0, 5.0):
        snow.cylinder((x, 0.0, -3.4), (x, 0.55, -3.4), 0.10, 0.09, 8, (0.55, 0.12, 0.10, 1.0))


def build_train_crossing(snow: Builder, props: Builder, train: Builder, colliders: list) -> None:
    z = TRAIN_CROSSING_Z

    snow.box((0.0, 0.04, z), (220.0, 0.04, 3.4), BALLAST)

    x = -220.0
    while x < 220.0:
        train.box((x, 0.10, z), (0.12, 0.06, 2.4), SLEEPER)
        x += 0.65

    for dz in (-0.72, 0.72):
        train.box((0.0, 0.17, z + dz), (220.0, 0.05, 0.07), RAIL)

    snow.box((0.0, 0.14, z), (220.0, 0.03, 0.5), SNOW_BRIGHT)

    for k in range(10):
        px = -ROAD_HALF_WIDTH - 2.0 + k * 2.8
        props.box((px, 0.19, z), (1.2, 0.05, 2.6), SLEEPER)

    for s in (-1.0, 1.0):
        base = (s * (ROAD_HALF_WIDTH + 3.0), 0.0, z + 4.6)
        props.cylinder(base, (base[0], 3.6, base[2]), 0.10, 0.10, 8, (0.10, 0.10, 0.11, 1.0))
        props.box((base[0], 3.1, base[2]), (0.06, 0.9, 0.9), SIGNAL_WHITE)
        props.box((base[0] + 0.06, 3.1, base[2]), (0.02, 0.62, 0.62), SIGNAL_RED)
        props.box((base[0], 3.6, base[2]), (0.30, 0.10, 0.10), SIGNAL_AMBER)
        colliders.append(
            {"center": [base[0], 1.8, base[2]], "half_extents": [0.15, 1.8, 0.15], "tag": "solid"}
        )

    for s in (-1.0, 1.0):
        gx = s * (ROAD_HALF_WIDTH + 1.2)
        gz = z + 12.0
        while gz < z + 60.0:
            props.cylinder((gx, 0.0, gz), (gx, 0.65, gz), 0.05, 0.05, 6, (0.55, 0.55, 0.56, 1.0))
            gz += 2.4
        props.box((gx, 0.62, z + 36.0), (0.04, 0.10, 24.0), (0.62, 0.62, 0.64, 1.0))


def build_vault_door(props: Builder, door: Builder, colliders: list) -> None:
    z = VAULT_DOOR_Z
    hw, h = 1.7, 1.8

    door.box((0.0, h, z), (hw, h, 0.22), STEEL)
    door.box((0.0, h, z - 0.25), (hw + 0.12, h + 0.12, 0.05), DARK_STEEL)
    door.cylinder((0.0, h, z - 0.30), (0.0, h, z - 0.42), 0.42, 0.42, 14, GOLD)
    for i in range(8):
        a = i / 8.0 * math.tau
        cx = math.cos(a) * 0.34
        cy = h + math.sin(a) * 0.34
        door.cylinder((cx, cy, z - 0.42), (cx, cy, z - 0.50), 0.05, 0.05, 6, GOLD)

    for x in (-hw - 0.18, hw + 0.18):
        props.box((x, h, z), (0.20, h + 0.16, 0.42), DARK_STEEL)
    props.box((0.0, h * 2.0 + 0.16, z), (hw + 0.38, 0.20, 0.42), DARK_STEEL)
    for x in (-hw + 0.1, hw - 0.1):
        props.box((x, h, z - 0.28), (0.10, 0.55, 0.10), DARK_STEEL)

    colliders.append(
        {"center": [0.0, h, z], "half_extents": [hw, h, 0.28], "tag": "door", "id": 1}
    )


def build_cash_pile(props: Builder, pos) -> None:
    for row in range(3):
        for col in range(3):
            x = pos[0] - 0.5 + col * 0.5
            z = pos[2] - 0.4 + row * 0.4
            y = 0.11 + ((row + col) % 2) * 0.02
            props.box((x, y, z), (0.24, 0.11, 0.19), NOTE_GREEN)
    props.box((pos[0], 0.36, pos[2] - 0.02), (0.55, 0.06, 0.42), NOTE_STRAP)


def build_street_props(props: Builder, colliders: list) -> None:
    for i, p in enumerate(COP_COVER):
        if i % 2 == 0:
            props.box((p[0], p[1] + 0.55, p[2]), (1.4, 0.55, 0.35), BARRIER)
            props.box((p[0], p[1] + 0.62, p[2] - 0.36), (1.4, 0.16, 0.03), BARRIER_WHITE)
            colliders.append(
                {"center": [p[0], 0.55, p[2]], "half_extents": [1.4, 0.55, 0.35], "tag": "solid"}
            )

    z = -40.0
    idx = 0
    while z > -300.0:
        x = -14.4 if idx % 2 == 0 else 14.4
        col = PARKED_CARS[idx % len(PARKED_CARS)]
        props.box((x, 0.55, z), (0.95, 0.42, 2.1), col)
        props.box((x, 1.02, z + 0.1), (0.88, 0.34, 1.2), CAR_GLASS)
        props.box((x, 1.32, z + 0.1), (0.90, 0.10, 1.24), col)
        props.box((x, 1.42, z + 0.05), (0.86, 0.06, 1.15), SNOW_BRIGHT)
        colliders.append(
            {"center": [x, 0.8, z], "half_extents": [1.0, 0.8, 2.2], "tag": "solid"}
        )
        z -= 24.0
        idx += 1


# ---------------------------------------------------------------------------
# Manifest pieces
# ---------------------------------------------------------------------------


def markers() -> list:
    out = [
        {"name": "teller", "kind": "interact", "pos": [0.0, 0.0, TELLER_POS[2] - 1.6], "radius": 3.0},
        {"name": "vault", "kind": "interact", "pos": [0.0, 0.0, VAULT_DOOR_Z - 2.2], "radius": 3.5},
        {"name": "suv", "kind": "vehicle", "pos": list(SUV_SPAWN), "radius": 5.0, "yaw": SUV_SPAWN_YAW},
        {
            "name": "train_trigger",
            "kind": "trigger",
            "pos": list(TRAIN_TRIGGER),
            "radius": TRAIN_TRIGGER_RADIUS,
        },
        {"name": "exit", "kind": "trigger", "pos": [0.0, 0.0, -6.0], "radius": 6.0},
    ]
    for i, (pos, value) in enumerate(CASH_PILES):
        out.append(
            {
                "name": f"cash_{i}",
                "kind": "pickup",
                "pos": [pos[0], pos[1] + 0.5, pos[2]],
                "radius": 1.6,
                "value": value,
            }
        )
    for i, (pos, yaw) in enumerate(POLICE_ARRIVAL):
        out.append(
            {"name": f"police_car_{i}", "kind": "cop_spawn", "pos": list(pos), "radius": 2.0, "yaw": yaw}
        )
    for i, pos in enumerate(COP_COVER):
        out.append({"name": f"cop_{i}", "kind": "cop_spawn", "pos": list(pos), "radius": 1.0})
    for i, pos in enumerate(
        [
            (-1.2, 0.0, 12.0),
            (-2.0, 0.0, 18.5),
            (-2.6, 0.0, 26.0),
            (-2.2, 0.0, 33.5),
            (-1.6, 0.0, 39.0),
        ]
    ):
        out.append({"name": f"route_{i}", "kind": "waypoint", "pos": list(pos), "radius": 1.0})
    return out


def camera_paths() -> list:
    def key(t, pos, look, fov):
        return {"t": t, "pos": list(pos), "look": list(look), "fov": fov}

    return [
        {
            "name": "cold_open",
            "keys": [
                key(0.0, (-8.5, 3.6, -12.0), (0.0, 2.5, 4.0), 42.0),
                key(3.0, (-6.0, 2.9, -6.5), (0.0, 2.1, 8.0), 40.0),
                key(5.0, (2.0, 2.4, -5.0), (0.0, 1.8, 10.0), 38.0),
                key(7.0, (4.6, 2.2, 2.0), (0.0, 1.7, 14.0), 36.0),
                key(8.0, (3.0, 1.9, 7.5), (0.0, 1.6, 16.0), 36.0),
            ],
        },
        {
            "name": "police_arrival",
            "keys": [
                key(0.0, (4.0, 2.2, -4.0), (-2.0, 1.4, -18.0), 44.0),
                key(2.5, (2.0, 2.6, -9.0), (0.0, 1.2, -22.0), 42.0),
                key(5.0, (-3.0, 2.4, -12.0), (2.0, 1.4, -24.0), 40.0),
            ],
        },
        {
            "name": "train_finale",
            "keys": [
                key(0.0, (-9.0, 3.2, -336.0), (0.0, 1.2, -352.0), 46.0),
                key(1.2, (-12.0, 2.6, -344.0), (0.0, 1.0, -358.0), 44.0),
                key(2.4, (-6.0, 4.5, -352.0), (0.0, 1.0, -360.0), 40.0),
                key(3.6, (6.0, 6.5, -356.0), (0.0, 0.8, -360.0), 36.0),
            ],
        },
    ]


def vehicle_paths() -> list:
    return [
        {"name": "getaway", "points": [list(p) for p in GETAWAY_PATH]},
        {"name": "enemy", "points": [list(p) for p in ENEMY_PATH]},
        {"name": "companion", "points": [list(p) for p in COMPANION_ROUTE]},
    ]


# ---------------------------------------------------------------------------
# Blender object creation + export
# ---------------------------------------------------------------------------


def make_object(name: str, builder: Builder, material_name: str) -> bpy.types.Object:
    """Turns a :class:`Builder` into a Blender mesh object with a ``Col`` layer."""
    mesh = bpy.data.meshes.new(name)
    blender_verts = [to_blender(v) for v in builder.verts]
    mesh.from_pydata(blender_verts, [], builder.tris)
    mesh.update(calc_edges=True)
    mesh.validate(verbose=False)

    uvs = mesh.uv_layers.new(name="UVMap")
    for tri_index, _tri in enumerate(builder.tris):
        for k in range(3):
            loop_index = tri_index * 3 + k
            if loop_index < len(uvs.data):
                uvs.data[loop_index].uv = builder.uvs[tri_index * 3 + k]

    colours = mesh.color_attributes.new(name="Col", type="FLOAT_COLOR", domain="POINT")
    for i, colour in enumerate(builder.cols):
        if i < len(colours.data):
            colours.data[i].color = colour

    material = bpy.data.materials.get(material_name)
    if material is None:
        material = bpy.data.materials.new(material_name)
        material.use_nodes = True
        material.diffuse_color = (0.6, 0.6, 0.6, 1.0)
    mesh.materials.append(material)

    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    return obj


def export_group(name: str, builder: Builder, out_dir: Path, exporter) -> dict:
    obj = make_object(name, builder, f"{name}_mat")
    path = out_dir / f"{name}.glb"
    result = exporter.export_gta_glb([obj], str(path), basis="ferge")
    tris = len(builder.tris)
    verts = len(builder.verts)
    print(f"[blender] {name}.glb: {verts} verts, {tris} tris, {path.stat().st_size // 1024} KiB")
    return {"object": obj, "result": result, "tris": tris, "verts": verts}


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def parse_args() -> argparse.Namespace:
    argv = sys.argv
    argv = argv[argv.index("--") + 1 :] if "--" in argv else []
    ap = argparse.ArgumentParser(description="Build the Ludendorff level in Blender")
    ap.add_argument("--assets", default="prologue/assets/local")
    ap.add_argument("--out", default="prologue/assets/generated")
    return ap.parse_args(argv)


def main() -> int:
    args = parse_args()
    repo_root = Path(__file__).resolve().parents[3]
    out_dir = (repo_root / args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    addon_dir = repo_root / "tools" / "blender_mcp" / "blender_addon"
    if str(addon_dir) not in sys.path:
        sys.path.insert(0, str(addon_dir))
    import ferge_gta_pipeline as exporter  # noqa: E402

    bpy.ops.wm.read_factory_settings(use_empty=True)

    colliders: list = []
    bank, street, props, train, door = Builder(), Builder(), Builder(), Builder(), Builder()

    build_bank_interior(bank, colliders)
    build_bank_exterior(bank, street, colliders)
    build_street(street, props, colliders)
    build_town(street, colliders)
    build_train_crossing(street, props, train, colliders)
    build_vault_door(props, door, colliders)
    build_street_props(props, colliders)

    groups = [
        ("level_bank", bank, "bank", 0.10, 0.72, 2),
        ("level_street", street, "snow", 0.02, 0.90, 1),
        ("level_props", props, "snow", 0.45, 0.50, 1),
        ("level_train", train, "snow", 0.55, 0.42, 1),
        ("vault_door", door, "bank", 0.65, 0.35, 2),
    ]

    static_objects = []
    for name, builder, texture, metallic, roughness, env_mode in groups:
        if not builder.tris:
            continue
        export_group(name, builder, out_dir, exporter)
        static_objects.append(
            {
                "name": name,
                "glb": f"{name}.glb",
                "texture": texture,
                "metallic": metallic,
                "roughness": roughness,
                "env_mode": env_mode,
            }
        )

    # Cash piles stay separate so the mission can remove one when collected.
    for i, (pos, _value) in enumerate(CASH_PILES):
        pile = Builder()
        build_cash_pile(pile, pos)
        name = f"cash_{i}"
        export_group(name, pile, out_dir, exporter)
        static_objects.append(
            {
                "name": name,
                "glb": f"{name}.glb",
                "texture": "bank",
                "metallic": 0.05,
                "roughness": 0.75,
                "env_mode": 2,
            }
        )

    manifest = {
        "version": 1,
        "generator": "ferge prologue build_level.py",
        "units": "metres",
        "static_objects": static_objects,
        "colliders": colliders,
        "markers": markers(),
        "camera_paths": camera_paths(),
        "vehicle_paths": vehicle_paths(),
    }
    path = out_dir / "level.json"
    path.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

    total_tris = sum(len(b.tris) for _n, b, *_ in groups)
    print(
        f"[blender] level.json: {len(static_objects)} objects, {len(colliders)} colliders, "
        f"{len(manifest['markers'])} markers, {total_tris} static triangles"
    )
    print(f"[blender] wrote {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
