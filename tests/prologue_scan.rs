//! Scans a local GTA V installation for the prologue-relevant RPF archives.
//!
//! The test is skipped on a machine without GTA V, but when the archives are
//! present it asserts that they open, report entries, and contain the expected
//! child archives. It never fails merely because the game is not installed.

use std::path::Path;

use ow_asset::rpf::{RpfArchive, RpfEntry, RpfError};

/// The base archive that holds the game's core `models/cdimages` payloads.
const X64E: &str = r"D:\Games\Grand Theft Auto V\mods\x64e.rpf";

/// Child archives the prologue scan depends on.
const EXPECTED_ARCHIVES: &[&str] = &[
    "models/cdimages/weapons.rpf",
    "models/cdimages/componentpeds_ig.rpf",
    "models/cdimages/streamedpeds_ig.rpf",
];

#[test]
fn scan_prologue_assets() {
    if !Path::new(X64E).exists() {
        eprintln!("SKIP [scan_prologue_assets]: {X64E} not present (GTA V not installed)");
        return;
    }

    let mut archive = RpfArchive::open(X64E).expect("x64e.rpf opens when present");
    assert!(
        archive.total_files() > 0,
        "x64e.rpf reports a nonzero file count"
    );
    println!(
        "x64e.rpf: {} files in {} directories, encryption {:?}",
        archive.total_files(),
        archive.total_directories(),
        archive.encryption()
    );

    for expected in EXPECTED_ARCHIVES {
        assert!(
            archive.get_entry(expected).is_some(),
            "x64e.rpf is missing the expected archive {expected}"
        );
    }

    for expected in EXPECTED_ARCHIVES {
        let bytes = archive
            .read_decompressed_by_path(expected)
            .unwrap_or_else(|error| panic!("read {expected}: {error}"));
        let nested = match RpfArchive::from_bytes(bytes) {
            Ok(nested) => nested,
            // NG/AES-encrypted child archives are a documented blocked item:
            // their TOC is ciphertext, so there is nothing to scan.
            Err(RpfError::UnsupportedEncryption(encryption)) => {
                println!("{expected}: encrypted ({encryption:?}), skipping entry scan");
                continue;
            }
            Err(error) => panic!("parse {expected}: {error}"),
        };
        if !nested.encryption().is_unencrypted() {
            println!(
                "{expected}: encrypted ({:?}), skipping entry scan",
                nested.encryption()
            );
            continue;
        }
        assert!(
            nested.total_files() > 0,
            "{expected} reports a nonzero file count"
        );

        let (mut directories, mut binaries, mut resources) = (0, 0, 0);
        for entry in nested.entries() {
            match entry {
                RpfEntry::Directory(_) => directories += 1,
                RpfEntry::BinaryFile(_) => binaries += 1,
                RpfEntry::ResourceFile(_) => resources += 1,
            }
        }
        assert_eq!(
            binaries + resources,
            nested.total_files(),
            "{expected} entry kinds agree with its file count"
        );
        println!(
            "{expected}: {} files, {} directories, {} binaries, {} resources, encryption {:?}",
            nested.total_files(),
            directories,
            binaries,
            resources,
            nested.encryption()
        );
    }
}
