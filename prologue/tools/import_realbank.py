"""Import GTA V's real cash-depot building with its own texture atlas.

The prologue level is Blender-authored; this tool replaces its bank batch with
the actual ``plg_06_cash_depot_building.ydr`` from the user's ``plg_06.rpf``.
Every mesh keeps its real material: the diffuse textures are decoded from the
matching ``.ytd`` dictionaries, packed into one engine BMP atlas, and the mesh
UVs are remapped into that atlas.

Outputs (both gitignored):

* ``prologue/assets/generated/level_realbank.glb``
* ``prologue/assets/local/textures/realbank_atlas.bmp``

The transform places the building over the mission's bank footprint so the
existing colliders and markers stay useful while the visuals become real.
"""

from __future__ import annotations

import math
import struct
import sys
from pathlib import Path

import fivefury
from PIL import Image

REPO = Path(__file__).resolve().parents[2]
RPF = REPO / "game" / "assets" / "extracted" / "levels" / "gta5" / "_prologue" / "plg_06.rpf"
YDR_NAME = "plg_06_cash_depot_building.ydr"
TEXTURE_DICTS = ["plg_06+hi.ytd", "plg_06.ytd"]

OUT_GLB = REPO / "prologue" / "assets" / "generated" / "level_realbank.glb"
OUT_BMP = REPO / "prologue" / "assets" / "local" / "textures" / "realbank_atlas.bmp"

TILE = 256
COLS = 8
ROWS = 4
ATLAS_W = TILE * COLS
ATLAS_H = TILE * ROWS

SCALE = 0.745
YAW = math.radians(90.0)
TRANSLATE = (-0.6, 6.0, 31.9)


def load_archive() -> fivefury.rpf.archive.RpfArchive:
    if not RPF.exists():
        raise SystemExit(f"[realbank] missing {RPF}")
    return fivefury.load_rpf(str(RPF))


def read_standalone(archive, name: str) -> bytes:
    entry = archive.find_entry(name)
    if entry is None:
        raise SystemExit(f"[realbank] {name} not found in {RPF.name}")
    return archive.read_entry_standalone(entry)


def load_textures(archive) -> dict[str, object]:
    textures: dict[str, object] = {}
    for dict_name in TEXTURE_DICTS:
        try:
            ytd = fivefury.read_ytd(read_standalone(archive, dict_name))
        except Exception as exc:  # noqa: BLE001 - a missing dict is not fatal
            print(f"[realbank] texture dict {dict_name} skipped: {exc}")
            continue
        for tex in ytd.textures:
            textures.setdefault(tex.name.lower(), tex)
    print(f"[realbank] {len(textures)} textures available")
    return textures


def decode_texture(tex) -> Image.Image | None:
    tmp = REPO / "prologue" / "assets" / "local" / ".realbank_tmp.dds"
    try:
        tmp.write_bytes(tex.to_dds_bytes())
        image = Image.open(tmp).convert("RGBA")
    except Exception as exc:  # noqa: BLE001 - fall back to a grey tile
        print(f"[realbank] texture {getattr(tex, 'name', '?')} undecodable: {exc}")
        return None
    finally:
        tmp.unlink(missing_ok=True)
    return image.resize((TILE, TILE), Image.LANCZOS)


def diffuse_name(material) -> str | None:
    for ref in getattr(material, "textures", []) or []:
        if getattr(ref, "parameter_name", "") == "DiffuseSampler":
            return ref.name
    for ref in getattr(material, "textures", []) or []:
        name = getattr(ref, "name", "") or ""
        low = name.lower()
        if not (low.endswith("_n") or low.endswith("_s")):
            return name
    return None


def main() -> int:
    archive = load_archive()
    drawable = fivefury.read_ydr(read_standalone(archive, YDR_NAME))
    textures = load_textures(archive)
    meshes = list(drawable.iter_meshes())
    print(f"[realbank] {len(meshes)} meshes, {len(drawable.materials)} materials")

    tiles: dict[str, int] = {}
    tile_images: list[Image.Image] = []
    for mesh in meshes:
        index = getattr(mesh, "material_index", 0) or 0
        material = drawable.materials[index] if index < len(drawable.materials) else None
        name = diffuse_name(material) if material is not None else None
        key = (name or f"material_{index}").lower()
        if key in tiles:
            continue
        tiles[key] = len(tile_images)
        tex = textures.get(key)
        image = decode_texture(tex) if tex is not None else None
        tile_images.append(image or Image.new("RGBA", (TILE, TILE), (128, 128, 128, 255)))
        if tex is None:
            print(f"[realbank] no texture for material {index} ({key})")

    if len(tile_images) > COLS * ROWS:
        raise SystemExit(f"[realbank] too many textures ({len(tile_images)}) for the atlas")

    atlas = Image.new("RGBA", (ATLAS_W, ATLAS_H), (128, 128, 128, 255))
    for slot, image in enumerate(tile_images):
        cx, cy = slot % COLS, slot // COLS
        atlas.paste(image, (cx * TILE, cy * TILE))
    OUT_BMP.parent.mkdir(parents=True, exist_ok=True)
    atlas.convert("RGB").save(OUT_BMP, format="BMP")
    print(f"[realbank] atlas -> {OUT_BMP.relative_to(REPO)} ({len(tile_images)} tiles)")

    positions: list[float] = []
    normals: list[float] = []
    uvs: list[float] = []
    indices: list[int] = []
    ca, sa = math.cos(YAW), math.sin(YAW)
    tx, ty, tz = TRANSLATE
    for mesh in meshes:
        index = getattr(mesh, "material_index", 0) or 0
        material = drawable.materials[index] if index < len(drawable.materials) else None
        name = diffuse_name(material) if material is not None else None
        key = (name or f"material_{index}").lower()
        slot = tiles[key]
        cx, cy = slot % COLS, slot // COLS
        u0, v0 = cx * TILE / ATLAS_W, cy * TILE / ATLAS_H
        du, dv = TILE / ATLAS_W, TILE / ATLAS_H

        base = len(positions) // 3
        mesh_normals = getattr(mesh, "normals", None)
        coords = mesh.texcoords[0] if getattr(mesh, "texcoords", None) else None
        for i, p in enumerate(mesh.positions):
            x, y, z = p.x * SCALE, p.y * SCALE, p.z * SCALE
            x, z = x * ca + z * sa, -x * sa + z * ca
            positions += (x + tx, y + ty, z + tz)
            if mesh_normals is not None and len(mesh_normals) == len(mesh.positions):
                nx, ny, nz = mesh_normals[i].x, mesh_normals[i].y, mesh_normals[i].z
                nx, nz = nx * ca + nz * sa, -nx * sa + nz * ca
                normals += (nx, ny, nz)
            else:
                normals += (0.0, 1.0, 0.0)
            if coords is not None and len(coords) == len(mesh.positions):
                u, v = coords[i].x % 1.0, coords[i].y % 1.0
                uvs += (u0 + u * du, v0 + v * dv)
            else:
                uvs += (u0, v0)
        indices += [base + int(i) for i in mesh.indices]

    write_glb(positions, normals, uvs, indices)
    print(
        f"[realbank] {len(indices) // 3} triangles -> {OUT_GLB.relative_to(REPO)}"
    )
    return 0


def write_glb(positions, normals, uvs, indices) -> None:
    pos = struct.pack(f"<{len(positions)}f", *positions)
    nrm = struct.pack(f"<{len(normals)}f", *normals)
    tex = struct.pack(f"<{len(uvs)}f", *uvs)
    idx = struct.pack(f"<{len(indices)}I", *indices)

    def pad4(data: bytes) -> bytes:
        return data + b"\x00" * ((4 - len(data) % 4) % 4)

    pos, nrm, tex, idx = pad4(pos), pad4(nrm), pad4(tex), pad4(idx)
    blob = pos + nrm + tex + idx
    offsets = [0, len(pos), len(pos) + len(nrm), len(pos) + len(nrm) + len(tex)]

    xs, ys, zs = positions[0::3], positions[1::3], positions[2::3]
    doc = {
        "asset": {"version": "2.0", "generator": "ferge import_realbank"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [
            {
                "primitives": [
                    {
                        "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                        "indices": 3,
                        "mode": 4,
                    }
                ]
            }
        ],
        "buffers": [{"byteLength": len(blob)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": offsets[0], "byteLength": len(pos), "target": 34962},
            {"buffer": 0, "byteOffset": offsets[1], "byteLength": len(nrm), "target": 34962},
            {"buffer": 0, "byteOffset": offsets[2], "byteLength": len(tex), "target": 34962},
            {"buffer": 0, "byteOffset": offsets[3], "byteLength": len(idx), "target": 34963},
        ],
        "accessors": [
            {
                "bufferView": 0,
                "componentType": 5126,
                "count": len(positions) // 3,
                "type": "VEC3",
                "min": [min(xs), min(ys), min(zs)],
                "max": [max(xs), max(ys), max(zs)],
            },
            {"bufferView": 1, "componentType": 5126, "count": len(normals) // 3, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": len(uvs) // 2, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5125, "count": len(indices), "type": "SCALAR"},
        ],
    }

    import json

    jdoc = json.dumps(doc, separators=(",", ":")).encode()
    jdoc += b" " * ((4 - len(jdoc) % 4) % 4)
    total = 12 + 8 + len(jdoc) + 8 + len(blob)
    glb = (
        b"glTF"
        + struct.pack("<II", 2, total)
        + struct.pack("<I", len(jdoc))
        + b"JSON"
        + jdoc
        + struct.pack("<I", len(blob))
        + b"BIN\x00"
        + blob
    )
    OUT_GLB.parent.mkdir(parents=True, exist_ok=True)
    OUT_GLB.write_bytes(glb)


if __name__ == "__main__":
    sys.exit(main())
