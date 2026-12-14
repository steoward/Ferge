#!/usr/bin/env python3
"""Smoke test: drives the real Blender instance through the Ferge MCP socket.

Run with::

    python tools/blender_mcp/smoke_test.py

The test starts Blender in background mode with the pipeline addon loaded,
exercises the command surface, and verifies the answers. It exits non-zero
when a command misbehaves.
"""

from __future__ import annotations

import json
import os
import socket
import struct
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ADDON = HERE / "blender_addon" / "ferge_gta_pipeline.py"
HOST = "127.0.0.1"
PORT = int(os.environ.get("FERGE_TEST_PORT", "9877"))


def validate_glb(path: Path) -> int:
    data = path.read_bytes()
    magic, version, size = struct.unpack_from("<4sII", data)
    assert (magic, version, size) == (b"glTF", 2, len(data)), "invalid GLB header"
    offset = 12
    for expected in (b"JSON", b"BIN\x00"):
        length, kind = struct.unpack_from("<I4s", data, offset)
        assert kind == expected and length % 4 == 0, "invalid GLB chunk"
        offset += 8 + length
    assert offset == size, "GLB chunks must fill the declared file"
    return size


def find_blender() -> str:
    override = os.environ.get("FERGE_BLENDER_EXE")
    if override:
        return override
    for root in (Path("C:/Program Files/Blender Foundation"),):
        for candidate in sorted(root.glob("*/blender.exe")):
            return str(candidate)
    raise SystemExit("blender.exe not found; set FERGE_BLENDER_EXE")


def send(command: str, **payload) -> dict:
    request = {"command": command, **payload}
    with socket.create_connection((HOST, PORT), timeout=120.0) as connection:
        connection.sendall((json.dumps(request) + "\n").encode("utf-8"))
        buffer = b""
        while b"\n" not in buffer:
            chunk = connection.recv(65536)
            if not chunk:
                break
            buffer += chunk
    return json.loads(buffer.split(b"\n", 1)[0].decode("utf-8"))


def wait_for_port(timeout: float = 60.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection((HOST, PORT), timeout=0.5):
                return True
        except OSError:
            time.sleep(0.5)
    return False


def main() -> int:
    executable = find_blender()
    environment = dict(os.environ)
    environment["FERGE_BLENDER_PORT"] = str(PORT)
    # Blender is started with its full UI so that the glTF exporter, which
    # reads the window manager, behaves exactly as it does for an artist.
    command = [
        executable,
        "--factory-startup",
        "--python",
        str(ADDON),
        "--",
        "--serve",
    ]
    process = subprocess.Popen(
        command,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env=environment,
        text=True,
    )
    failures = []
    try:
        if not wait_for_port():
            print("FAIL: Blender command socket never opened", file=sys.stderr)
            return 1

        conventions = send("conventions")
        assert conventions["ok"], conventions
        assert conventions["layout"] == "GTAV1", conventions
        assert conventions["stride"] == 60, conventions
        assert "SKEL_Head" in conventions["humanoid_bones"], conventions
        assert len(conventions["humanoid_bones"]) >= 40, conventions
        assert len(conventions["face_morphs"]) >= 30, conventions
        assert conventions["shader_samplers"] == [
            "DiffuseSampler",
            "DetailSampler",
            "DiffuseExtraSampler",
            "BumpSampler",
            "SpecSampler",
            "TextureSamplerDiffPal",
        ], conventions
        print(f"ok  conventions: {len(conventions['humanoid_bones'])} bones, "
              f"{len(conventions['face_morphs'])} face morphs")

        send("scene.reset")

        rig = send("rig.humanoid", name="SKEL_ROOT")
        assert rig["ok"], rig
        assert "SKEL_Pelvis" in rig["bones"], rig
        assert "IK_L_Hand" in rig["bones"], rig
        print(f"ok  rig.humanoid: {len(rig['bones'])} bones")

        face = send("rig.face", name="FACIAL_Skel")
        assert face["ok"], face
        assert "FACIAL_skull" in face["morphs"], face
        print(f"ok  rig.face: {len(face['morphs'])} morph targets")

        vehicle = send("rig.vehicle", name="VEHICLE_ROOT")
        assert vehicle["ok"], vehicle
        assert "WHEEL_FL" in vehicle["bones"], vehicle
        print(f"ok  rig.vehicle: {len(vehicle['bones'])} bones")

        info = send("scene.info")
        assert info["ok"], info
        names = {obj["name"] for obj in info["objects"]}
        assert "SKEL_ROOT" in names, info
        assert "FACIAL_Skel" in names, info
        print(f"ok  scene.info: {len(info['objects'])} objects")

        bounds = send("mesh.bounds", name="FACIAL_Skel")
        assert bounds["ok"], bounds
        assert bounds["sphere_radius"] > 0.0, bounds
        print(f"ok  mesh.bounds: radius {bounds['sphere_radius']:.4f}")

        clip = send("anim.build_clip", name="a_jog_idle", frame_start=1, frame_end=30)
        assert clip["ok"], clip
        assert clip["action"] == "a_jog_idle", clip
        print("ok  anim.build_clip: a_jog_idle")

        output = Path(os.environ.get("TEMP", ".")) / "ferge_blender_smoke"
        output.mkdir(parents=True, exist_ok=True)
        descriptor = send(
            "export.rage_descriptor",
            objects=["FACIAL_Skel"],
            path=str(output / "face.rage.json"),
            name="face",
        )
        assert descriptor["ok"], descriptor
        payload = json.loads(Path(descriptor["path"]).read_text(encoding="utf-8"))
        assert payload["layout"] == "GTAV1", payload
        assert payload["stride"] == 60, payload
        assert payload["channels"][0] == "Position", payload
        assert payload["lod_distances"] == [9998.0] * 4, payload
        print(f"ok  export.rage_descriptor: {descriptor['path']}")

        glb = send("export.glb", objects=["FACIAL_Skel"], path=str(output / "face.glb"))
        assert glb["ok"], glb
        size = validate_glb(Path(glb["path"]))
        assert size > 512, f"glb too small: {size}"
        print(f"ok  export.glb: {size} bytes")

        prepare = send("mesh.prepare", name="FACIAL_Skel")
        assert prepare["ok"], prepare
        print("ok  mesh.prepare")

    except AssertionError as error:
        failures.append(str(error))
        print(f"FAIL: {error}", file=sys.stderr)
    finally:
        try:
            process.terminate()
            process.wait(timeout=10)
        except Exception:
            process.kill()
        try:
            output = process.stdout.read() if process.stdout else ""
        except Exception:
            output = ""
        if output:
            tail = "\n".join(output.strip().splitlines()[-40:])
            print("--- blender output (tail) ---", file=sys.stderr)
            print(tail, file=sys.stderr)

    if failures:
        print(f"{len(failures)} check(s) failed", file=sys.stderr)
        return 1
    print("all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
