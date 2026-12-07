import json
import struct
import numpy as np

def parse_glb_animation(filepath):
    with open(filepath, "rb") as f:
        magic, version, length = struct.unpack("<4sII", f.read(12))
        chunk_len, chunk_type = struct.unpack("<I4s", f.read(8))
        gltf = json.loads(f.read(chunk_len).decode('utf-8'))
        
        bin_chunk_len, bin_chunk_type = struct.unpack("<I4s", f.read(8))
        bin_data = f.read(bin_chunk_len)
        
    def get_accessor_data(acc_idx):
        acc = gltf["accessors"][acc_idx]
        bv = gltf["bufferViews"][acc["bufferView"]]
        offset = bv.get("byteOffset", 0) + acc.get("byteOffset", 0)
        count = acc["count"]
        comp_type = acc["componentType"] # 5126 = float
        type_str = acc["type"]
        
        dim_map = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}
        dim = dim_map[type_str]
        
        dtype_map = {
            5120: np.int8,
            5121: np.uint8,
            5122: np.int16,
            5123: np.uint16,
            5125: np.uint32,
            5126: np.float32,
        }
        dt = dtype_map[comp_type]
        itemsize = np.dtype(dt).itemsize
        
        byte_stride = bv.get("byteStride", dim * itemsize)
        if byte_stride == dim * itemsize:
            arr = np.frombuffer(bin_data, dtype=dt, count=count * dim, offset=offset)
            if dim > 1:
                arr = arr.reshape(count, dim)
            return arr
        else:
            # Stride
            res = []
            for i in range(count):
                item_off = offset + i * byte_stride
                sub = np.frombuffer(bin_data, dtype=dt, count=dim, offset=item_off)
                res.append(sub)
            return np.array(res)

    nodes = gltf["nodes"]
    anim = gltf["animations"][0]
    channels = anim["channels"]
    samplers = anim["samplers"]
    
    parsed_channels = {}
    for ch in channels:
        target = ch["target"]
        node_idx = target["node"]
        node_name = nodes[node_idx].get("name", f"node_{node_idx}")
        prop = target["path"] # 'rotation' or 'translation'
        
        samp = samplers[ch["sampler"]]
        times = get_accessor_data(samp["input"])
        values = get_accessor_data(samp["output"])
        
        if node_name not in parsed_channels:
            parsed_channels[node_name] = {}
        parsed_channels[node_name][prop] = {
            "times": times.tolist(),
            "values": values.tolist()
        }
        
    print(f"[{filepath}] Parsed {len(parsed_channels)} animated nodes.")
    for name in list(parsed_channels.keys())[:5]:
        props = list(parsed_channels[name].keys())
        print(f"  {name}: {props}")
    return parsed_channels

if __name__ == "__main__":
    parse_glb_animation("game/assets/animations/michael_walk_mixamo.glb")
