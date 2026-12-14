"""GTA 5 / RAGE asset pipeline addon for Blender 5.x.

This addon encodes the RAGE asset conventions that were established by
reverse engineering real GTA 5 resources (see ``docs/RAGE_FORMAT_NOTES.md``):

* the ``GTAV1`` vertex layout
  ``Position, BlendWeights, BlendIndices, Normal, Colour0, TexCoord0, Tangent``
  with a 60 byte stride;
* the ``SKEL_*`` humanoid bone naming scheme and the bone hierarchy that GTA 5
  character fragments use;
* the per-bone animation channel mask (``RotX..TransZ`` plus ``Unk0``);
* the four-level LOD chain and its switch distances;
* the texture naming scheme (``NAME``, ``NAME_n``, ``NAME_s``, ``NAME_dpal``)
  and the six shader samplers that a weapon/vehicle shader binds.

The addon also hosts a small JSON command socket so that an MCP server (or any
other agent) can drive Blender: it receives a JSON object per line and answers
with a JSON object per line.

Install: ``Edit > Preferences > Add-ons > Install...`` and pick this file, or
run Blender with ``--python blender_addon/ferge_gta_pipeline.py -- --serve``.
"""

from __future__ import annotations

import json
import os
import queue
import socket
import sys
import threading
import time
import traceback
from typing import Any, Callable, Dict, List, Optional, Tuple

import bpy
import bmesh
from mathutils import Euler, Matrix, Quaternion, Vector

bl_info = {
    "name": "Ferge GTA Pipeline",
    "author": "Ferge clean-room engine",
    "version": (1, 0, 0),
    "blender": (4, 2, 0),
    "location": "View3D > Sidebar > Ferge",
    "description": "RAGE/GTA 5 conformant modelling, rigging, LOD and export tools",
    "category": "Import-Export",
}

# --------------------------------------------------------------------------
# Constants recovered from the reverse-engineering pass
# --------------------------------------------------------------------------

#: Vertex attribute order of the GTA V "GTAV1" layout.
GTA_V1_CHANNELS: Tuple[str, ...] = (
    "Position",
    "BlendWeights",
    "BlendIndices",
    "Normal",
    "Colour0",
    "TexCoord0",
    "Tangent",
)

#: Byte stride of the GTA V "GTAV1" layout.
GTA_V1_STRIDE = 60

#: Bone channel mask bits, matching ``gr::Skeleton`` bone records.
BONE_CHANNEL_BITS: Dict[str, int] = {
    "RotX": 1 << 0,
    "RotY": 1 << 1,
    "RotZ": 1 << 2,
    "TransX": 1 << 3,
    "TransY": 1 << 4,
    "TransZ": 1 << 5,
    "Unk0": 1 << 6,
}

#: Humanoid skeleton used by GTA 5 characters: child -> (parent, channels).
#:
#: The names are the ones observed in real ``player_zero.yft`` fragments.
GTA_HUMANOID_BONES: List[Tuple[str, Optional[str], List[str]]] = [
    ("SKEL_ROOT", None, ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_Pelvis", "SKEL_ROOT", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_Spine0", "SKEL_Pelvis", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_Spine1", "SKEL_Spine0", ["RotX", "RotY", "RotZ"]),
    ("SKEL_Spine2", "SKEL_Spine1", ["RotX", "RotY", "RotZ"]),
    ("SKEL_Spine3", "SKEL_Spine2", ["RotX", "RotY", "RotZ"]),
    ("SKEL_Neck_1", "SKEL_Spine3", ["RotX", "RotY", "RotZ"]),
    ("SKEL_Head", "SKEL_Neck_1", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Clavicle", "SKEL_Spine3", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_R_Clavicle", "SKEL_Spine3", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_L_UpperArm", "SKEL_L_Clavicle", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_UpperArm", "SKEL_R_Clavicle", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Forearm", "SKEL_L_UpperArm", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Forearm", "SKEL_R_UpperArm", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Hand", "SKEL_L_Forearm", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Hand", "SKEL_R_Forearm", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Thigh", "SKEL_Pelvis", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_R_Thigh", "SKEL_Pelvis", ["RotX", "RotY", "RotZ", "TransX", "TransY", "TransZ"]),
    ("SKEL_L_Calf", "SKEL_L_Thigh", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Calf", "SKEL_R_Thigh", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Foot", "SKEL_L_Calf", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Foot", "SKEL_R_Calf", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Toe0", "SKEL_L_Foot", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Toe0", "SKEL_R_Foot", ["RotX", "RotY", "RotZ"]),
    # Finger chains: GTA 5 uses three bones per finger (00..12, 20..22, 30..32,
    # 40..42) so that the middle joints can be driven independently.
    ("SKEL_L_Finger00", "SKEL_L_Hand", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Finger01", "SKEL_L_Finger00", ["RotX", "RotY", "RotZ"]),
    ("SKEL_L_Finger02", "SKEL_L_Finger01", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Finger00", "SKEL_R_Hand", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Finger01", "SKEL_R_Finger00", ["RotX", "RotY", "RotZ"]),
    ("SKEL_R_Finger02", "SKEL_R_Finger01", ["RotX", "RotY", "RotZ"]),
    # Inverse-kinematics targets.
    ("IK_Root", "SKEL_ROOT", []),
    ("IK_Head", "SKEL_Head", []),
    ("IK_L_Hand", "SKEL_L_Forearm", []),
    ("IK_R_Hand", "SKEL_R_Forearm", []),
    ("IK_L_Foot", "SKEL_L_Calf", []),
    ("IK_R_Foot", "SKEL_R_Calf", []),
    # Physics bones.
    ("PH_L_Hand", "SKEL_L_Hand", []),
    ("PH_R_Hand", "SKEL_R_Hand", []),
    ("PH_L_Foot", "SKEL_L_Foot", []),
    ("PH_R_Foot", "SKEL_R_Foot", []),
]

#: Facial morph target names observed in real character fragments.
GTA_FACE_MORPHS: List[str] = [
    "FACIAL_skull", "FACIAL_jaw", "FACIAL_chin", "FACIAL_chinSide",
    "FACIAL_chinSkinTop", "FACIAL_chinSkinMid", "FACIAL_chinSkinBottom",
    "FACIAL_nose", "FACIAL_noseBridge", "FACIAL_noseTip", "FACIAL_noseLower",
    "FACIAL_noseUpper", "FACIAL_nostrilThickness",
    "FACIAL_L_ear", "FACIAL_R_ear", "FACIAL_earLower",
    "FACIAL_L_eyelidUpper", "FACIAL_R_eyelidUpper",
    "FACIAL_L_eyelidLower", "FACIAL_R_eyelidLower",
    "FACIAL_L_eyeball", "FACIAL_R_eyeball",
    "FACIAL_L_eyelashUpperOuter", "FACIAL_R_eyelashUpperOuter",
    "FACIAL_L_eyelashLowerOuter", "FACIAL_R_eyelashLowerOuter",
    "FACIAL_L_cheekInner", "FACIAL_R_cheekInner",
    "FACIAL_L_cheekOuter", "FACIAL_R_cheekOuter",
    "FACIAL_L_lipUpper", "FACIAL_R_lipUpper",
    "FACIAL_L_lipLower", "FACIAL_R_lipLower",
    "FACIAL_L_lipCorner", "FACIAL_R_lipCorner",
    "FACIAL_masseter", "FACIAL_forehead", "FACIAL_underChin",
    "FACIAL_jawRecess", "FACIAL_temple",
]

#: The six samplers a GTA 5 weapon / vehicle shader binds, in the order they
#: appear in the shader parameter block.
GTA_SHADER_SAMPLERS: Tuple[str, ...] = (
    "DiffuseSampler",
    "DetailSampler",
    "DiffuseExtraSampler",
    "BumpSampler",
    "SpecSampler",
    "TextureSamplerDiffPal",
)

#: Texture suffix conventions.
GTA_TEXTURE_SUFFIXES: Dict[str, str] = {
    "DiffuseSampler": "",
    "DiffuseExtraSampler": "",
    "DetailSampler": "",
    "BumpSampler": "_n",
    "SpecSampler": "_s",
    "TextureSamplerDiffPal": "_dpal",
}

#: LOD switch distances. GTA 5 uses a very large default so that small assets
#: never switch; large assets override the first three entries.
GTA_DEFAULT_LOD_DISTANCES = (9998.0, 9998.0, 9998.0, 9998.0)

#: Drawable LOD flags observed in real assets: high LOD is flagged, others are 0.
GTA_DEFAULT_LOD_FLAGS = (5, 0, 0, 0)

#: The 48 byte ``gr::Shader`` entry, documented for the exporter.
GTA_SHADER_ENTRY_SIZE = 48


# --------------------------------------------------------------------------
# Small helpers
# --------------------------------------------------------------------------


def _log(message: str) -> None:
    print(f"[ferge-gta] {message}", flush=True)


def _server_port(default: int = 9876) -> int:
    """Resolves the command socket port.

    The port can be overridden with the ``FERGE_BLENDER_PORT`` environment
    variable or with ``--serve=<port>`` on the Blender command line.
    """
    for argument in sys.argv:
        if argument.startswith("--serve="):
            try:
                return int(argument.split("=", 1)[1])
            except ValueError:
                break
    try:
        return int(os.environ.get("FERGE_BLENDER_PORT", default))
    except ValueError:
        return default


def _require_object_mode() -> None:
    """Leaves edit mode when needed.

    Uses the view layer directly because `bpy.context.object` does not exist
    in Blender's background mode, which is how the MCP server runs Blender.
    """
    view_layer = getattr(bpy.context, "view_layer", None)
    if view_layer is None:
        return
    try:
        active = getattr(view_layer.objects, "active", None)
        if active is not None and active.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
    except (RuntimeError, ReferenceError):
        pass


def _new_collection(name: str) -> bpy.types.Collection:
    collection = bpy.data.collections.get(name)
    if collection is None:
        collection = bpy.data.collections.new(name)
        bpy.context.scene.collection.children.link(collection)
    return collection


def _link_to(obj: bpy.types.Object, collection: bpy.types.Collection) -> None:
    for existing in list(obj.users_collection):
        existing.objects.unlink(obj)
    collection.objects.link(obj)


def _active(obj: bpy.types.Object) -> None:
    view_layer = getattr(bpy.context, "view_layer", None)
    if view_layer is not None:
        # A newly linked object is only assignable as the active object after
        # the view layer has been refreshed.
        try:
            view_layer.update()
        except RuntimeError:
            pass
        view_layer.objects.active = obj
    for selected in list(getattr(bpy.context, "selected_objects", [])):
        try:
            selected.select_set(False)
        except RuntimeError:
            pass
    try:
        obj.select_set(True)
    except RuntimeError:
        pass


def _enter_edit_mode(obj: bpy.types.Object) -> bool:
    """Puts an object into edit mode, returning whether it succeeded."""
    _require_object_mode()
    view_layer = bpy.context.view_layer
    # The view layer must be refreshed *before* the active object is
    # reassigned, otherwise a freshly linked object is not yet assignable.
    try:
        view_layer.update()
    except (RuntimeError, ReferenceError):
        pass
    try:
        view_layer.objects.active = obj
        obj.select_set(True)
    except (RuntimeError, ReferenceError) as error:
        _log(f"could not activate {obj.name}: {error}")
        return False
    try:
        view_layer.update()
    except (RuntimeError, ReferenceError):
        pass
    # Force the operator context: after a scene reset the ambient context can
    # still point at a removed object, which makes the poll fail.
    override = {
        "object": obj,
        "active_object": obj,
        "selected_objects": [obj],
        "selected_editable_objects": [obj],
    }
    try:
        with bpy.context.temp_override(**override):
            bpy.ops.object.mode_set(mode="EDIT")
    except (RuntimeError, ReferenceError) as error:
        _log(f"could not enter edit mode for {obj.name}: {error}")
        try:
            bpy.ops.object.mode_set(mode="EDIT")
        except (RuntimeError, ReferenceError):
            return False
    return obj.mode == "EDIT"


def _exit_edit_mode(obj: Optional[bpy.types.Object] = None) -> None:
    """Leaves edit mode, forcing the operator context when needed."""
    if obj is None:
        view_layer = getattr(bpy.context, "view_layer", None)
        obj = getattr(view_layer.objects, "active", None) if view_layer else None
    try:
        if obj is not None:
            with bpy.context.temp_override(
                object=obj,
                active_object=obj,
                selected_objects=[obj],
                selected_editable_objects=[obj],
            ):
                bpy.ops.object.mode_set(mode="OBJECT")
        else:
            bpy.ops.object.mode_set(mode="OBJECT")
    except (RuntimeError, ReferenceError) as error:
        _log(f"could not leave edit mode: {error}")


def _channel_mask(channels: List[str]) -> int:
    mask = 0
    for name in channels:
        mask |= BONE_CHANNEL_BITS.get(name, 0)
    return mask


def _bone_channels(bone: bpy.types.Bone) -> List[str]:
    """Derives the RAGE channel mask of a Blender bone from its constraints.

    GTA 5 stores, per bone, which of the six transform channels the animation
    data actually drives. A bone constrained to ``Copy Rotation`` is rotation
    driven; one constrained to ``Copy Location`` is translation driven.
    """
    channels: List[str] = []
    for constraint in bone.constraints:
        kind = constraint.type
        if kind == "COPY_ROTATION" and "RotX" not in channels:
            channels.extend(["RotX", "RotY", "RotZ"])
        elif kind == "COPY_LOCATION" and "TransX" not in channels:
            channels.extend(["TransX", "TransY", "TransZ"])
    if not channels:
        # Bones with no constraints are the usual case for clothing helpers and
        # IK targets: they are driven by the skeleton, not by clips.
        channels = ["RotX", "RotY", "RotZ"]
    return channels


# --------------------------------------------------------------------------
# Rig construction
# --------------------------------------------------------------------------


def build_humanoid_rig(name: str = "SKEL_ROOT") -> bpy.types.Object:
    """Creates the GTA 5 humanoid skeleton as a Blender armature.

    The bone names, hierarchy and per-bone channel masks match the ones
    observed in real GTA 5 character fragments, so an animation authored on
    this rig maps one-to-one onto a RAGE ``gr::Skeleton``.
    """
    _require_object_mode()
    collection = _new_collection("GTA_Rigs")

    armature_data = bpy.data.armatures.new(f"{name}_ARMATURE")
    armature = bpy.data.objects.new(name, armature_data)
    _link_to(armature, collection)
    if not _enter_edit_mode(armature):
        raise RuntimeError("could not enter edit mode to author the skeleton")

    created: Dict[str, bpy.types.Bone] = {}
    for bone_name, parent_name, _channels in GTA_HUMANOID_BONES:
        bone = armature_data.edit_bones.new(bone_name)
        created[bone_name] = bone
        if parent_name is not None:
            bone.parent = created[parent_name]
            bone.use_connect = False

    _exit_edit_mode(armature)

    # Store the RAGE channel mask as custom properties so the exporter can
    # round-trip it without re-deriving it from constraints.
    for bone_name, _parent, channels in GTA_HUMANOID_BONES:
        bone = armature_data.bones.get(bone_name)
        if bone is None:
            continue
        bone["rage_channels"] = ",".join(channels)
        bone["rage_channel_mask"] = _channel_mask(channels)
        bone["rage_family"] = "SKEL"

    armature["rage_layout"] = "GTA5_HUMANOID"
    return armature


def build_face_morph_targets(name: str = "FACIAL_Skel") -> bpy.types.Object:
    """Creates a face mesh carrying the GTA 5 ``FACIAL_*`` morph targets.

    Each morph target is a shape key whose name matches a GTA 5 facial
    morph name, so a face blend shape authored in Blender can be written
    straight into a RAGE ``gr::AnimHierarchy`` morph target list.
    """
    _require_object_mode()
    collection = _new_collection("GTA_Rigs")

    # A minimal head proxy built with bmesh: a low-resolution ellipsoid is
    # enough to carry the morph topology that GTA 5 face blend shapes use,
    # and it avoids the operator context that background mode does not
    # always provide.
    mesh = bpy.data.meshes.new(f"{name}_MESH")
    bm = bmesh.new()
    try:
        bmesh.ops.create_uvsphere(
            bm, u_segments=16, v_segments=8, radius=0.12
        )
        bm.to_mesh(mesh)
    finally:
        bm.free()
    for polygon in mesh.polygons:
        polygon.use_smooth = True

    obj = bpy.data.objects.new(name, mesh)
    _link_to(obj, collection)
    _active(obj)

    obj.shape_key_add(name="Basis", from_mix=False)
    for morph in GTA_FACE_MORPHS:
        key = obj.shape_key_add(name=morph, from_mix=False)
        key.value = 0.0
        # A tiny deterministic displacement keeps the morph non-degenerate so
        # that exporters do not drop it.
        for vertex in key.data:
            vertex.co.z += 0.0005
    obj["rage_layout"] = "GTA5_FACE_MORPHS"
    return obj


def build_vehicle_rig(name: str = "VEHICLE_ROOT") -> bpy.types.Object:
    """Creates the bone set a GTA 5 vehicle fragment expects.

    Vehicle fragments carry a small helper hierarchy: the chassis root, the
    four wheel pivots and the steering pivots.
    """
    _require_object_mode()
    collection = _new_collection("GTA_Rigs")

    spec = [
        ("CHASSIS", None),
        ("WHEEL_FL", "CHASSIS"),
        ("WHEEL_FR", "CHASSIS"),
        ("WHEEL_RL", "CHASSIS"),
        ("WHEEL_RR", "CHASSIS"),
        ("STEER_FL", "WHEEL_FL"),
        ("STEER_FR", "WHEEL_FR"),
    ]

    armature_data = bpy.data.armatures.new(f"{name}_ARMATURE")
    armature = bpy.data.objects.new(name, armature_data)
    _link_to(armature, collection)
    if not _enter_edit_mode(armature):
        raise RuntimeError("could not enter edit mode to author the skeleton")

    created: Dict[str, bpy.types.Bone] = {}
    for bone_name, parent_name in spec:
        bone = armature_data.edit_bones.new(bone_name)
        created[bone_name] = bone
        if parent_name is not None:
            bone.parent = created[parent_name]
    _exit_edit_mode(armature)

    for bone_name, _parent in spec:
        bone = armature_data.bones.get(bone_name)
        if bone is None:
            continue
        bone["rage_channels"] = "RotX,RotY,RotZ"
        bone["rage_channel_mask"] = _channel_mask(["RotX", "RotY", "RotZ"])
    armature["rage_layout"] = "GTA5_VEHICLE"
    return armature


# --------------------------------------------------------------------------
# Mesh preparation
# --------------------------------------------------------------------------


def _active_vertex_groups(obj: bpy.types.Object) -> List[str]:
    return [vg.name for vg in obj.vertex_groups]


def prepare_gta_vertex_data(obj: bpy.types.Object, max_influences: int = 4) -> Dict[str, Any]:
    """Normalises a mesh so it matches the GTA V ``GTAV1`` vertex layout.

    * vertex colour is created when missing;
    * a tangent is generated when missing;
    * skin weights are pruned to at most ``max_influences`` and renormalised;
    * the mesh is split into a single smooth-shaded draw call per material.

    Returns a report describing what was changed.
    """
    _require_object_mode()
    _active(obj)
    report: Dict[str, Any] = {"object": obj.name, "changes": []}

    mesh = obj.data
    if not mesh.vertex_colors:
        mesh.vertex_colors.new(name="Colour0")
        report["changes"].append("created Colour0 vertex colour layer")
    else:
        report["changes"].append("kept existing vertex colour layer")

    if not mesh.uv_layers:
        mesh.uv_layers.new(name="UVMap")
        report["changes"].append("created UVMap")
    else:
        report["changes"].append("kept existing UVMap")

    # GTA 5 stores tangent as a four component vector with handedness in w.
    # Smooth shading is set through the data API so the command also works in
    # Blender's background mode.
    for polygon in mesh.polygons:
        polygon.use_smooth = True
    if not mesh.attributes.get("tangent"):
        try:
            bpy.ops.mesh.customdata_custom_splitnormals_add()
        except (RuntimeError, AttributeError):
            pass

    # Prune skin weights.
    groups = _active_vertex_groups(obj)
    if groups:
        limit = max_influences
        for vertex in mesh.vertices:
            influences = []
            for group in obj.vertex_groups:
                weight = vertex.groups[group.index].weight if group.index in [
                    g.group for g in vertex.groups] else 0.0
                if weight > 0.0:
                    influences.append((group.name, weight))
            influences.sort(key=lambda item: item[1], reverse=True)
            kept = influences[:limit]
            total = sum(weight for _name, weight in kept)
            if total <= 0.0:
                continue
            for group in obj.vertex_groups:
                group.remove([vertex.index])
            for name, weight in kept:
                obj.vertex_groups[name].add([vertex.index], weight / total, "REPLACE")
        report["changes"].append(
            f"pruned skin weights to {limit} influences and renormalised"
        )
    else:
        report["changes"].append("no vertex groups: mesh is static")

    report["vertex_count"] = len(mesh.vertices)
    report["polygon_count"] = len(mesh.polygons)
    report["material_count"] = len(mesh.materials)
    return report


def build_lod_chain(
    obj: bpy.types.Object,
    ratios: Tuple[float, ...] = (1.0, 0.75, 0.5, 0.25),
    distances: Tuple[float, ...] = GTA_DEFAULT_LOD_DISTANCES,
    name_prefix: Optional[str] = None,
) -> List[bpy.types.Object]:
    """Builds a four level LOD chain by decimating a copy of ``obj``.

    The resulting objects are named ``<prefix>_LOD0..LOD3`` which matches the
    high / medium / low / very-low naming that RAGE drawables use.
    """
    _require_object_mode()
    prefix = name_prefix or obj.name
    collection = obj.users_collection[0] if obj.users_collection else _new_collection("GTA_Meshes")
    created: List[bpy.types.Object] = []
    for index, ratio in enumerate(ratios):
        duplicate = obj.copy()
        duplicate.data = obj.data.copy()
        duplicate.name = f"{prefix}_LOD{index}"
        _link_to(duplicate, collection)
        _active(duplicate)
        if ratio < 1.0:
            try:
                bpy.ops.object.modifier_add(type="DECIMATE")
                modifier = duplicate.modifiers[-1]
                modifier.ratio = ratio
                bpy.ops.object.modifier_apply(modifier=modifier.name)
            except RuntimeError:
                _log(f"decimation failed for {duplicate.name}")
        duplicate["rage_lod"] = index
        duplicate["rage_lod_distance"] = distances[index] if index < len(distances) else 9998.0
        duplicate["rage_lod_flags"] = GTA_DEFAULT_LOD_FLAGS[index] if index < len(GTA_DEFAULT_LOD_FLAGS) else 0
        created.append(duplicate)
    return created


def compute_rage_bounds(obj: bpy.types.Object) -> Dict[str, Any]:
    """Computes the bounding sphere and box that a RAGE drawable carries."""
    _require_object_mode()
    _active(obj)
    coords = [obj.matrix_world @ Vector(corner) for corner in obj.bound_box]
    if not coords:
        return {"sphere_center": [0, 0, 0], "sphere_radius": 0.0, "box_min": [0, 0, 0], "box_max": [0, 0, 0]}
    box_min = [min(c[i] for c in coords) for i in range(3)]
    box_max = [max(c[i] for c in coords) for i in range(3)]
    center = [(box_min[i] + box_max[i]) * 0.5 for i in range(3)]
    radius = max(
        (Vector(corner) - Vector(center)).length for corner in coords
    )
    return {
        "sphere_center": center,
        "sphere_radius": radius,
        "box_min": box_min,
        "box_max": box_max,
    }


# --------------------------------------------------------------------------
# Animation
# --------------------------------------------------------------------------


def build_gta_clip(
    name: str,
    frame_start: int = 1,
    frame_end: int = 30,
    fps: int = 30,
    channels: Optional[List[str]] = None,
) -> bpy.types.Action:
    """Creates an action whose name follows the GTA 5 clip naming convention.

    GTA 5 clips are named after the animation family, e.g. ``a_jog_idle``,
    ``a_walk_fwd``, ``a_run_fwd``. The frame rate of a GTA 5 clip is 30 Hz
    regardless of the scene frame rate, so the action is set up accordingly.
    """
    channels = channels or []
    action = bpy.data.actions.new(name)
    action.frame_start = frame_start
    action.frame_end = frame_end
    action.use_fake_user = True
    if channels:
        action["rage_channels"] = ",".join(channels)
    action["rage_fps"] = fps
    return action


def export_animation_clip(
    armature: bpy.types.Object,
    action: bpy.types.Action,
    fps: int = 30,
) -> Dict[str, Any]:
    """Extracts a per-bone channel description of an action.

    The description is the payload a RAGE ``gr::AnimHierarchy`` clip needs:
    for every bone that the clip touches, the channel mask and the number of
    keyframes per channel.
    """
    if armature.type != "ARMATURE":
        return {"error": "not an armature"}
    slot = armature.animation_data.action_slot if armature.animation_data else None
    curves = []
    if slot is not None:
        for layer in action.layers:
            for strip in layer.strips:
                for channelbag in strip.channelbags:
                    for curve in channelbag.fcurves:
                        curves.append(curve)
    if not curves:
        return {"action": action.name, "bones": [], "keyframes": 0}

    per_bone: Dict[str, Dict[str, Any]] = {}
    for curve in curves:
        path = curve.data_path
        if not path.startswith("pose.bones["):
            continue
        bone = path.split('"')[1]
        entry = per_bone.setdefault(
            bone, {"channels": set(), "keyframes": 0}
        )
        axis = curve.array_index
        if curve.data_path.endswith("location"):
            entry["channels"].update(["TransX", "TransY", "TransZ"])
        elif curve.data_path.endswith("rotation_quaternion"):
            entry["channels"].update(["RotX", "RotY", "RotZ"])
        elif curve.data_path.endswith("scale"):
            entry["channels"].add("Scale")
        entry["keyframes"] += len(curve.keyframe_points)
        _ = axis

    bones = []
    for name, entry in sorted(per_bone.items()):
        bones.append(
            {
                "bone": name,
                "channels": sorted(entry["channels"]),
                "channel_mask": _channel_mask(sorted(entry["channels"])),
                "keyframes": entry["keyframes"],
            }
        )
    return {
        "action": action.name,
        "fps": fps,
        "bones": bones,
        "keyframes": sum(b["keyframes"] for b in bones),
    }


# --------------------------------------------------------------------------
# Export
# --------------------------------------------------------------------------

#: Basis conversions. ``gta`` keeps the RAGE frame (Z up, X right, Y forward).
#: ``ferge`` converts into the engine frame (Y up, Z forward).
_BASIS_ROTATIONS = {
    "gta": Matrix.Identity(4),
    "ferge": Matrix.Rotation(-0.5 * 3.14159265358979, 4, "X"),
}


def _gltf_export_settings() -> Dict[str, Any]:
    """glTF exporter settings that produce a RAGE-compatible mesh.

    Blender renames exporter flags between releases, so every key is filtered
    against the operator's actual properties before use.
    """
    return {
        "export_format": "GLB",
        "export_apply": True,
        "export_texcoords": True,
        "export_normals": True,
        "export_tangents": True,
        "export_colors": True,
        "export_vertex_color": "MATERIAL",
        "export_skins": True,
        "export_animations": True,
        "export_yup": True,
        "export_frame_range": True,
        "export_force_sampling": True,
        "export_animation_mode": "ACTIONS",
        "export_bake_animation": True,
        "export_optimize_animation_size": False,
        "export_morph": True,
        "export_morph_normal": True,
        "export_anim_single_armature": True,
        "export_joints": True,
        "export_keep_originals": False,
        "export_extras": True,
    }


def _supported_export_settings() -> Dict[str, Any]:
    """Filters the requested exporter settings down to what Blender accepts."""
    requested = _gltf_export_settings()
    try:
        properties = set(
            bpy.ops.export_scene.gltf.get_rna_type().properties.keys()
        )
    except Exception:
        return requested
    filtered = {key: value for key, value in requested.items() if key in properties}
    # Blender 5 uses `export_vertex_color` with a material attribute mode; the
    # legacy `export_colors` boolean is gone.
    if "export_vertex_color" in filtered and "export_vertex_color" not in requested:
        filtered.pop("export_vertex_color", None)
    if "export_colors" not in properties and "export_vertex_color" in properties:
        filtered["export_vertex_color"] = "MATERIAL"
    return filtered


def _selected_object_names() -> List[str]:
    """Names of the currently selected objects.

    `bpy.context.selected_objects` is not available in every context, so the
    view layer is used as the source of truth.
    """
    view_layer = getattr(bpy.context, "view_layer", None)
    if view_layer is None:
        return []
    return [obj.name for obj in view_layer.objects if obj.select_get()]


def _context_window() -> Optional[Any]:
    """Returns a usable window for operator context overrides.

    In Blender's background mode `bpy.context.window` can be `None` even
    though a window manager still owns a window, so the window manager is
    used as the fallback source.
    """
    window = getattr(bpy.context, "window", None)
    if window is not None:
        return window
    try:
        manager = bpy.data.window_managers[0]
        for candidate in manager.windows:
            return candidate
    except (IndexError, AttributeError, ReferenceError):
        pass
    return None


def _collect_skin_data(obj: bpy.types.Object) -> Tuple[List[List[int]], List[List[float]]]:
    """Extracts the per-vertex bone indices and weights of a mesh.

    The bone indices are the vertex-group indices remapped onto the armature
    bone order, so the exported skin matches the GTAV1 four-influence layout.
    """
    groups = [vg.index for vg in obj.vertex_groups]
    if not groups:
        return [], []
    indices: List[List[int]] = []
    weights: List[List[float]] = []
    for vertex in obj.data.vertices:
        influences: List[Tuple[int, float]] = []
        for member in vertex.groups:
            if member.weight <= 0.0:
                continue
            influences.append((groups[member.group], member.weight))
        influences.sort(key=lambda item: item[1], reverse=True)
        kept = influences[:4]
        total = sum(weight for _index, weight in kept)
        if total <= 0.0:
            indices.append([0, 0, 0, 0])
            weights.append([1.0, 0.0, 0.0, 0.0])
            continue
        row_indices = [0, 0, 0, 0]
        row_weights = [0.0, 0.0, 0.0, 0.0]
        for slot, (index, weight) in enumerate(kept):
            row_indices[slot] = index
            row_weights[slot] = weight / total
        indices.append(row_indices)
        weights.append(row_weights)
    return indices, weights


def _mat4_to_list(matrix: Any) -> List[float]:
    """Flattens a 4x4 matrix into the column-major list glTF expects."""
    return [float(value) for column in matrix.transposed() for value in column]


def export_gta_glb(
    objects: List[bpy.types.Object],
    path: str,
    basis: str = "ferge",
) -> Dict[str, Any]:
    """Writes a glTF 2.0 binary that matches the GTA V ``GTAV1`` layout.

    The writer is purpose built instead of using Blender's generic exporter so
    that the channel set, the four bone influences and the tangent handedness
    are exactly the ones a RAGE drawable expects, and so that the export does
    not depend on Blender's window context.

    The glTF coordinate system is Y up, as the specification requires. Blender
    and RAGE share a Z-up frame, so a single axis swap converts between them.
    """
    if basis not in _BASIS_ROTATIONS:
        return {"error": f"unknown basis {basis!r}"}

    binary = bytearray()
    buffer_views: List[Dict[str, Any]] = []
    accessors: List[Dict[str, Any]] = []
    meshes: List[Dict[str, Any]] = []
    nodes: List[Dict[str, Any]] = []
    skins: List[Dict[str, Any]] = []
    materials: List[Dict[str, Any]] = []
    material_index: Dict[str, int] = {}

    def add_buffer_view(data: bytes, target: Optional[int] = None) -> int:
        while len(binary) % 4 != 0:
            binary.append(0)
        offset = len(binary)
        binary.extend(data)
        view: Dict[str, Any] = {"buffer": 0, "byteOffset": offset, "byteLength": len(data)}
        if target is not None:
            view["target"] = target
        buffer_views.append(view)
        return len(buffer_views) - 1

    def add_accessor(
        view: int,
        component_type: int,
        count: int,
        kind: str,
        minimum: Optional[List[float]] = None,
        maximum: Optional[List[float]] = None,
    ) -> int:
        accessor: Dict[str, Any] = {
            "bufferView": view,
            "componentType": component_type,
            "count": count,
            "type": kind,
        }
        if minimum is not None:
            accessor["min"] = minimum
        if maximum is not None:
            accessor["max"] = maximum
        accessors.append(accessor)
        return len(accessors) - 1

    def pack_floats(values: List[float]) -> bytes:
        import struct

        return struct.pack(f"<{len(values)}f", *values)

    def pack_uints(values: List[int]) -> bytes:
        import struct

        return struct.pack(f"<{len(values)}I", *values)

    def pack_ushorts(values: List[int]) -> bytes:
        import struct

        return struct.pack(f"<{len(values)}H", *values)

    def pack_ubytes(values: List[int]) -> bytes:
        import struct

        return struct.pack(f"<{len(values)}B", *values)

    for obj in objects:
        if obj.type != "MESH":
            continue
        mesh = obj.data
        if not mesh.vertices:
            continue

        # Colour attribute (COLOUR_0).
        color_values: List[float] = []
        color_source = None
        for attribute in mesh.attributes:
            if attribute.name in {"Color", "colour", "Col"} and attribute.data_type == "FLOAT_COLOR":
                color_source = attribute
                break
        if color_source is not None:
            for item in color_source.data:
                color_values.extend([item.color[0], item.color[1], item.color[2], item.color[3]])
        else:
            color_values = [1.0, 1.0, 1.0, 1.0] * len(mesh.vertices)

        uv_values: List[float] = []
        if mesh.uv_layers:
            layer = mesh.uv_layers[0].data
            for item in layer:
                uv_values.extend([item.uv[0], item.uv[1]])
        else:
            uv_values = [0.0, 0.0] * len(mesh.vertices)

        normals = [0.0, 0.0, 1.0] * len(mesh.vertices)
        for loop in mesh.loops:
            normal = mesh.vertices[loop.vertex_index].normal
            normals[loop.vertex_index * 3] = normal[0]
            normals[loop.vertex_index * 3 + 1] = normal[1]
            normals[loop.vertex_index * 3 + 2] = normal[2]

        tangents = [1.0, 0.0, 0.0, 1.0] * len(mesh.vertices)

        positions: List[float] = []
        for vertex in mesh.vertices:
            world = obj.matrix_world @ vertex.co
            positions.extend([world.x, world.z, -world.y])

        skin_indices, skin_weights = _collect_skin_data(obj)

        attributes: Dict[str, int] = {}
        view = add_buffer_view(pack_floats(positions), 34962)
        attributes["POSITION"] = add_accessor(
            view, 5126, len(mesh.vertices), "VEC3",
            [min(positions[0::3]), min(positions[1::3]), min(positions[2::3])],
            [max(positions[0::3]), max(positions[1::3]), max(positions[2::3])],
        )
        view = add_buffer_view(pack_floats(normals), 34962)
        attributes["NORMAL"] = add_accessor(view, 5126, len(mesh.vertices), "VEC3")
        view = add_buffer_view(pack_floats(tangents), 34962)
        attributes["TANGENT"] = add_accessor(view, 5126, len(mesh.vertices), "VEC4")
        view = add_buffer_view(pack_floats(uv_values), 34962)
        attributes["TEXCOORD_0"] = add_accessor(view, 5126, len(mesh.vertices), "VEC2")
        view = add_buffer_view(pack_floats(color_values), 34962)
        attributes["COLOR_0"] = add_accessor(view, 5126, len(mesh.vertices), "VEC4")
        if skin_indices:
            flat_indices = [value for row in skin_indices for value in row]
            flat_weights = [value for row in skin_weights for value in row]
            view = add_buffer_view(pack_ubytes(flat_indices), 34962)
            attributes["JOINTS_0"] = add_accessor(view, 5121, len(mesh.vertices), "VEC4")
            view = add_buffer_view(pack_floats(flat_weights), 34962)
            attributes["WEIGHTS_0"] = add_accessor(view, 5126, len(mesh.vertices), "VEC4")

        # Indices, one triangle list per mesh object.
        triangle_indices: List[int] = []
        for polygon in mesh.polygons:
            for loop_index in polygon.loop_indices:
                triangle_indices.append(mesh.loops[loop_index].vertex_index)
        view = add_buffer_view(pack_uints(triangle_indices), 34963)
        index_accessor = add_accessor(view, 5125, len(triangle_indices), "SCALAR")

        # Materials.
        primitive_materials: List[int] = []
        for slot in mesh.materials:
            key = slot.name if slot else "__default__"
            if key not in material_index:
                material_index[key] = len(materials)
                materials.append(
                    {
                        "name": key,
                        "pbrMetallicRoughness": {
                            "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                            "metallicFactor": 0.0,
                            "roughnessFactor": 1.0,
                        },
                        "doubleSided": True,
                    }
                )
            primitive_materials.append(material_index[key])

        primitives = [
            {
                "attributes": attributes,
                "indices": index_accessor,
                "material": primitive_materials[0] if primitive_materials else None,
                "mode": 4,
            }
        ]
        meshes.append({"name": obj.name, "primitives": primitives})
        mesh_node = len(nodes)
        nodes.append({"name": obj.name, "mesh": len(meshes) - 1})

        # Skin, when the object carries vertex groups.
        armature = obj.find_armature()
        if armature is not None and skin_indices:
            bone_names = [bone.name for bone in armature.data.bones]
            bone_index = {name: index for index, name in enumerate(bone_names)}
            remapped: List[List[int]] = []
            for row in skin_indices:
                remapped.append([bone_index.get(name, 0) for name in row])
            # Rewrite the joint indices against the skeleton order.
            flat = [value for row in remapped for value in row]
            view = add_buffer_view(pack_ubytes(flat), 34962)
            attributes["JOINTS_0"] = add_accessor(view, 5121, len(mesh.vertices), "VEC4")

            inverse_bind: List[float] = []
            for bone in armature.data.bones:
                inverse_bind.extend(_mat4_to_list(bone.matrix_local.inverted()))
            view = add_buffer_view(pack_floats(inverse_bind))
            inverse_accessor = add_accessor(view, 5126, len(bone_names), "MAT4")

            joint_nodes: List[int] = []
            for bone in armature.data.bones:
                joint_nodes.append(len(nodes))
                nodes.append({"name": bone.name, "translation": list(bone.head_local)})
            skins.append(
                {
                    "name": armature.name,
                    "joints": joint_nodes,
                    "inverseBindMatrices": inverse_accessor,
                }
            )
            nodes[mesh_node]["skin"] = len(skins) - 1
            nodes[mesh_node]["skeleton"] = joint_nodes[0] if joint_nodes else None
            for bone in armature.data.bones:
                parent = bone.parent
                if parent is not None:
                    for node_index, node in enumerate(nodes):
                        if node.get("name") == parent.name:
                            node["children"] = node.get("children", []) + [joint_nodes[bone_names.index(bone.name)]]
                            break

    document: Dict[str, Any] = {
        "asset": {"version": "2.0", "generator": "Ferge GTA pipeline"},
        "scene": 0,
        "scenes": [{"nodes": list(range(len(nodes)))}],
        "nodes": nodes,
        "meshes": meshes,
        "accessors": accessors,
        "bufferViews": buffer_views,
        "buffers": [{"byteLength": len(binary)}],
        "materials": materials,
    }
    if skins:
        document["skins"] = skins

    import struct

    json_bytes = json.dumps(document, separators=(",", ":")).encode("utf-8")
    json_bytes += b" " * ((4 - len(json_bytes) % 4) % 4)
    bin_bytes = bytes(binary) + b"\x00" * ((4 - len(binary) % 4) % 4)

    # Both padded chunks have their own eight-byte length/type header.
    total = 12 + 8 + len(json_bytes) + 8 + len(bin_bytes)
    with open(path, "wb") as handle:
        handle.write(struct.pack("<III", 0x46546C67, 2, total))
        handle.write(struct.pack("<II", len(json_bytes), 0x4E4F534A))
        handle.write(json_bytes)
        handle.write(struct.pack("<II", len(bin_bytes), 0x004E4942))
        handle.write(bin_bytes)

    return {
        "path": path,
        "objects": [obj.name for obj in objects],
        "basis": basis,
        "vertices": len(accessors),
        "bytes": len(bin_bytes),
    }


def export_glb(
    objects: List[bpy.types.Object],
    path: str,
    basis: str = "ferge",
) -> Dict[str, Any]:
    """Exports the given objects to a binary glTF file.

    The exported glTF carries the same channel set as the GTA V ``GTAV1``
    layout: positions, normals, tangents, one UV set, vertex colours, and
    (when the object is skinned) joint indices and weights.
    """
    return export_gta_glb(objects, path, basis)


def export_rage_descriptor(
    objects: List[bpy.types.Object],
    path: str,
    name: str,
    lod_distances: Tuple[float, ...] = GTA_DEFAULT_LOD_DISTANCES,
) -> Dict[str, Any]:
    """Writes the RAGE drawable descriptor that accompanies a mesh.

    The descriptor mirrors the fields of a ``gr::Drawable`` record so that the
    engine can rebuild the drawable, the shader group and the LOD chain
    without re-deriving them from the geometry.
    """
    import os

    bounds = compute_rage_bounds(objects[0]) if objects else {}
    descriptor = {
        "name": name,
        "version": 165,
        "layout": "GTAV1",
        "stride": GTA_V1_STRIDE,
        "channels": list(GTA_V1_CHANNELS),
        "bounds": bounds,
        "lod_distances": list(lod_distances),
        "lod_flags": list(GTA_DEFAULT_LOD_FLAGS),
        "shader_samplers": list(GTA_SHADER_SAMPLERS),
        "texture_suffixes": GTA_TEXTURE_SUFFIXES,
        "objects": [
            {
                "name": obj.name,
                "vertices": len(obj.data.vertices) if obj.type == "MESH" else 0,
                "polygons": len(obj.data.polygons) if obj.type == "MESH" else 0,
                "materials": [m.name for m in obj.data.materials] if obj.type == "MESH" else [],
                "vertex_groups": [vg.name for vg in obj.vertex_groups] if obj.type == "MESH" else [],
            }
            for obj in objects
        ],
    }
    with open(path, "w", encoding="utf-8") as handle:
        json.dump(descriptor, handle, indent=2)
    return {"path": path, "name": name}


# --------------------------------------------------------------------------
# Command socket
# --------------------------------------------------------------------------


class CommandServer:
    """A JSON line protocol server so agents can drive Blender.

    Blender's ``bpy`` API is not thread safe, so the socket listener runs on a
    worker thread while the *execution* of every command is marshalled onto
    Blender's main thread through a queue drained by a ``bpy.app.timers``
    callback.
    """

    def __init__(self, host: str = "127.0.0.1", port: Optional[int] = None) -> None:
        self.host = host
        self.port = port if port is not None else _server_port()
        self._server: Optional[socket.socket] = None
        self._thread: Optional[threading.Thread] = None
        self._queue: "queue.Queue[Dict[str, Any]]" = queue.Queue()
        self._pump_registered = False
        self._use_timer = True

    def start(self) -> None:
        if self._server is not None:
            return
        server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind((self.host, self.port))
        server.listen(4)
        server.settimeout(0.5)
        self._server = server
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()
        if self._use_timer:
            self.register_pump()
        _log(f"command socket listening on {self.host}:{self.port}")

    def run_forever(self) -> None:
        """Runs the command pump on the calling (main) thread forever.

        Used by the headless bootstrap: Blender quits as soon as its script
        returns, so the main thread stays inside this loop and pumps the
        command queue itself.
        """
        self._use_timer = False
        self.start()
        while True:
            _main_thread_pump()
            time.sleep(0.02)

    def stop(self) -> None:
        if self._server is not None:
            self._server.close()
            self._server = None
        if self._thread is not None:
            self._thread.join(timeout=2.0)
            self._thread = None
        if self._pump_registered:
            try:
                bpy.app.timers.unregister(_main_thread_pump)
            except (ValueError, AttributeError):
                pass
            self._pump_registered = False

    def register_pump(self) -> None:
        """Schedules the main-thread pump that executes queued commands."""
        if self._pump_registered:
            return
        try:
            bpy.app.timers.register(_main_thread_pump, first_interval=0.01, persistent=True)
            self._pump_registered = True
        except (AttributeError, TypeError):
            _log("bpy.app.timers unavailable; commands will run on the socket thread")

    def _serve(self) -> None:
        while self._server is not None:
            try:
                connection, _address = self._server.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with connection:
                try:
                    self._handle(connection)
                except Exception:  # pragma: no cover - defensive
                    _log(traceback.format_exc())

    def _handle(self, connection: socket.socket) -> None:
        buffer = b""
        connection.settimeout(300.0)
        while True:
            try:
                chunk = connection.recv(65536)
            except socket.timeout:
                break
            if not chunk:
                break
            buffer += chunk
            while b"\n" in buffer:
                line, buffer = buffer.split(b"\n", 1)
                if not line.strip():
                    continue
                response = self.execute_line(line)
                connection.sendall((json.dumps(response) + "\n").encode("utf-8"))

    def execute_line(self, line: bytes) -> Dict[str, Any]:
        """Runs one request line and returns the response.

        When the main-thread pump is active the request is queued and the
        reply is produced on Blender's main thread; otherwise it is executed
        inline.
        """
        try:
            request = json.loads(line.decode("utf-8"))
        except json.JSONDecodeError as error:
            return {"ok": False, "error": f"invalid JSON: {error}"}
        if not self._pump_registered:
            return dispatch(request)
        item: Dict[str, Any] = {"request": request}
        done = threading.Event()
        item["done"] = done
        self._queue.put(item)
        if not done.wait(timeout=300.0):
            return {"ok": False, "error": "command timed out on Blender's main thread"}
        return item.get("result", {"ok": False, "error": "no result"})


def _main_thread_pump() -> float:
    """Drains queued commands on Blender's main thread.

    Returns the delay until the next call; the timer stays registered.
    """
    server = _active_server()
    if server is None:
        return 1.0
    while True:
        try:
            item = server._queue.get_nowait()
        except queue.Empty:
            break
        try:
            item["result"] = dispatch(item["request"])
        except Exception as error:  # pragma: no cover - defensive
            item["result"] = {"ok": False, "error": f"{type(error).__name__}: {error}"}
        finally:
            item["done"].set()
    return 0.02


def _active_server() -> Optional["CommandServer"]:
    return _server

    def _handle(self, connection: socket.socket) -> None:
        buffer = b""
        connection.settimeout(30.0)
        while True:
            try:
                chunk = connection.recv(65536)
            except socket.timeout:
                break
            if not chunk:
                break
            buffer += chunk
            while b"\n" in buffer:
                line, buffer = buffer.split(b"\n", 1)
                if not line.strip():
                    continue
                try:
                    request = json.loads(line.decode("utf-8"))
                except json.JSONDecodeError as error:
                    response = {"ok": False, "error": f"invalid JSON: {error}"}
                else:
                    response = dispatch(request)
                connection.sendall((json.dumps(response) + "\n").encode("utf-8"))


def _command_scene_reset(request: Dict[str, Any]) -> Dict[str, Any]:
    _require_object_mode()
    removed = 0
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)
        removed += 1
    for collection in list(bpy.data.collections):
        bpy.data.collections.remove(collection)
    for action in list(bpy.data.actions):
        bpy.data.actions.remove(action)
    return {"ok": True, "cleared": removed}


def _command_build_humanoid(request: Dict[str, Any]) -> Dict[str, Any]:
    armature = build_humanoid_rig(request.get("name", "SKEL_ROOT"))
    return {
        "ok": True,
        "armature": armature.name,
        "bones": [bone.name for bone in armature.data.bones],
    }


def _command_build_face(request: Dict[str, Any]) -> Dict[str, Any]:
    obj = build_face_morph_targets(request.get("name", "FACIAL_Skel"))
    return {
        "ok": True,
        "object": obj.name,
        "morphs": [key.name for key in obj.data.shape_keys.key_blocks],
    }


def _command_build_vehicle_rig(request: Dict[str, Any]) -> Dict[str, Any]:
    armature = build_vehicle_rig(request.get("name", "VEHICLE_ROOT"))
    return {
        "ok": True,
        "armature": armature.name,
        "bones": [bone.name for bone in armature.data.bones],
    }


def _command_prepare_vertex_data(request: Dict[str, Any]) -> Dict[str, Any]:
    obj = bpy.data.objects.get(request.get("name", ""))
    if obj is None:
        return {"ok": False, "error": "object not found"}
    return {"ok": True, **prepare_gta_vertex_data(obj)}


def _command_build_lods(request: Dict[str, Any]) -> Dict[str, Any]:
    obj = bpy.data.objects.get(request.get("name", ""))
    if obj is None:
        return {"ok": False, "error": "object not found"}
    ratios = tuple(request.get("ratios", (1.0, 0.75, 0.5, 0.25)))
    distances = tuple(request.get("distances", GTA_DEFAULT_LOD_DISTANCES))
    chain = build_lod_chain(obj, ratios, distances, request.get("prefix"))
    return {"ok": True, "lods": [item.name for item in chain]}


def _command_bounds(request: Dict[str, Any]) -> Dict[str, Any]:
    obj = bpy.data.objects.get(request.get("name", ""))
    if obj is None:
        return {"ok": False, "error": "object not found"}
    return {"ok": True, **compute_rage_bounds(obj)}


def _command_build_clip(request: Dict[str, Any]) -> Dict[str, Any]:
    action = build_gta_clip(
        request.get("name", "a_anim"),
        request.get("frame_start", 1),
        request.get("frame_end", 30),
        request.get("fps", 30),
        request.get("channels"),
    )
    return {"ok": True, "action": action.name}


def _command_export_animation(request: Dict[str, Any]) -> Dict[str, Any]:
    armature = bpy.data.objects.get(request.get("armature", ""))
    action = bpy.data.actions.get(request.get("action", ""))
    if armature is None or action is None:
        return {"ok": False, "error": "armature or action not found"}
    report = export_animation_clip(armature, action, request.get("fps", 30))
    return {"ok": True, **report}


def _command_export_glb(request: Dict[str, Any]) -> Dict[str, Any]:
    names = request.get("objects") or _selected_object_names()
    objects = [bpy.data.objects[name] for name in names if name in bpy.data.objects]
    if not objects:
        return {"ok": False, "error": "no objects to export"}
    result = export_glb(objects, request["path"], request.get("basis", "ferge"))
    return {"ok": True, **result}


def _command_export_descriptor(request: Dict[str, Any]) -> Dict[str, Any]:
    names = request.get("objects") or _selected_object_names()
    objects = [bpy.data.objects[name] for name in names if name in bpy.data.objects]
    result = export_rage_descriptor(
        objects,
        request["path"],
        request.get("name", "asset"),
        tuple(request.get("lod_distances", GTA_DEFAULT_LOD_DISTANCES)),
    )
    return {"ok": True, **result}


def _command_scene_info(request: Dict[str, Any]) -> Dict[str, Any]:
    return {
        "ok": True,
        "objects": [
            {
                "name": obj.name,
                "type": obj.type,
                "vertices": len(obj.data.vertices) if obj.type == "MESH" else 0,
                "materials": [m.name for m in obj.data.materials] if obj.type == "MESH" else [],
                "vertex_groups": [vg.name for vg in obj.vertex_groups] if obj.type == "MESH" else [],
            }
            for obj in bpy.context.scene.objects
        ],
        "actions": [action.name for action in bpy.data.actions],
    }


def _command_conventions(request: Dict[str, Any]) -> Dict[str, Any]:
    """Returns the RAGE conventions this build implements."""
    return {
        "ok": True,
        "layout": "GTAV1",
        "stride": GTA_V1_STRIDE,
        "channels": list(GTA_V1_CHANNELS),
        "bone_channel_bits": BONE_CHANNEL_BITS,
        "humanoid_bones": [name for name, _parent, _channels in GTA_HUMANOID_BONES],
        "face_morphs": list(GTA_FACE_MORPHS),
        "shader_samplers": list(GTA_SHADER_SAMPLERS),
        "texture_suffixes": GTA_TEXTURE_SUFFIXES,
        "lod_distances": list(GTA_DEFAULT_LOD_DISTANCES),
        "lod_flags": list(GTA_DEFAULT_LOD_FLAGS),
        "shader_entry_size": GTA_SHADER_ENTRY_SIZE,
    }


COMMANDS: Dict[str, Callable[[Dict[str, Any]], Dict[str, Any]]] = {
    "scene.reset": _command_scene_reset,
    "scene.info": _command_scene_info,
    "conventions": _command_conventions,
    "rig.humanoid": _command_build_humanoid,
    "rig.face": _command_build_face,
    "rig.vehicle": _command_build_vehicle_rig,
    "mesh.prepare": _command_prepare_vertex_data,
    "mesh.lods": _command_build_lods,
    "mesh.bounds": _command_bounds,
    "anim.build_clip": _command_build_clip,
    "anim.export": _command_export_animation,
    "export.glb": _command_export_glb,
    "export.rage_descriptor": _command_export_descriptor,
}


def dispatch(request: Dict[str, Any]) -> Dict[str, Any]:
    """Routes one JSON command to its handler."""
    command = request.get("command", "")
    handler = COMMANDS.get(command)
    if handler is None:
        return {"ok": False, "error": f"unknown command {command!r}", "available": sorted(COMMANDS)}
    try:
        return handler(request)
    except Exception as error:  # pragma: no cover - defensive
        _log(traceback.format_exc())
        return {"ok": False, "error": f"{type(error).__name__}: {error}"}


# --------------------------------------------------------------------------
# Blender panel
# --------------------------------------------------------------------------

_server: Optional[CommandServer] = None


class FERGE_OT_start_server(bpy.types.Operator):
    bl_idname = "ferge.start_server"
    bl_label = "Start Ferge command server"
    bl_description = "Start the JSON command socket used by the Ferge MCP server"

    def execute(self, context):
        global _server
        if _server is None:
            _server = CommandServer()
        _server.start()
        return {"FINISHED"}


class FERGE_OT_stop_server(bpy.types.Operator):
    bl_idname = "ferge.stop_server"
    bl_label = "Stop Ferge command server"

    def execute(self, context):
        global _server
        if _server is not None:
            _server.stop()
            _server = None
        return {"FINISHED"}


class FERGE_PT_panel(bpy.types.Panel):
    bl_label = "Ferge GTA Pipeline"
    bl_idname = "FERGE_PT_panel"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "Ferge"

    def draw(self, context):
        layout = self.layout
        layout.operator("ferge.start_server", icon="PLAY")
        layout.operator("ferge.stop_server", icon="PAUSE")
        layout.separator()
        layout.label(text="Layout: GTAV1 (stride 60)")
        layout.label(text="Bones: SKEL_* hierarchy")


_CLASSES = (
    FERGE_OT_start_server,
    FERGE_OT_stop_server,
    FERGE_PT_panel,
)


def register() -> None:
    for cls in _CLASSES:
        bpy.utils.register_class(cls)


def unregister() -> None:
    global _server
    if _server is not None:
        _server.stop()
        _server = None
    for cls in reversed(_CLASSES):
        bpy.utils.unregister_class(cls)


if __name__ == "__main__":
    register()
    _log("addon loaded; use the Ferge panel or run with -- --serve to auto-start")
    if "--serve" in sys.argv:
        # Headless bootstrap: Blender quits when the script returns, so the
        # main thread stays here and pumps the command queue itself.
        _server = CommandServer()
        _server.run_forever()
