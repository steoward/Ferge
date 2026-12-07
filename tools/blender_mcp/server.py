#!/usr/bin/env python3
"""MCP server that drives Blender through the Ferge GTA pipeline addon.

The server speaks the Model Context Protocol over stdio and forwards every
tool call to a running Blender instance over a local TCP socket. If Blender is
not running it can launch it in background mode with the pipeline addon
pre-loaded.

Usage::

    # terminal 1 (optional - the server can launch Blender itself)
    blender.exe --python tools/blender_mcp/blender_addon/ferge_gta_pipeline.py -- --serve

    # terminal 2
    python tools/blender_mcp/server.py

Environment variables:
    ``FERGE_BLENDER_EXE``   path to ``blender.exe`` (auto-detected on Windows)
    ``FERGE_BLENDER_HOST``  command socket host (default ``127.0.0.1``)
    ``FERGE_BLENDER_PORT``  command socket port (default ``9876``)
    ``FERGE_BLENDER_AUTOSTART`` ``1`` to launch Blender automatically
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Dict, List, Optional

try:
    from mcp.server import Server
    from mcp.server.stdio import stdio_server
    from mcp.types import TextContent, Tool
except ImportError:  # pragma: no cover - the SDK is optional at import time
    Server = None  # type: ignore[assignment]
    stdio_server = None  # type: ignore[assignment]
    TextContent = None  # type: ignore[assignment]
    Tool = None  # type: ignore[assignment]


HERE = Path(__file__).resolve().parent
ADDON = HERE / "blender_addon" / "ferge_gta_pipeline.py"

HOST = os.environ.get("FERGE_BLENDER_HOST", "127.0.0.1")
PORT = int(os.environ.get("FERGE_BLENDER_PORT", "9876"))
AUTOSTART = os.environ.get("FERGE_BLENDER_AUTOSTART", "0") == "1"


# --------------------------------------------------------------------------
# Blender connection
# --------------------------------------------------------------------------


def find_blender() -> Optional[str]:
    """Locates ``blender.exe`` on this host."""
    override = os.environ.get("FERGE_BLENDER_EXE")
    if override and Path(override).exists():
        return override
    candidates: List[Path] = []
    if sys.platform == "win32":
        for root in (
            Path("C:/Program Files/Blender Foundation"),
            Path("C:/Program Files (x86)/Blender Foundation"),
        ):
            if root.exists():
                candidates.extend(sorted(root.glob("*/blender.exe")))
    else:
        for name in ("blender",):
            found = subprocess.run(
                ["which", name], capture_output=True, text=True, check=False
            ).stdout.strip()
            if found:
                return found
    for candidate in candidates:
        return str(candidate)
    return None


def port_open(host: str, port: int, timeout: float = 0.4) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


def start_blender() -> Optional[subprocess.Popen]:
    """Launches Blender in background mode with the pipeline addon loaded."""
    executable = find_blender()
    if executable is None:
        return None
    command = [
        executable,
        "--background",
        "--factory-startup",
        "--python",
        str(ADDON),
        "--",
        "--serve",
    ]
    return subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def ensure_blender() -> bool:
    """Makes sure a Blender command socket is reachable."""
    if port_open(HOST, PORT):
        return True
    if not AUTOSTART:
        return False
    process = start_blender()
    if process is None:
        return False
    deadline = time.time() + 30.0
    while time.time() < deadline:
        if port_open(HOST, PORT):
            return True
        if process.poll() is not None:
            return False
        time.sleep(0.5)
    return False


def send(command: str, **payload: Any) -> Dict[str, Any]:
    """Sends one command to Blender and returns the decoded reply."""
    request = {"command": command, **payload}
    with socket.create_connection((HOST, PORT), timeout=120.0) as connection:
        connection.sendall((json.dumps(request) + "\n").encode("utf-8"))
        buffer = b""
        while b"\n" not in buffer:
            chunk = connection.recv(65536)
            if not chunk:
                break
            buffer += chunk
    line = buffer.split(b"\n", 1)[0]
    if not line:
        return {"ok": False, "error": "empty response from Blender"}
    return json.loads(line.decode("utf-8"))


# --------------------------------------------------------------------------
# Tool table
# --------------------------------------------------------------------------

#: Every tool mirrors one addon command. The description is what an agent
#: reads to decide how to use it, so the text is deliberately explicit about
#: the RAGE conventions involved.
TOOLS: List[Dict[str, Any]] = [
    {
        "name": "blender_scene_reset",
        "description": "Delete every object and collection in the Blender scene. Start a new asset this way.",
        "command": "scene.reset",
    },
    {
        "name": "blender_scene_info",
        "description": "List the objects, actions, materials, vertex groups and vertex counts in the current scene.",
        "command": "scene.info",
    },
    {
        "name": "blender_conventions",
        "description": (
            "Return the RAGE/GTA 5 conventions this build implements: the GTAV1 vertex "
            "channel order and stride, the SKEL_* humanoid bone list, the per-bone "
            "animation channel bits, the face morph target list, the six shader "
            "samplers, the texture suffix conventions and the default LOD distances."
        ),
        "command": "conventions",
    },
    {
        "name": "blender_build_humanoid_rig",
        "description": (
            "Create the GTA 5 humanoid skeleton as a Blender armature. Bone names, "
            "hierarchy and per-bone channel masks match real character fragments."
        ),
        "command": "rig.humanoid",
    },
    {
        "name": "blender_build_face_rig",
        "description": (
            "Create a face mesh carrying the GTA 5 FACIAL_* morph targets as shape keys, "
            "so facial blend shapes can be written into a RAGE anim hierarchy."
        ),
        "command": "rig.face",
    },
    {
        "name": "blender_build_vehicle_rig",
        "description": (
            "Create the helper bone hierarchy a GTA 5 vehicle fragment expects: the "
            "chassis root, four wheel pivots and the steering pivots."
        ),
        "command": "rig.vehicle",
    },
    {
        "name": "blender_prepare_vertex_data",
        "description": (
            "Normalise a mesh for the GTAV1 layout: create the Colour0 vertex colour "
            "layer and tangents when missing, prune skin weights to four influences "
            "and renormalise them, and report the resulting geometry counts."
        ),
        "command": "mesh.prepare",
    },
    {
        "name": "blender_build_lods",
        "description": (
            "Build the four level LOD chain (high / medium / low / very low) of a mesh "
            "by decimating copies, tagging each with its RAGE LOD distance and flags."
        ),
        "command": "mesh.lods",
    },
    {
        "name": "blender_compute_bounds",
        "description": (
            "Compute the bounding sphere centre, radius and axis aligned box of a "
            "mesh, which is what a gr::Drawable stores."
        ),
        "command": "mesh.bounds",
    },
    {
        "name": "blender_build_clip",
        "description": (
            "Create an animation action named with the GTA 5 clip convention "
            "(a_jog_idle, a_walk_fwd, a_run_fwd) at 30 Hz."
        ),
        "command": "anim.build_clip",
    },
    {
        "name": "blender_export_animation",
        "description": (
            "Extract the per-bone channel description of an action: which bones the "
            "clip drives, their RAGE channel mask and the keyframe count. This is the "
            "payload a gr::AnimHierarchy clip needs."
        ),
        "command": "anim.export",
    },
    {
        "name": "blender_export_glb",
        "description": (
            "Export the selected objects to a binary glTF carrying positions, normals, "
            "tangents, one UV set, vertex colours and (when skinned) joint indices and "
            "weights, so it matches the GTAV1 channel set."
        ),
        "command": "export.glb",
    },
    {
        "name": "blender_export_rage_descriptor",
        "description": (
            "Write the RAGE drawable descriptor that accompanies an exported mesh: "
            "name, layout, stride, channel order, bounds, LOD distances and flags, "
            "shader sampler list and per-object geometry statistics."
        ),
        "command": "export.rage_descriptor",
    },
]


# --------------------------------------------------------------------------
# MCP wiring
# --------------------------------------------------------------------------


def build_server() -> Any:
    server = Server("ferge-blender-mcp")

    @server.list_tools()
    async def list_tools() -> List[Any]:
        return [
            Tool(
                name=tool["name"],
                description=tool["description"],
                inputSchema={
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "Object or armature name"},
                        "path": {"type": "string", "description": "Output file path"},
                        "objects": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Object names to operate on; defaults to the selection",
                        },
                        "action": {"type": "string", "description": "Action name"},
                        "armature": {"type": "string", "description": "Armature object name"},
                        "basis": {
                            "type": "string",
                            "enum": ["gta", "ferge"],
                            "description": "Output basis: RAGE Z-up, or the engine Y-up frame",
                        },
                    },
                    "additionalProperties": True,
                },
            )
            for tool in TOOLS
        ]

    @server.call_tool()
    async def call_tool(name: str, arguments: Dict[str, Any]) -> List[Any]:
        entry = next((tool for tool in TOOLS if tool["name"] == name), None)
        if entry is None:
            raise ValueError(f"unknown tool {name!r}")
        if not ensure_blender():
            raise RuntimeError(
                "Blender command socket is not reachable. Start Blender with "
                f"`blender.exe --python {ADDON} -- --serve` or set "
                "FERGE_BLENDER_AUTOSTART=1."
            )
        payload = {k: v for k, v in arguments.items() if v is not None}
        result = send(entry["command"], **payload)
        return [TextContent(type="text", text=json.dumps(result, indent=2))]

    return server


async def main() -> None:
    if Server is None:
        print(
            "The 'mcp' package is required: pip install mcp",
            file=sys.stderr,
        )
        raise SystemExit(2)
    server = build_server()
    async with stdio_server() as (read_stream, write_stream):
        await server.run(read_stream, write_stream, server.create_initialization_options())


if __name__ == "__main__":
    import asyncio

    asyncio.run(main())
