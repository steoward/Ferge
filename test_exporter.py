import sys
import struct
from pathlib import Path
import fivefury

def export_to_ferge_bin(name, vertices, indices, bmin, bmax, out_path):
    """
    Serializes to Ferge Engine .bin format:
    Magic: 'FERGEMSH' (8 bytes)
    Version: 1 (4 bytes)
    vert_count: u32
    index_count: u32
    bmin: 3 x f32
    bmax: 3 x f32
    Vertices: N x 48 bytes (px,py,pz, nx,ny,nz, u,v, r,g,b,a)
    Indices: M x 4 bytes (u32)
    """
    vert_count = len(vertices)
    index_count = len(indices)
    
    header = struct.pack(
        "<8sIIIffffff",
        b"FERGEMSH",
        1,
        vert_count,
        index_count,
        bmin[0], bmin[1], bmin[2],
        bmax[0], bmax[1], bmax[2]
    )
    
    vert_bytes = bytearray()
    for v in vertices:
        # px, py, pz, nx, ny, nz, u, v, r, g, b, a
        pos = v['pos']
        norm = v.get('norm', (0.0, 1.0, 0.0))
        uv = v.get('uv', (0.0, 0.0))
        col = v.get('col', (1.0, 1.0, 1.0, 1.0))
        vert_bytes.extend(struct.pack(
            "<ffffff ffffff",
            pos[0], pos[1], pos[2],
            norm[0], norm[1], norm[2],
            uv[0], uv[1],
            col[0], col[1], col[2], col[3]
        ))
        
    idx_bytes = struct.pack(f"<{index_count}I", *indices)
    
    Path(out_path).parent.mkdir(parents=True, exist_ok=True)
    with open(out_path, "wb") as f:
        f.write(header)
        f.write(vert_bytes)
        f.write(idx_bytes)
        
    print(f"[OK] Exported {name}: {vert_count} vertices, {index_count//3} triangles -> {out_path} ({len(header)+len(vert_bytes)+len(idx_bytes)} bytes)")

def collect_from_mesh(mesh, base_index=0):
    verts = []
    positions = mesh.positions
    normals = mesh.normals if hasattr(mesh, 'normals') and mesh.normals is not None and len(mesh.normals) == len(positions) else None
    texcoords = mesh.texcoords if hasattr(mesh, 'texcoords') and mesh.texcoords is not None and len(mesh.texcoords) == len(positions) else None
    colours = mesh.colours0 if hasattr(mesh, 'colours0') and mesh.colours0 is not None and len(mesh.colours0) == len(positions) else None
    
    for i, p in enumerate(positions):
        norm = (normals[i].x, normals[i].y, normals[i].z) if normals else (0.0, 1.0, 0.0)
        uv = (texcoords[i].x, texcoords[i].y) if texcoords else (0.0, 0.0)
        if colours:
            c = colours[i]
            col = (c[0]/255.0, c[1]/255.0, c[2]/255.0, c[3]/255.0) if hasattr(c, '__getitem__') else (1.0, 1.0, 1.0, 1.0)
        else:
            col = (1.0, 1.0, 1.0, 1.0)
            
        verts.append({
            'pos': (p.x, p.y, p.z),
            'norm': norm,
            'uv': uv,
            'col': col
        })
        
    indices = [idx + base_index for idx in mesh.indices]
    return verts, indices

print("fivefury exporter module ready!")
