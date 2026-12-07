import sys
import os
import struct
from pathlib import Path
import fivefury

def export_to_ferge_bin(name, vertices, indices, out_path):
    if not vertices or not indices:
        print(f"[SKIP] Empty geometry for {name}")
        return
        
    bmin = [min(v['pos'][c] for v in vertices) for c in range(3)]
    bmax = [max(v['pos'][c] for v in vertices) for c in range(3)]
    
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
        
    print(f"[SUCCESS] Exported {name}: {vert_count} vertices, {index_count//3} triangles -> {out_path} (bounds: {bmin} to {bmax})")

def collect_mesh_data_transformed(mesh, base_index=0, is_ped=True, uv_offset=(0.0, 0.0), uv_scale=(1.0, 1.0)):
    verts = []
    positions = mesh.positions
    normals = mesh.normals if hasattr(mesh, 'normals') and mesh.normals is not None and len(mesh.normals) == len(positions) else None
    
    uvs = None
    if hasattr(mesh, 'texcoords') and mesh.texcoords and len(mesh.texcoords) > 0:
        if len(mesh.texcoords[0]) == len(positions):
            uvs = mesh.texcoords[0]
            
    colours = mesh.colours0 if hasattr(mesh, 'colours0') and mesh.colours0 is not None and len(mesh.colours0) == len(positions) else None
    
    for i, p in enumerate(positions):
        # Canonical GTA -> Ferge coordinate transformation:
        # GTA: X = Right, Y = Forward, Z = Up
        # Ferge: X = Right, Y = Up, Z = Forward
        if is_ped:
            # Feet ground alignment: GTA Z min is ~ -0.98
            fx = p.x
            fy = p.z + 0.98
            fz = p.y
            fn_x = normals[i].x if normals else 0.0
            fn_y = normals[i].z if normals else 1.0
            fn_z = normals[i].y if normals else 0.0
        else:
            # Vehicle ground alignment: GTA Z min is ~ -0.63
            fx = p.x
            fy = p.z + 0.63
            fz = p.y
            fn_x = normals[i].x if normals else 0.0
            fn_y = normals[i].z if normals else 1.0
            fn_z = normals[i].y if normals else 0.0
            
        norm = (fn_x, fn_y, fn_z)
        
        # Atlas UV Remapping:
        if uvs:
            u_raw = uvs[i].x % 1.0
            v_raw = uvs[i].y % 1.0
            u = uv_offset[0] + u_raw * uv_scale[0]
            v = uv_offset[1] + v_raw * uv_scale[1]
        else:
            u, v = 0.0, 0.0
            
        col = (1.0, 1.0, 1.0, 1.0)
            
        verts.append({
            'pos': (fx, fy, fz),
            'norm': norm,
            'uv': (u, v),
            'col': col
        })
        
    indices = [int(idx + base_index) for idx in mesh.indices]
    return verts, indices

def convert_ped_components(name, part_specs, out_path):
    all_verts = []
    all_indices = []
    
    for (path, uv_off, uv_sc) in part_specs:
        if not os.path.exists(path):
            print(f"Warning: {path} not found")
            continue
        try:
            ydd = fivefury.read_ydd(path)
            for d in ydd.drawables:
                for mesh in d.drawable.iter_meshes():
                    v, idx = collect_mesh_data_transformed(
                        mesh, len(all_verts), is_ped=True, uv_offset=uv_off, uv_scale=uv_sc
                    )
                    all_verts.extend(v)
                    all_indices.extend(idx)
        except Exception as e:
            print(f"Error reading {path}: {e}")
            
    export_to_ferge_bin(name, all_verts, all_indices, out_path)

def convert_vehicle(name, yft_path, out_path):
    if not os.path.exists(yft_path):
        print(f"Warning: {yft_path} not found")
        return
        
    all_verts = []
    all_indices = []
    try:
        yft = fivefury.read_yft(yft_path)
        for mesh in yft.iter_meshes():
            v, idx = collect_mesh_data_transformed(
                mesh, len(all_verts), is_ped=False, uv_offset=(0.0, 0.0), uv_scale=(1.0, 1.0)
            )
            all_verts.extend(v)
            all_indices.extend(idx)
    except Exception as e:
        print(f"Error reading {yft_path}: {e}")
        
    export_to_ferge_bin(name, all_verts, all_indices, out_path)

if __name__ == "__main__":
    out_dir = Path("game/assets/models")
    
    # 1. Michael Townley (Head, Uppr, Lowr mapped to 4 quadrants)
    # (0,0)->Uppr, (0.5,0)->Head, (0,0.5)->Lowr, (0.5,0.5)->Accs
    m_parts = [
        ("game/assets/extracted/peds_loose/player_zero/uppr_000_u.ydd", (0.0, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/peds_loose/player_zero/head_000_r.ydd", (0.5, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/peds_loose/player_zero/lowr_000_u.ydd", (0.0, 0.5), (0.5, 0.5)),
    ]
    convert_ped_components("Michael Townley", m_parts, out_dir / "michael.bin")
    
    # 2. Trevor Philips
    t_parts = [
        ("game/assets/extracted/player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/uppr_000_u.ydd", (0.0, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/head_000_r.ydd", (0.5, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/lowr_000_u.ydd", (0.0, 0.5), (0.5, 0.5)),
        ("game/assets/extracted/player_two_loose/models/cdimages/streamedpeds_players.rpf/player_two/feet_000_u.ydd", (0.5, 0.5), (0.5, 0.5)),
    ]
    convert_ped_components("Trevor Philips", t_parts, out_dir / "trevor.bin")
    
    # 3. Brad Snider
    b_parts = [
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/uppr_000_u.ydd", (0.0, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/head_000_r.ydd", (0.5, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/lowr_000_u.ydd", (0.0, 0.5), (0.5, 0.5)),
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_brad/feet_000_u.ydd", (0.5, 0.5), (0.5, 0.5)),
    ]
    convert_ped_components("Brad Snider", b_parts, out_dir / "brad.bin")
    
    # 4. Security Guard
    g_parts = [
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/uppr_000_u.ydd", (0.0, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/head_000_r.ydd", (0.5, 0.0), (0.5, 0.5)),
        ("game/assets/extracted/cutspeds_loose/levels/gta5/generic/cutspeds.rpf/cs_prolsec_02/lowr_000_u.ydd", (0.0, 0.5), (0.5, 0.5)),
    ]
    convert_ped_components("Security Guard", g_parts, out_dir / "guard.bin")
    
    # 5. North Yankton State Police Trooper
    sp_parts = [
        ("game/assets/extracted/snowcop_loose/s_m_m_snowcop_01.ydd", (0.0, 0.0), (1.0, 1.0)),
    ]
    convert_ped_components("State Police Trooper", sp_parts, out_dir / "police_trooper.bin")
    
    # 6. North Yankton Getaway SUV (RancherXL)
    convert_vehicle("Getaway SUV (RancherXL)", "game/assets/extracted/vehicles_loose/rancherxl.yft", out_dir / "rancherxl.bin")
    
    # 7. North Yankton State Patrol Cruiser (PoliceOld1)
    convert_vehicle("State Police Cruiser (PoliceOld1)", "game/assets/extracted/vehicles_loose/policeold1.yft", out_dir / "policeold1.bin")

    print("\n[ALL REAL GTA 5 ASSETS CONVERTED INTO CANONICAL FERGE SPACE]")
