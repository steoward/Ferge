import json
import struct

with open("game/assets/animations/michael_walk_mixamo.glb", "rb") as f:
    magic, version, length = struct.unpack("<4sII", f.read(12))
    chunk_len, chunk_type = struct.unpack("<I4s", f.read(8))
    gltf_json = json.loads(f.read(chunk_len).decode('utf-8'))

print("GLTF keys:", gltf_json.keys())
if "animations" in gltf_json:
    print(f"Animations ({len(gltf_json['animations'])}):")
    for anim in gltf_json["animations"]:
        print("  Channels:", len(anim.get("channels", [])))
        print("  Samplers:", len(anim.get("samplers", [])))
if "skins" in gltf_json:
    print(f"Skins ({len(gltf_json['skins'])}):")
    for skin in gltf_json["skins"]:
        print(f"  Skin joints: {len(skin.get('joints', []))}")
if "nodes" in gltf_json:
    print(f"Nodes ({len(gltf_json['nodes'])}):")
    for i, n in enumerate(gltf_json["nodes"][:15]):
        print(f"  Node {i}: {n.get('name')}")
