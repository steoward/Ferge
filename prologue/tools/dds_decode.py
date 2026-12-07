"""Decode DDS (BC1/BC2/BC3) textures to RGBA.

Pillow 12 registers a DDS reader through ``PIL.DdsImagePlugin``, so most of the
time this module is a two-line wrapper. Some Pillow builds ship without it and
the extracted bank textures are exactly the files that matter, so a pure-Python
BC1/BC2/BC3 decoder is included as a fallback.

Only mip 0 is decoded: the engine samples with GL_LINEAR and builds no mip
chain, so the smaller levels would be dead weight.
"""

from __future__ import annotations

import struct
from pathlib import Path

DDS_MAGIC = b"DDS "
DDPF_FOURCC = 0x4
FOURCC_BC1 = b"DXT1"
FOURCC_BC2 = b"DXT3"
FOURCC_BC3 = b"DXT5"


def _pillow_decode(path: Path):
    try:
        from PIL import DdsImagePlugin  # noqa: F401 - registers the plugin
        from PIL import Image
    except ImportError:
        return None
    try:
        im = Image.open(path)
    except Exception:  # noqa: BLE001
        return None
    return im.convert("RGBA")


# ---------------------------------------------------------------------------
# Pure-python BC decoding
# ---------------------------------------------------------------------------


def _rgb565(c: int) -> tuple[int, int, int]:
    r = (c >> 11) & 0x1F
    g = (c >> 5) & 0x3F
    b = c & 0x1F
    return (r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)


def _decode_color_block(block: bytes, out: list, w: int, h: int, x0: int, y0: int) -> None:
    """Decodes one 8-byte BC1 colour block into a flat RGBA byte list."""
    c0, c1, bits = struct.unpack_from("<HHI", block, 0)
    r0, g0, b0 = _rgb565(c0)
    r1, g1, b1 = _rgb565(c1)
    if c0 > c1:
        palette = [
            (r0, g0, b0, 255),
            (r1, g1, b1, 255),
            ((2 * r0 + r1) // 3, (2 * g0 + g1) // 3, (2 * b0 + b1) // 3, 255),
            ((r0 + 2 * r1) // 3, (g0 + 2 * g1) // 3, (b0 + 2 * b1) // 3, 255),
        ]
    else:
        palette = [
            (r0, g0, b0, 255),
            (r1, g1, b1, 255),
            ((r0 + r1) // 2, (g0 + g1) // 2, (b0 + b1) // 2, 255),
            (0, 0, 0, 0),
        ]
    for py in range(4):
        for px in range(4):
            x, y = x0 + px, y0 + py
            if x >= w or y >= h:
                continue
            idx = (bits >> (2 * (py * 4 + px))) & 0x3
            r, g, b, a = palette[idx]
            o = (y * w + x) * 4
            out[o] = r
            out[o + 1] = g
            out[o + 2] = b
            out[o + 3] = a


def _decode_alpha_block(block: bytes, out: list, w: int, h: int, x0: int, y0: int) -> None:
    """Decodes a BC3 8-byte alpha block, writing into the alpha channel."""
    a0, a1 = block[0], block[1]
    if a0 > a1:
        palette = [a0, a1] + [((7 - i) * a0 + i * a1) // 7 for i in range(1, 7)]
    else:
        palette = [a0, a1] + [((5 - i) * a0 + i * a1) // 5 for i in range(1, 5)] + [0, 255]
    bits = int.from_bytes(block[2:8], "little")
    for py in range(4):
        for px in range(4):
            x, y = x0 + px, y0 + py
            if x >= w or y >= h:
                continue
            idx = (bits >> (3 * (py * 4 + px))) & 0x7
            out[(y * w + x) * 4 + 3] = palette[idx]


def decode_bc(data: bytes, width: int, height: int, fourcc: bytes) -> bytearray:
    """Decodes BC1/BC2/BC3 payload (mip 0) to RGBA8."""
    out = bytearray(width * height * 4)
    block_bytes = 8 if fourcc == FOURCC_BC1 else 16
    bw, bh = max(1, (width + 3) // 4), max(1, (height + 3) // 4)
    need = bw * bh * block_bytes
    if len(data) < need:
        raise ValueError(f"truncated BC payload: need {need}, have {len(data)}")

    off = 0
    for by in range(bh):
        for bx in range(bw):
            x0, y0 = bx * 4, by * 4
            if fourcc == FOURCC_BC1:
                _decode_color_block(data[off : off + 8], out, width, height, x0, y0)
                off += 8
            elif fourcc == FOURCC_BC2:
                _decode_alpha_block(data[off : off + 8], out, width, height, x0, y0)
                _decode_color_block(data[off + 8 : off + 16], out, width, height, x0, y0)
                off += 16
            elif fourcc == FOURCC_BC3:
                _decode_alpha_block(data[off : off + 8], out, width, height, x0, y0)
                _decode_color_block(data[off + 8 : off + 16], out, width, height, x0, y0)
                off += 16
    return out


def _parse_dds(data: bytes) -> tuple[int, int, bytes, bytes]:
    if data[:4] != DDS_MAGIC:
        raise ValueError("not a DDS file")
    height, width = struct.unpack_from("<II", data, 12)
    pf_flags, fourcc = struct.unpack_from("<I4s", data, 80)
    if not pf_flags & DDPF_FOURCC:
        raise ValueError("DDS is not a FourCC (compressed) texture")
    if fourcc not in (FOURCC_BC1, FOURCC_BC2, FOURCC_BC3):
        raise ValueError(f"unsupported DDS format {fourcc!r}")
    return width, height, data[128:], fourcc


def load_dds(path: Path):
    """Returns a Pillow ``RGBA`` image for a DDS file, or raises ``ValueError``."""
    from PIL import Image

    im = _pillow_decode(path)
    if im is not None:
        return im
    width, height, payload, fourcc = _parse_dds(path.read_bytes())
    rgba = decode_bc(payload, width, height, fourcc)
    return Image.frombytes("RGBA", (width, height), bytes(rgba))


if __name__ == "__main__":
    import sys

    for arg in sys.argv[1:]:
        p = Path(arg)
        im = load_dds(p)
        print(f"{p.name}: {im.width}x{im.height} {im.mode}")
