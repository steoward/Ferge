use std::path::Path;
use ow_asset::rpf::{RpfArchive, RpfEntry};

#[test]
fn scan_prologue_assets() {
    let _rpf_candidates = [
        r"D:\Games\Grand Theft Auto V\mods\x64e.rpf",
        r"D:\Games\Grand Theft Auto V\mods\update\x64\dlcpacks\NVE\dlc.rpf",
        r"D:\Games\Grand Theft Auto V\mods\update\x64\dlcpacks\NVE_2\dlc.rpf",
        r"D:\Games\Grand Theft Auto V\mods\update\x64\dlcpacks\NVE_3\dlc.rpf",
        r"D:\Games\Grand Theft Auto V\mods\update\x64\dlcpacks\NVE_props_addon\dlc.rpf",
    ];

    let _search_terms: Vec<&str> = vec![];

    let p = Path::new(r"D:\Games\Grand Theft Auto V\mods\x64e.rpf");
    if let Ok(mut archive) = RpfArchive::open(p) {
        println!("Opened mods/x64e.rpf");

        // 1. Inspect weapons.rpf
        if let Ok(weap_bytes) = archive.read_decompressed_by_path("models/cdimages/weapons.rpf") {
            println!("\n--- Decompressed weapons.rpf: {:.2} MB ---", weap_bytes.len() as f64 / 1024.0 / 1024.0);
            if let Ok(weap_rpf) = RpfArchive::from_bytes(weap_bytes) {
                println!("weapons.rpf entries: {}, encryption: {:?}", weap_rpf.total_files(), weap_rpf.encryption());
                for entry in weap_rpf.entries() {
                    let name = entry.name().to_ascii_lowercase();
                    if name.contains("carbine") || name.contains("pistol") || name.contains("rifle") || name.contains("bomb") {
                        println!("  Weapon entry: {} ({:?})", entry.virtual_path(), match entry {
                            RpfEntry::Directory(_) => "Dir",
                            RpfEntry::BinaryFile(_) => "Binary",
                            RpfEntry::ResourceFile(_) => "Resource",
                        });
                    }
                }
            }
        }

        // 2. Inspect componentpeds_ig.rpf & streamedpeds_ig.rpf
        for ped_rpf_path in &["models/cdimages/componentpeds_ig.rpf", "models/cdimages/streamedpeds_ig.rpf", "models/cdimages/componentpeds_s_m_m.rpf"] {
            if let Ok(ped_bytes) = archive.read_decompressed_by_path(ped_rpf_path) {
                println!("\n--- Decompressed {}: {:.2} MB ---", ped_rpf_path, ped_bytes.len() as f64 / 1024.0 / 1024.0);
                if let Ok(ped_rpf) = RpfArchive::from_bytes(ped_bytes) {
                    println!("Entries: {}, encryption: {:?}", ped_rpf.total_files(), ped_rpf.encryption());
                    for entry in ped_rpf.entries() {
                        let name = entry.name().to_ascii_lowercase();
                        if name.contains("prologue") || name.contains("brad") || name.contains("michael") || name.contains("trevor") || name.contains("sec") || name.contains("bank") || name.contains("guard") {
                            println!("  Ped entry: {} ({:?})", entry.virtual_path(), match entry {
                                RpfEntry::Directory(_) => "Dir",
                                RpfEntry::BinaryFile(_) => "Binary",
                                RpfEntry::ResourceFile(_) => "Resource",
                            });
                        }
                    }
                }
            }
        }
    }
}
