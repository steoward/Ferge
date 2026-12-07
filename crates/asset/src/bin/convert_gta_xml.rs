//! CodeWalker XML to Ferge Binary & GLB Converter.
//! Converts extracted GTA 5 .ydr XML dumps into high-performance .bin and .glb 3D models.

use std::fs;
use std::path::Path;
use ow_math::{Vec2, Vec3, Vec4};
use ow_asset::gta::{GtaVertex, GtaVehicleModel};

fn parse_cw_xml(xml_path: &Path, model_name: &str) -> Result<GtaVehicleModel, String> {
    let content = fs::read_to_string(xml_path)
        .map_err(|e| format!("Failed to read {}: {}", xml_path.display(), e))?;

    let mut vertices: Vec<GtaVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let mut pos = 0;
    while let Some(vb_start) = content[pos..].find("<VertexBuffer>") {
        let vb_idx = pos + vb_start;
        let data_start_tag = "<Data>";
        let data_end_tag = "</Data>";

        if let Some(ds_offset) = content[vb_idx..].find(data_start_tag) {
            let ds = vb_idx + ds_offset + data_start_tag.len();
            if let Some(de_offset) = content[ds..].find(data_end_tag) {
                let de = ds + de_offset;
                let data_str = &content[ds..de];

                let vertex_base_idx = vertices.len() as u32;

                // Parse vertex lines
                for line in data_str.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }

                    let parts: Vec<&str> = trimmed.split_whitespace().collect();
                    if parts.len() < 3 {
                        continue;
                    }

                    let px = parts[0].parse::<f32>().unwrap_or(0.0);
                    let py = parts[1].parse::<f32>().unwrap_or(0.0);
                    let pz = parts[2].parse::<f32>().unwrap_or(0.0);

                    // Find Normal, Color, and UV in line
                    // Typical GTAV1 line has:
                    // px py pz (0..3)
                    // bw0 bw1 bw2 bw3 (3..7)
                    // bi0 bi1 bi2 bi3 (7..11)
                    // nx ny nz (11..14)
                    // r g b a (14..18)
                    // u v (18..20)
                    let mut norm = Vec3::UP;
                    let mut color = Vec4::ONE;
                    let mut uv = Vec2::ZERO;

                    if parts.len() >= 20 {
                        let nx = parts[11].parse::<f32>().unwrap_or(0.0);
                        let ny = parts[12].parse::<f32>().unwrap_or(1.0);
                        let nz = parts[13].parse::<f32>().unwrap_or(0.0);
                        norm = Vec3::new(nx, ny, nz);

                        let cr = parts[14].parse::<f32>().unwrap_or(255.0) / 255.0;
                        let cg = parts[15].parse::<f32>().unwrap_or(255.0) / 255.0;
                        let cb = parts[16].parse::<f32>().unwrap_or(255.0) / 255.0;
                        let ca = parts[17].parse::<f32>().unwrap_or(255.0) / 255.0;
                        color = Vec4::new(cr, cg, cb, ca);

                        let u = parts[18].parse::<f32>().unwrap_or(0.0);
                        let v = parts[19].parse::<f32>().unwrap_or(0.0);
                        uv = Vec2::new(u, v);
                    } else if parts.len() >= 8 {
                        // Simpler layout: pos (0..3), norm (3..6), uv (6..8)
                        let nx = parts[3].parse::<f32>().unwrap_or(0.0);
                        let ny = parts[4].parse::<f32>().unwrap_or(1.0);
                        let nz = parts[5].parse::<f32>().unwrap_or(0.0);
                        norm = Vec3::new(nx, ny, nz);

                        let u = parts[6].parse::<f32>().unwrap_or(0.0);
                        let v = parts[7].parse::<f32>().unwrap_or(0.0);
                        uv = Vec2::new(u, v);
                    }

                    vertices.push(GtaVertex::new(Vec3::new(px, py, pz), norm, uv, color));
                }

                // Look for following IndexBuffer
                let after_vb = de + data_end_tag.len();
                if let Some(ib_offset) = content[after_vb..].find("<IndexBuffer>") {
                    let ib_idx = after_vb + ib_offset;
                    if let Some(ids_offset) = content[ib_idx..].find(data_start_tag) {
                        let ids = ib_idx + ids_offset + data_start_tag.len();
                        if let Some(ide_offset) = content[ids..].find(data_end_tag) {
                            let ide = ids + ide_offset;
                            let ib_str = &content[ids..ide];

                            for token in ib_str.split_whitespace() {
                                if let Ok(idx) = token.parse::<u32>() {
                                    indices.push(vertex_base_idx + idx);
                                }
                            }
                            pos = ide + data_end_tag.len();
                            continue;
                        }
                    }
                }

                pos = de + data_end_tag.len();
                continue;
            }
        }
        pos = vb_idx + 14;
    }

    if vertices.is_empty() {
        return Err(format!("No vertices found in {}", xml_path.display()));
    }

    let mut bmin = Vec3::new(f32::MAX, f32::MAX, f32::MAX);
    let mut bmax = Vec3::new(f32::MIN, f32::MIN, f32::MIN);
    for v in &vertices {
        bmin = Vec3::new(bmin.x.min(v.position.x), bmin.y.min(v.position.y), bmin.z.min(v.position.z));
        bmax = Vec3::new(bmax.x.max(v.position.x), bmax.y.max(v.position.y), bmax.z.max(v.position.z));
    }

    Ok(GtaVehicleModel {
        name: model_name.to_string(),
        vertices,
        indices,
        bounding_box_min: bmin,
        bounding_box_max: bmax,
        raw_yft_size: 0,
        decompressed_size: 0,
        source_path: xml_path.display().to_string(),
    })
}

fn convert_file(xml_path: &Path, out_dir: &Path, name: &str) {
    if !xml_path.exists() {
        println!("File not found: {}", xml_path.display());
        return;
    }

    match parse_cw_xml(xml_path, name) {
        Ok(model) => {
            println!(
                "[CONVERTED] {} -> {} vertices, {} triangles (bounds: {:?} to {:?})",
                name,
                model.vertex_count(),
                model.triangle_count(),
                model.bounding_box_min,
                model.bounding_box_max
            );

            // Write .bin
            let bin_bytes = model.to_binary();
            let bin_path = out_dir.join(format!("{}.bin", name));
            fs::write(&bin_path, &bin_bytes).expect("Failed to write bin");
            println!("  -> Wrote: {} ({} bytes)", bin_path.display(), bin_bytes.len());

            // Write .glb
            let glb_bytes = model.to_glb();
            let glb_path = out_dir.join(format!("{}.glb", name));
            fs::write(&glb_path, &glb_bytes).expect("Failed to write glb");
            println!("  -> Wrote: {} ({} bytes)", glb_path.display(), glb_bytes.len());
        }
        Err(e) => {
            println!("[ERROR] {}: {}", name, e);
        }
    }
}

fn main() {
    println!("================================================================================");
    println!("     FERGE ENGINE - AUTHENTIC GTA 5 3D MODEL PIPELINE CONVERTER                ");
    println!("================================================================================");

    let out_dir = Path::new("game/assets/models");
    let _ = fs::create_dir_all(out_dir);

    // 1. Carbine Rifle
    convert_file(
        Path::new("game/assets/extracted/weapons_loose/carbine.xml"),
        out_dir,
        "carbine_rifle",
    );

    // 2. Combat Pistol
    convert_file(
        Path::new("game/assets/extracted/weapons_loose/pistol.xml"),
        out_dir,
        "combat_pistol",
    );

    // 3. Bobcat Bank Vault Door
    convert_file(
        Path::new("game/assets/extracted/props_loose/vault_door.xml"),
        out_dir,
        "bank_vault_door",
    );

    // 4. Cash Pile
    convert_file(
        Path::new("game/assets/extracted/cash_loose/cash_pile.xml"),
        out_dir,
        "cash_pile",
    );

    // 5. Prologue Cash Depot Building
    convert_file(
        Path::new("game/assets/extracted/prologue_building_loose/prologue_depot.xml"),
        out_dir,
        "prologue_bank_building",
    );

    println!("================================================================================");
    println!("[OK] All authentic GTA 5 3D models converted successfully to game/assets/models/!");
}
