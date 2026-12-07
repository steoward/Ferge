import struct
import numpy as np

with open("game/assets/models/michael.bin", "rb") as f:
    magic = f.read(4)
    vcount, icount = struct.unpack("<II", f.read(8))
    print(f"Magic: {magic}, Vertices: {vcount}, Indices: {icount}")
    
    # Vertex size in Vertex struct:
    # position: 3*4 = 12
    # normal: 3*4 = 12
    # tangent: 3*4 = 12
    # bitangent: 3*4 = 12
    # color: 4*4 = 16
    # uv0: 2*4 = 8
    # uv1: 2*4 = 8
    # bone_weights: 4*4 = 16
    # bone_indices: 4*2 = 8
    # Total = 12+12+12+12+16+8+8+16+8 = 104 bytes?
    # Wait, how was michael.bin written?
