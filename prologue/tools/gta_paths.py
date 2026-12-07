"""Resolve where the user's own GTA V files live.

The prologue never ships GTA V data. It reads whatever the user already has on
disk, copies it (never moves it) into the gitignored ``prologue/assets/local``
tree, and converts it into the engine's formats. When nothing is found the
pipeline reports "fallback mode" and the game runs on its procedural level.

Resolution order:

1. ``FERGE_GTA_ROOT`` environment variable (a GTA V install directory).
2. The usual Windows install locations.
3. Already-extracted loose files inside the repository (``game/assets/extracted``),
   which is the converted pool this repository already carries.

Every helper returns plain paths so the other tools stay importable and testable
without touching the filesystem besides ``exists()``.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

#: Extracted-file trees that the repo already carries (gitignored). These are
#: the primary source for this project: they only contain the handful of assets
#: the mission needs, so conversion stays fast.
EXTRACTED_ROOTS = [
    REPO_ROOT / "game" / "assets" / "extracted",
    REPO_ROOT / "prologue" / "assets" / "local" / "raw",
]

INSTALL_CANDIDATES = [
    Path(r"D:\Games\Grand Theft Auto V"),
    Path(r"C:\Program Files\Rockstar Games\Grand Theft Auto V"),
    Path(r"C:\Program Files (x86)\Rockstar Games\Grand Theft Auto V"),
    Path(r"C:\Program Files\Epic Games\GTAV"),
    Path(r"D:\SteamLibrary\steamapps\common\Grand Theft Auto V"),
    Path(r"C:\Program Files (x86)\Steam\steamapps\common\Grand Theft Auto V"),
]

#: Relative paths (from an extracted root) for every source file the mission
#: needs. Missing entries are skipped, not fatal.
SOURCES = {
    # -- characters ---------------------------------------------------------
    "michael_uppr": "peds_loose/player_zero/uppr_000_u.ydd",
    "michael_head": "peds_loose/player_zero/head_000_r.ydd",
    "michael_lowr": "peds_loose/player_zero/lowr_000_u.ydd",
    "trevor_uppr": "player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/uppr_000_u.ydd",
    "trevor_head": "player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/head_000_r.ydd",
    "trevor_lowr": "player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/lowr_000_u.ydd",
    "trevor_feet": "player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/feet_000_u.ydd",
    "brad_uppr": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/uppr_000_u.ydd",
    "brad_head": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_000_r.ydd",
    "brad_lowr": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/lowr_000_u.ydd",
    "brad_feet": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/feet_000_u.ydd",
    "guard_uppr": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/uppr_000_u.ydd",
    "guard_head": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/head_000_r.ydd",
    "guard_lowr": "cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/lowr_000_u.ydd",
    "snowcop": "snowcop_loose/s_m_m_snowcop_01.ydd",
    # -- vehicles -----------------------------------------------------------
    "rancherxl": "vehicles_loose/rancherxl.yft",
    "policeold1": "vehicles_loose/policeold1.yft",
    # -- props / weapons ----------------------------------------------------
    "vault_door": "props_loose/ch_prop_ch_vault_d_door_01a.ydr",
    "cash_pile": "cash_loose/prop_anim_cash_pile_01.ydr",
    "carbine": "weapons_loose/w_ar_carbinerifle.ydr",
    "pistol": "weapons_loose/w_pi_pistol.ydr",
    "bank_building": "prologue_building_loose/plg_06_cash_depot_building.ydr",
}

#: Texture PNG sets that already exist in the repo, keyed by the atlas name the
#: engine expects in ``assets/local/textures``.
TEXTURE_SETS = {
    "bank": "bank",
    "carbine": "carbine_png",
    "cutspeds": "cutspeds_png",
    "michael": "michael_png",
    "rancherxl": "rancherxl_png",
    "policeold1": "policeold1_png",
    "snowcop": "snowcop_png",
}


def _repo_textures_root() -> Path:
    return REPO_ROOT / "game" / "assets" / "textures"


def find_install() -> Path | None:
    """GTA V install directory, if the user has one."""
    env = os.environ.get("FERGE_GTA_ROOT")
    if env:
        p = Path(env)
        if p.is_dir():
            return p
        print(f"[gta_paths] FERGE_GTA_ROOT is set but not a directory: {p}", file=sys.stderr)
    for cand in INSTALL_CANDIDATES:
        if (cand / "GTA5.exe").exists():
            return cand
    return None


def find_extracted() -> Path | None:
    """Root of already-extracted loose files inside the repo."""
    for cand in EXTRACTED_ROOTS:
        if cand.is_dir() and any(cand.iterdir()):
            return cand
    return None


def resolve_source(name: str) -> Path | None:
    """Absolute path of one named source file, or ``None`` when absent."""
    rel = SOURCES.get(name)
    if rel is None:
        return None
    root = find_extracted()
    if root is not None:
        p = root / rel
        if p.exists():
            return p
    return None


def resolve_texture_set(name: str) -> Path | None:
    """Directory of already-converted PNGs, or ``None``.

    ``name`` may be either a key of :data:`TEXTURE_SETS` or the directory name
    itself.
    """
    sub = TEXTURE_SETS.get(name, name)
    p = _repo_textures_root() / sub
    return p if p.is_dir() else None


def describe() -> str:
    install = find_install()
    extracted = find_extracted()
    bits = []
    bits.append(f"install={install}" if install else "install=<none>")
    bits.append(f"extracted={extracted}" if extracted else "extracted=<none>")
    return " | ".join(bits)


if __name__ == "__main__":
    print(f"[gta_paths] repo root: {REPO_ROOT}")
    print(f"[gta_paths] {describe()}")
    found = 0
    for name in SOURCES:
        p = resolve_source(name)
        if p:
            found += 1
            print(f"  ok   {name:16s} {p}")
        else:
            print(f"  --   {name:16s} <missing>")
    print(f"[gta_paths] {found}/{len(SOURCES)} sources resolved")
