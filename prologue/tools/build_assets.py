"""Run the whole Prologue asset pipeline, in order, idempotently.

    python prologue/tools/build_assets.py              # build everything
    python prologue/tools/build_assets.py --check      # verify only, non-zero on gaps
    python prologue/tools/build_assets.py --check --allow-missing   # CI mode

Stages
------
1. ``paths``    resolve where the user's GTA V files live (``gta_paths``).
2. ``models``   GTA V meshes -> FERGEMSH ``.bin`` (``convert_models``).
3. ``glb``      FERGEMSH -> glTF binary for Blender and the engine.
4. ``textures`` repo PNG atlases -> 24-bit BMP the engine can read.
5. ``sfx``      procedural WAV effects (no third-party audio).
6. ``level``    headless Blender build of Ludendorff -> GLB + ``level.json``.

Every stage writes a ``.stamp`` file holding a hash of its inputs, so a rerun
with unchanged inputs is a no-op. ``--check`` never writes: it prints the
expected/actual table and exits non-zero when something is missing, unless
``--allow-missing`` is given, in which case the game's procedural fallback is
declared and the exit status stays 0.

Nothing here copies GTA V data into version control: the outputs live under
``prologue/assets/local`` and ``prologue/assets/generated``, both gitignored.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import gta_paths  # noqa: E402

REPO_ROOT = gta_paths.REPO_ROOT
PROLOGUE = REPO_ROOT / "prologue"
LOCAL = PROLOGUE / "assets" / "local"
GENERATED = PROLOGUE / "assets" / "generated"
AUDIO = PROLOGUE / "assets" / "audio"
MODELS = LOCAL / "models"
GLB = LOCAL / "glb"
TEXTURES = LOCAL / "textures"

STAMPS = LOCAL / ".stamps"

#: Model names the engine's roster asks for (see ``prologue/src/assets.rs``).
EXPECTED_MODELS = [
    "michael",
    "trevor",
    "brad",
    "guard",
    "police_trooper",
    "rancherxl",
    "policeold1",
    "carbine",
    "pistol",
    "vault_door",
    "cash_pile",
    "bank_building",
]

#: Atlas BMPs the engine's texture slots look for.
EXPECTED_TEXTURES = [
    "prologue_vault_suite_2048.bmp",
    "character_atlas_2048.bmp",
    "vehicle_atlas_2048.bmp",
    "police_atlas_2048.bmp",
    "snowcop_atlas_2048.bmp",
    "weapon_atlas_2048.bmp",
]

EXPECTED_SFX = [
    "pistol.wav",
    "rifle.wav",
    "explosion.wav",
    "alarm.wav",
    "siren.wav",
    "wind.wav",
    "cash.wav",
    "impact.wav",
    "train_horn.wav",
    "train_crash.wav",
]

BLENDER_CANDIDATES = [
    Path(r"C:\Program Files\Blender Foundation\Blender 5.2\blender.exe"),
    Path(r"C:\Program Files\Blender Foundation\Blender 5.1\blender.exe"),
    Path(r"C:\Program Files\Blender Foundation\Blender 5.0\blender.exe"),
    Path(r"C:\Program Files\Blender Foundation\Blender 4.5\blender.exe"),
]


# ---------------------------------------------------------------------------
# Stamps
# ---------------------------------------------------------------------------


def _digest(*parts: str) -> str:
    h = hashlib.sha256()
    for part in parts:
        h.update(part.encode("utf-8", "replace"))
        h.update(b"\0")
    return h.hexdigest()[:16]


def _stamp_path(stage: str) -> Path:
    return STAMPS / f"{stage}.stamp"


def _read_stamp(stage: str) -> str | None:
    p = _stamp_path(stage)
    return p.read_text(encoding="utf-8").strip() if p.exists() else None


def _write_stamp(stage: str, digest: str) -> None:
    STAMPS.mkdir(parents=True, exist_ok=True)
    _stamp_path(stage).write_text(digest + "\n", encoding="utf-8")


def _up_to_date(stage: str, digest: str) -> bool:
    return _read_stamp(stage) == digest


# ---------------------------------------------------------------------------
# Stages
# ---------------------------------------------------------------------------


def stage_paths(force: bool) -> bool:
    """Reports which source tree the conversion will read from."""
    extracted = gta_paths.find_extracted()
    install = gta_paths.find_install()
    print(f"[paths] install  : {install or '<none>'}")
    print(f"[paths] extracted: {extracted or '<none>'}")
    if extracted is None and install is None:
        print("[paths] no GTA V data found - the game will use its procedural level")
        return False
    found = sum(1 for name in gta_paths.SOURCES if gta_paths.resolve_source(name))
    print(f"[paths] sources  : {found}/{len(gta_paths.SOURCES)} resolved")
    return found > 0


def stage_models(force: bool) -> bool:
    import convert_models

    sources = [
        str(gta_paths.resolve_source(name) or "")
        for name in list(convert_models.PED_PARTS) + list(convert_models.SINGLE)
    ]
    digest = _digest("models", *sources)
    if not force and _up_to_date("models", digest) and MODELS.is_dir():
        print("[models] up to date")
        return True

    MODELS.mkdir(parents=True, exist_ok=True)
    ok, skipped = convert_models.convert_all(MODELS)
    print(f"[models] {ok} converted, {skipped} skipped -> {MODELS}")
    if ok:
        _write_stamp("models", digest)
    return ok > 0


def stage_glb(force: bool) -> bool:
    import bin_to_glb

    bins = sorted(MODELS.glob("*.bin"))
    digest = _digest("glb", *[f"{p.name}:{p.stat().st_size}" for p in bins])
    if not force and _up_to_date("glb", digest) and GLB.is_dir():
        print("[glb] up to date")
        return True

    count = bin_to_glb.convert_dir(MODELS, GLB)
    print(f"[glb] {count} files -> {GLB}")
    if count:
        _write_stamp("glb", digest)
    return count > 0


def stage_textures(force: bool) -> bool:
    import convert_textures

    sources = []
    for atlas, sub in convert_textures.ATLAS_FROM_PNG.items():
        d = gta_paths.resolve_texture_set(sub)
        if d is not None:
            sources.append(f"{atlas}:{d.name}:{len(list(d.glob('*.png')))}")
    digest = _digest("textures", *sources)
    if not force and _up_to_date("textures", digest) and TEXTURES.is_dir():
        print("[textures] up to date")
        return True

    ok, skipped = convert_textures.build_all(TEXTURES)
    print(f"[textures] {ok} built, {skipped} skipped -> {TEXTURES}")
    if ok:
        _write_stamp("textures", digest)
    return ok > 0


def stage_sfx(force: bool) -> bool:
    import gen_sfx

    digest = _digest("sfx", *gen_sfx.EFFECTS)
    if not force and _up_to_date("sfx", digest) and AUDIO.is_dir():
        print("[sfx] up to date")
        return True

    n = gen_sfx.generate_all(AUDIO)
    print(f"[sfx] {n} effects -> {AUDIO}")
    if n:
        _write_stamp("sfx", digest)
    return n > 0


def find_blender() -> Path | None:
    env = os.environ.get("FERGE_BLENDER")
    if env:
        p = Path(env)
        if p.exists():
            return p
    for cand in BLENDER_CANDIDATES:
        if cand.exists():
            return cand
    return None


def stage_level(force: bool) -> bool:
    """Runs the headless Blender build.

    Skipped (not failed) when Blender is absent: the engine then loads the
    procedural level, which is the same layout.
    """
    blender = find_blender()
    if blender is None:
        print("[level] Blender not found - procedural level will be used")
        return False

    script = PROLOGUE / "tools" / "blender" / "build_level.py"
    glbs = sorted(GLB.glob("*.glb"))
    digest = _digest(
        "level",
        script.read_text(encoding="utf-8"),
        *[f"{p.name}:{p.stat().st_size}" for p in glbs],
    )
    if not force and _up_to_date("level", digest) and (GENERATED / "level.json").exists():
        print("[level] up to date")
        return True

    cmd = [
        str(blender),
        "--background",
        "--factory-startup",
        "--python",
        str(script),
        "--",
        "--assets",
        str(LOCAL),
        "--out",
        str(GENERATED),
    ]
    print(f"[level] {blender.name} --background ...")
    proc = subprocess.run(cmd, capture_output=True, text=True)
    for line in proc.stdout.splitlines():
        if line.startswith("[blender]"):
            print("  " + line)
    if proc.returncode != 0:
        print("[level] Blender failed:")
        print(proc.stderr[-2000:])
        return False
    _write_stamp("level", digest)
    return (GENERATED / "level.json").exists()


# ---------------------------------------------------------------------------
# Check
# ---------------------------------------------------------------------------


def check() -> tuple[list[str], list[str]]:
    """Returns ``(present, missing)`` human-readable rows."""
    present: list[str] = []
    missing: list[str] = []

    for name in EXPECTED_MODELS:
        p = MODELS / f"{name}.bin"
        (present if p.exists() else missing).append(f"model   {name}.bin")

    for name in EXPECTED_MODELS:
        p = GLB / f"{name}.glb"
        (present if p.exists() else missing).append(f"glb     {name}.glb")

    for name in EXPECTED_TEXTURES:
        p = TEXTURES / name
        (present if p.exists() else missing).append(f"texture {name}")

    for name in EXPECTED_SFX:
        p = AUDIO / name
        (present if p.exists() else missing).append(f"sfx     {name}")

    manifest = GENERATED / "level.json"
    if manifest.exists():
        try:
            doc = json.loads(manifest.read_text(encoding="utf-8"))
            objs = len(doc.get("static_objects", []))
            present.append(f"level   level.json ({objs} static objects)")
        except Exception as exc:  # noqa: BLE001
            missing.append(f"level   level.json (unreadable: {exc})")
    else:
        missing.append("level   level.json")

    return present, missing


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main() -> int:
    ap = argparse.ArgumentParser(description="Build the Prologue's assets")
    ap.add_argument("--check", action="store_true", help="verify outputs, build nothing")
    ap.add_argument(
        "--allow-missing",
        action="store_true",
        help="with --check: exit 0 even when assets are absent (fallback mode)",
    )
    ap.add_argument("--force", action="store_true", help="ignore the .stamp files")
    ap.add_argument("--skip-blender", action="store_true", help="do not run Blender")
    args = ap.parse_args()

    if args.check:
        present, missing = check()
        for row in present:
            print(f"  ok   {row}")
        for row in missing:
            print(f"  --   {row}")
        print(f"[check] {len(present)} present, {len(missing)} missing")
        if missing:
            if args.allow_missing:
                print("[check] fallback mode: the game will run on its procedural level")
                return 0
            return 1
        print("[check] all assets present")
        return 0

    STAMPS.mkdir(parents=True, exist_ok=True)
    have_sources = stage_paths(args.force)
    if not have_sources:
        print("[build_assets] no GTA V sources: the game will use its procedural level")
        stage_sfx(args.force)
        return 0

    stage_models(args.force)
    stage_glb(args.force)
    stage_textures(args.force)
    stage_sfx(args.force)
    if not args.skip_blender:
        stage_level(args.force)

    present, missing = check()
    print(f"[build_assets] {len(present)} present, {len(missing)} missing")
    for row in missing:
        print(f"  --   {row}")
    return 0 if not missing else 1


if __name__ == "__main__":
    raise SystemExit(main())
