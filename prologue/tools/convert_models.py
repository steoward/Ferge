"""Convert GTA V source files into the engine's FERGEMSH `.bin` format.

Reuses ``export_gta_real_models.py`` (already in the repo root) for the actual
byte layout and the GTA -> Ferge axis transform, so there is exactly one
definition of each. This module only adds: source resolution through
``gta_paths``, the prop/weapon cases the original script did not cover, and
idempotent writes.

Every function is safe to call when the source file is missing: it prints a
``[skip]`` line and returns ``False``.
"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import gta_paths  # noqa: E402

# The original converter lives at the repo root and owns the transform maths.
from export_gta_real_models import (  # noqa: E402
    collect_mesh_data_transformed,
    export_to_ferge_bin,
)

import fivefury  # noqa: E402

# ---------------------------------------------------------------------------
# Character / vehicle / prop definitions
# ---------------------------------------------------------------------------

#: ``name -> [(source key, uv offset, uv scale), ...]`` for multi-part peds.
#: The four quadrants of the character atlas hold uppr / head / lowr / feet.
PED_PARTS = {
    "michael": [
        ("michael_uppr", (0.0, 0.0), (0.5, 0.5)),
        ("michael_head", (0.5, 0.0), (0.5, 0.5)),
        ("michael_lowr", (0.0, 0.5), (0.5, 0.5)),
    ],
    "trevor": [
        ("trevor_uppr", (0.0, 0.0), (0.5, 0.5)),
        ("trevor_head", (0.5, 0.0), (0.5, 0.5)),
        ("trevor_lowr", (0.0, 0.5), (0.5, 0.5)),
        ("trevor_feet", (0.5, 0.5), (0.5, 0.5)),
    ],
    "brad": [
        ("brad_uppr", (0.0, 0.0), (0.5, 0.5)),
        ("brad_head", (0.5, 0.0), (0.5, 0.5)),
        ("brad_lowr", (0.0, 0.5), (0.5, 0.5)),
        ("brad_feet", (0.5, 0.5), (0.5, 0.5)),
    ],
    "guard": [
        ("guard_uppr", (0.0, 0.0), (0.5, 0.5)),
        ("guard_head", (0.5, 0.0), (0.5, 0.5)),
        ("guard_lowr", (0.0, 0.5), (0.5, 0.5)),
    ],
    "police_trooper": [
        ("snowcop", (0.0, 0.0), (1.0, 1.0)),
    ],
}

#: ``name -> (source key, transform)`` for single-drawable conversions.
#: ``ped`` and ``vehicle`` apply the legacy ground-alignment offset from
#: ``collect_mesh_data_transformed``; ``raw`` keeps the authored origin, which is
#: what props and weapons need (their pivot already sits where the level or the
#: viewmodel wants it).
SINGLE = {
    "rancherxl": ("rancherxl", "vehicle"),
    "policeold1": ("policeold1", "vehicle"),
    "vault_door": ("vault_door", "raw"),
    "cash_pile": ("cash_pile", "raw"),
    "carbine": ("carbine", "raw"),
    "pistol": ("pistol", "raw"),
    "bank_building": ("bank_building", "raw"),
}


def collect_mesh_raw(mesh, base_index=0):
    """Axis-swapped mesh data with the authored origin preserved.

    GTA: X = right, Y = forward, Z = up.  Ferge: X = right, Y = up, Z = forward.
    """
    verts = []
    positions = mesh.positions
    normals = (
        mesh.normals
        if hasattr(mesh, "normals") and mesh.normals is not None and len(mesh.normals) == len(positions)
        else None
    )
    uvs = None
    if hasattr(mesh, "texcoords") and mesh.texcoords and len(mesh.texcoords[0]) == len(positions):
        uvs = mesh.texcoords[0]
    colours = (
        mesh.colours0
        if hasattr(mesh, "colours0") and mesh.colours0 is not None and len(mesh.colours0) == len(positions)
        else None
    )

    for i, p in enumerate(positions):
        verts.append(
            {
                "pos": (p.x, p.z, p.y),
                "norm": (
                    (normals[i].x, normals[i].z, normals[i].y) if normals else (0.0, 1.0, 0.0)
                ),
                "uv": ((uvs[i].x % 1.0, uvs[i].y % 1.0) if uvs else (0.0, 0.0)),
                "col": (
                    (
                        colours[i][0] / 255.0,
                        colours[i][1] / 255.0,
                        colours[i][2] / 255.0,
                        colours[i][3] / 255.0,
                    )
                    if colours
                    else (1.0, 1.0, 1.0, 1.0)
                ),
            }
        )
    indices = [int(idx + base_index) for idx in mesh.indices]
    return verts, indices


def _is_ped(name: str) -> bool:
    return name in PED_PARTS


def convert_ped(name: str, out_dir: Path) -> bool:
    """Joins a ped's component drawables into one mesh."""
    parts = PED_PARTS.get(name)
    if not parts:
        return False

    all_verts: list = []
    all_indices: list = []
    used_any = False
    for key, uv_off, uv_sc in parts:
        path = gta_paths.resolve_source(key)
        if path is None:
            print(f"[skip] {name}: no source for part '{key}'")
            continue
        used_any = True
        try:
            ydd = fivefury.read_ydd(path)
        except Exception as exc:  # noqa: BLE001 - report and continue
            print(f"[warn] {name}: reading {path.name} failed: {exc}")
            continue
        for drawable in ydd.drawables:
            for mesh in drawable.drawable.iter_meshes():
                v, idx = collect_mesh_data_transformed(
                    mesh, len(all_verts), is_ped=True, uv_offset=uv_off, uv_scale=uv_sc
                )
                all_verts.extend(v)
                all_indices.extend(idx)

    if not used_any or not all_verts:
        return False
    export_to_ferge_bin(name, all_verts, all_indices, out_dir / f"{name}.bin")
    return True


def convert_single(name: str, out_dir: Path) -> bool:
    """Converts a single-drawable asset (vehicle, prop or weapon)."""
    spec = SINGLE.get(name)
    if spec is None:
        return False
    key, mode = spec
    path = gta_paths.resolve_source(key)
    if path is None:
        print(f"[skip] {name}: no source for '{key}'")
        return False

    all_verts: list = []
    all_indices: list = []
    try:
        # Vehicles and props both live in YDR/YFT containers exposing
        # iter_meshes(); pick the reader by extension.
        if path.suffix.lower() == ".yft":
            asset = fivefury.read_yft(path)
            meshes = list(asset.iter_meshes())
        else:
            asset = fivefury.read_ydr(path)
            meshes = list(asset.iter_meshes())
    except Exception as exc:  # noqa: BLE001
        print(f"[warn] {name}: reading {path.name} failed: {exc}")
        return False

    for mesh in meshes:
        if mode == "raw":
            v, idx = collect_mesh_raw(mesh, len(all_verts))
        else:
            v, idx = collect_mesh_data_transformed(
                mesh,
                len(all_verts),
                is_ped=(mode == "ped"),
                uv_offset=(0.0, 0.0),
                uv_scale=(1.0, 1.0),
            )
        all_verts.extend(v)
        all_indices.extend(idx)

    if not all_verts:
        print(f"[skip] {name}: no geometry in {path.name}")
        return False
    export_to_ferge_bin(name, all_verts, all_indices, out_dir / f"{name}.bin")
    return True


def convert_all(out_dir: Path) -> tuple[int, int]:
    """Converts every known asset. Returns ``(converted, skipped)``."""
    out_dir.mkdir(parents=True, exist_ok=True)
    ok = skip = 0
    for name in list(PED_PARTS) + list(SINGLE):
        done = convert_ped(name, out_dir) if _is_ped(name) else convert_single(name, out_dir)
        if done:
            ok += 1
        else:
            skip += 1
    return ok, skip


if __name__ == "__main__":
    import argparse

    ap = argparse.ArgumentParser(description="Convert GTA V meshes to FERGEMSH .bin")
    ap.add_argument("--out-dir", default="prologue/assets/local/models")
    args = ap.parse_args()
    print(f"[convert_models] {gta_paths.describe()}")
    ok, skip = convert_all(Path(args.out_dir))
    print(f"[convert_models] {ok} converted, {skip} skipped")
