"""FERGEMSH `.bin` -> glTF 2.0 binary (GLB).

The Blender level build imports the converted GTA meshes as geometry, so it
needs a format Blender can read. Blender reads glTF natively, and the engine's
``ow_asset::load_glb`` reads the same file, which keeps one authoring artefact
serving both sides.

The GLB written here is deliberately minimal: one node, one mesh, one primitive
per source mesh, with POSITION / NORMAL / TEXCOORD_0 / COLOR_0 and 32-bit
indices. No materials, no animations — the level build bakes material colour
into vertex colours and the engine binds atlases by texture slot.
"""

from __future__ import annotations

import json
import struct
from pathlib import Path

MAGIC = b"FERGEMSH"
VERTEX_BYTES = 48


def read_ferge_bin(path: Path) -> dict:
    """Parses a FERGEMSH file into plain Python lists."""
    data = path.read_bytes()
    if len(data) < 44 or data[:8] != MAGIC:
        raise ValueError(f"{path.name}: not a FERGEMSH file")

    vert_count, index_count = struct.unpack_from("<II", data, 12)
    bmin = struct.unpack_from("<3f", data, 20)
    bmax = struct.unpack_from("<3f", data, 32)

    vstart = 44
    vend = vstart + vert_count * VERTEX_BYTES
    if len(data) < vend + index_count * 4:
        raise ValueError(f"{path.name}: truncated FERGEMSH payload")

    positions = [0.0] * (vert_count * 3)
    normals = [0.0] * (vert_count * 3)
    uvs = [0.0] * (vert_count * 2)
    colors = [1.0] * (vert_count * 4)

    for i in range(vert_count):
        o = vstart + i * VERTEX_BYTES
        px, py, pz, nx, ny, nz, u, v, cr, cg, cb, ca = struct.unpack_from("<12f", data, o)
        positions[i * 3 : i * 3 + 3] = (px, py, pz)
        normals[i * 3 : i * 3 + 3] = (nx, ny, nz)
        uvs[i * 2 : i * 2 + 2] = (u, v)
        colors[i * 4 : i * 4 + 4] = (cr, cg, cb, ca)

    indices = list(struct.unpack_from(f"<{index_count}I", data, vend))
    return {
        "name": path.stem,
        "positions": positions,
        "normals": normals,
        "uvs": uvs,
        "colors": colors,
        "indices": indices,
        "bounds_min": list(bmin),
        "bounds_max": list(bmax),
        "vertex_count": vert_count,
    }


class _GlbBuilder:
    """Accumulates accessors/buffer views for one GLB."""

    def __init__(self) -> None:
        self.binary = bytearray()
        self.buffer_views: list[dict] = []
        self.accessors: list[dict] = []

    def _view(self, payload: bytes, target: int) -> int:
        while len(self.binary) % 4:
            self.binary.append(0)
        offset = len(self.binary)
        self.binary.extend(payload)
        self.buffer_views.append(
            {"buffer": 0, "byteOffset": offset, "byteLength": len(payload), "target": target}
        )
        return len(self.buffer_views) - 1

    def floats(self, values: list[float], kind: str, target: int = 34962) -> int:
        view = self._view(struct.pack(f"<{len(values)}f", *values), target)
        comps = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}[kind]
        count = len(values) // comps
        accessor = {
            "bufferView": view,
            "componentType": 5126,
            "count": count,
            "type": kind,
        }
        if kind == "VEC3":
            accessor["min"] = [
                min(values[i::comps]) for i in range(comps)
            ]
            accessor["max"] = [
                max(values[i::comps]) for i in range(comps)
            ]
        self.accessors.append(accessor)
        return len(self.accessors) - 1

    def uints(self, values: list[int]) -> int:
        view = self._view(struct.pack(f"<{len(values)}I", *values), 34963)
        self.accessors.append(
            {
                "bufferView": view,
                "componentType": 5125,
                "count": len(values),
                "type": "SCALAR",
            }
        )
        return len(self.accessors) - 1


def bin_to_glb(src: Path, dst: Path) -> dict:
    """Converts one FERGEMSH file. Returns the glTF JSON document."""
    mesh = read_ferge_bin(src)
    builder = _GlbBuilder()

    pos = builder.floats(mesh["positions"], "VEC3")
    norm = builder.floats(mesh["normals"], "VEC3")
    uv = builder.floats(mesh["uvs"], "VEC2")
    col = builder.floats(mesh["colors"], "VEC4")
    idx = builder.uints(mesh["indices"])

    doc = {
        "asset": {"version": "2.0", "generator": "ferge bin_to_glb"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0, "name": mesh["name"]}],
        "meshes": [
            {
                "name": mesh["name"],
                "primitives": [
                    {
                        "attributes": {
                            "POSITION": pos,
                            "NORMAL": norm,
                            "TEXCOORD_0": uv,
                            "COLOR_0": col,
                        },
                        "indices": idx,
                        "mode": 4,
                    }
                ],
            }
        ],
        "accessors": builder.accessors,
        "bufferViews": builder.buffer_views,
        "buffers": [{"byteLength": len(builder.binary)}],
    }

    json_bytes = json.dumps(doc, separators=(",", ":")).encode("utf-8")
    while len(json_bytes) % 4:
        json_bytes += b" "
    bin_bytes = bytes(builder.binary)
    while len(bin_bytes) % 4:
        bin_bytes += b"\x00"

    total = 12 + 8 + len(json_bytes) + 8 + len(bin_bytes)
    dst.parent.mkdir(parents=True, exist_ok=True)
    with open(dst, "wb") as fh:
        fh.write(struct.pack("<4sII", b"glTF", 2, total))
        fh.write(struct.pack("<I4s", len(json_bytes), b"JSON"))
        fh.write(json_bytes)
        fh.write(struct.pack("<I4s", len(bin_bytes), b"BIN\x00"))
        fh.write(bin_bytes)

    return doc


def convert_dir(src_dir: Path, dst_dir: Path) -> int:
    """Converts every ``*.bin`` in ``src_dir``. Returns the number written."""
    dst_dir.mkdir(parents=True, exist_ok=True)
    count = 0
    for src in sorted(src_dir.glob("*.bin")):
        dst = dst_dir / f"{src.stem}.glb"
        try:
            doc = bin_to_glb(src, dst)
        except Exception as exc:  # noqa: BLE001
            print(f"[skip] {src.name}: {exc}")
            continue
        prim = doc["meshes"][0]["primitives"][0]
        tris = doc["accessors"][prim["indices"]]["count"] // 3
        verts = doc["accessors"][prim["attributes"]["POSITION"]]["count"]
        print(f"[glb] {dst.name} <- {src.name} ({verts} verts, {tris} tris)")
        count += 1
    return count


if __name__ == "__main__":
    import argparse

    ap = argparse.ArgumentParser(description="Convert FERGEMSH .bin files to GLB")
    ap.add_argument("--src", default="prologue/assets/local/models")
    ap.add_argument("--dst", default="prologue/assets/local/glb")
    args = ap.parse_args()
    n = convert_dir(Path(args.src), Path(args.dst))
    print(f"[bin_to_glb] {n} files converted")
