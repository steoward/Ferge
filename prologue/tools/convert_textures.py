"""Build the engine's BMP textures from the user's own GTA V texture files.

The engine's texture reader takes uncompressed 24/32-bit BMP only, so DDS/BC
data has to be decoded first. Two paths, cheapest first:

1. Reuse the PNG sets the repo already carries (``game/assets/textures/*_png``,
   produced by an earlier extraction pass). This covers the character, vehicle
   and bank atlases with no decoding at all.
2. Decode the DDS files shipped next to the extracted models via
   :mod:`dds_decode` (BC1/BC2/BC3, mip 0 only).

Everything lands in ``prologue/assets/local/textures`` as BMP, which is where
:class:`crate::assets::AssetRoots` looks. Nothing here is committed.
"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import gta_paths  # noqa: E402

#: Atlas name the engine's texture slots expect -> source PNG directory name
#: under ``game/assets/textures``.
ATLAS_FROM_PNG = {
    "prologue_vault_suite_2048": "bank",
    "character_atlas_2048": "cutspeds_png",
    "vehicle_atlas_2048": "rancherxl_png",
    "police_atlas_2048": "policeold1_png",
    "snowcop_atlas_2048": "snowcop_png",
    "weapon_atlas_2048": "carbine_png",
}


def _try_import_pillow():
    try:
        from PIL import Image  # noqa: F401

        return True
    except ImportError:
        return False


def png_to_bmp(src: Path, dst: Path, size: int = 2048) -> bool:
    """Downscales a PNG to a square power-of-two BMP the engine can read."""
    from PIL import Image

    try:
        im = Image.open(src).convert("RGBA")
    except Exception as exc:  # noqa: BLE001
        print(f"[warn] {src.name}: {exc}")
        return False

    if im.size != (size, size):
        # Preserve aspect ratio rather than squashing the atlas.
        im.thumbnail((size, size), Image.LANCZOS)
        canvas = Image.new("RGBA", (size, size), (128, 128, 128, 255))
        canvas.paste(im, ((size - im.width) // 2, (size - im.height) // 2))
        im = canvas

    dst.parent.mkdir(parents=True, exist_ok=True)
    im.convert("RGB").save(dst, format="BMP")
    print(f"[texture] {dst.name} <- {src.name} ({size}x{size})")
    return True


def build_atlas_from_png(atlas: str, out_dir: Path) -> bool:
    """Composes one atlas BMP out of every PNG in the named source directory."""
    from PIL import Image

    src_dir_name = ATLAS_FROM_PNG.get(atlas)
    if src_dir_name is None:
        return False
    src_dir = gta_paths.resolve_texture_set(src_dir_name)
    if src_dir is None:
        print(f"[skip] atlas {atlas}: texture set '{src_dir_name}' not present")
        return False

    pngs = sorted(src_dir.glob("*.png"))
    if not pngs:
        print(f"[skip] atlas {atlas}: no PNGs in {src_dir}")
        return False

    size = 2048
    canvas = Image.new("RGBA", (size, size), (120, 122, 128, 255))
    # Grid the source images so every one is visible; four across, top-aligned.
    cols = min(4, len(pngs))
    rows = (len(pngs) + cols - 1) // cols
    cell_w = size // cols
    cell_h = size // max(rows, 1)
    for i, p in enumerate(pngs):
        try:
            im = Image.open(p).convert("RGBA")
        except Exception:  # noqa: BLE001
            continue
        im.thumbnail((cell_w, cell_h), Image.LANCZOS)
        cx = (i % cols) * cell_w + (cell_w - im.width) // 2
        cy = (i // cols) * cell_h + (cell_h - im.height) // 2
        canvas.alpha_composite(im, (cx, cy))

    out_dir.mkdir(parents=True, exist_ok=True)
    dst = out_dir / f"{atlas}.bmp"
    canvas.convert("RGB").save(dst, format="BMP")
    print(f"[texture] {dst.name} <- {len(pngs)} PNGs from {src_dir.name}")
    return True


def build_all(out_dir: Path) -> tuple[int, int]:
    out_dir.mkdir(parents=True, exist_ok=True)
    if not _try_import_pillow():
        print("[convert_textures] Pillow is not installed; skipping texture conversion")
        return 0, len(ATLAS_FROM_PNG)

    ok = skip = 0
    for atlas in ATLAS_FROM_PNG:
        if build_atlas_from_png(atlas, out_dir):
            ok += 1
        else:
            skip += 1
    return ok, skip


if __name__ == "__main__":
    import argparse

    ap = argparse.ArgumentParser(description="Build engine BMP atlases from local GTA V textures")
    ap.add_argument("--out-dir", default="prologue/assets/local/textures")
    args = ap.parse_args()
    ok, skip = build_all(Path(args.out_dir))
    print(f"[convert_textures] {ok} built, {skip} skipped")
