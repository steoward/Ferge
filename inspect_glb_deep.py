import json
import struct
import numpy as np

def inspect_glb_deep(filepath):
    print("=" * 60)
    print(f"Deep inspect: {filepath}")
    with open(filepath, "rb") as f:
        magic, version, length = struct.unpack("<4sII", f.read(12))
        chunk_len, chunk_type = struct.unpack("<I4s", f.read(8))
        gltf = json.loads(f.read(chunk_len).decode('utf-8'))
        
        # Binary buffer
        bin_chunk_len, bin_chunk_type = struct.unpack("<I4s", f.read(8))
        bin_data = f.read(bin_chunk_len)
        
    print(f"Total buffer bytes: {len(bin_data)}")
    
    # Check meshes
    if "meshes" in gltf:
        print(f"Meshes ({len(gltf['meshes'])}):")
        for i, m in enumerate(gltf["meshes"]):
            print(f"  Mesh {i}: {m.get('name')}")
            for p in m.get("primitives", []):
                print(f"    Attributes: {list(p.get('attributes', {}).keys())}")
                
    # Check animations
    if "animations" in gltf:
        for i, anim in enumerate(gltf["animations"]):
            print(f"Animation {i}: {anim.get('name', 'unnamed')}")
            channels = anim.get("channels", [])
            samplers = anim.get("samplers", [])
            print(f"  Channels: {len(channels)}, Samplers: {len(samplers)}")
            
            # Print sample channel
            for ch in channels[:3]:
                target = ch["target"]
                node_idx = target["node"]
                node_name = gltf["nodes"][node_idx].get("name")
                path = target["path"]
                sampler_idx = ch["sampler"]
                sampler = samplers[sampler_idx]
                input_acc = gltf["accessors"][sampler["input"]]
                output_acc = gltf["accessors"][sampler["output"]]
                print(f"    Node [{node_name}] -> {path}: {input_acc['count']} keys (Time range: {input_acc.get('min')}-{input_acc.get('max')})")

if __name__ == "__main__":
    inspect_glb_deep("game/assets/animations/michael_walk_mixamo.glb")
