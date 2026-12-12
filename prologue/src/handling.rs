//! Classic RAGE `handling.dat` resolution for the prologue's getaway SUV.
//!
//! The parser itself lives in [`ow_gameplay::handling_data`]; this module only
//! decides which local file to read (if any) and maps an entry onto a
//! [`HandlingConfig`]. Nothing is shipped: when no file is found the vehicles
//! keep their engine-authored defaults.

use std::io::Read;
use std::path::{Path, PathBuf};

use ow_gameplay::handling::HandlingConfig;
use ow_gameplay::handling_data::HandlingData;

use crate::assets::AssetRoots;

/// Conventional locations of a classic `handling.dat` relative to an asset
/// pool or a GTA install root. The first one that exists wins.
const HANDLING_RELATIVE_PATHS: &[&str] = &[
    "handling.dat",
    "extracted/handling.dat",
    "common/data/handling.dat",
    "data/handling.dat",
    "update/common/data/handling.dat",
];

/// Default GTA V install searched after the project pools.
#[cfg(windows)]
const DEFAULT_GTA_ROOT: &str = r"D:\Games\Grand Theft Auto V";

/// Upper bound on the handling file read. Real `handling.dat` tables are a few
/// megabytes; anything past this is not one, and reading it whole would let a
/// hostile or corrupt file exhaust memory before the parser can reject it.
const MAX_HANDLING_BYTES: u64 = 64 * 1024 * 1024;

/// Every file that could hold handling data, in priority order: the
/// repository's GTA asset pool, the prologue assets, then user-owned GTA
/// installs (`FERGE_GTA_ROOT` before the default location).
pub fn handling_candidates(roots: &AssetRoots) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    for dir in [&roots.legacy, &roots.base, &roots.local] {
        push_under(&mut candidates, dir);
    }

    if let Some(root) = std::env::var_os("FERGE_GTA_ROOT") {
        push_under(&mut candidates, &PathBuf::from(root));
    }

    #[cfg(windows)]
    push_under(&mut candidates, Path::new(DEFAULT_GTA_ROOT));

    candidates
}

fn push_under(candidates: &mut Vec<PathBuf>, dir: &Path) {
    // An empty root (unset environment variable, blank setting) would join to
    // bare relative paths and silently pick up a handling.dat from whatever
    // directory the game happens to run in.
    if dir.as_os_str().is_empty() {
        return;
    }
    for relative in HANDLING_RELATIVE_PATHS {
        let path = dir.join(relative);
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
}

/// First existing `handling.dat`, if any.
pub fn resolve_handling_path(roots: &AssetRoots) -> Option<PathBuf> {
    handling_candidates(roots).into_iter().find(|path| path.is_file())
}

/// Reads and parses the first available `handling.dat`.
///
/// A missing file is not an error (the caller falls back to defaults); an
/// unreadable or malformed file is reported and also falls back.
pub fn load(roots: &AssetRoots) -> Option<HandlingData> {
    let path = resolve_handling_path(roots)?;
    let text = match read_bounded(&path, MAX_HANDLING_BYTES) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("[ASSETS] handling {}: {}", path.display(), error);
            return None;
        }
    };
    match HandlingData::parse(&text) {
        Ok(data) => {
            println!(
                "[ASSETS] handling: {} vehicles from {}",
                data.len(),
                path.display()
            );
            Some(data)
        }
        Err(error) => {
            eprintln!("[ASSETS] handling {} rejected: {}", path.display(), error);
            None
        }
    }
}

/// Reads a text file, refusing anything larger than `limit` bytes.
///
/// The size is checked before allocating the string so an ordinary huge file
/// is rejected without being read. The read itself is also capped: metadata
/// cannot bound a special file (a pipe reports length 0) or one that grows
/// between the check and the read, so a stream past the limit is detected
/// after at most `limit + 1` bytes instead of being read whole.
fn read_bounded(path: &Path, limit: u64) -> std::io::Result<String> {
    let file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    if size > limit {
        return Err(oversized(size, limit));
    }
    read_capped(file, limit)
}

/// Reads UTF-8 text from `source`, rejecting anything past `limit` bytes.
fn read_capped(source: impl Read, limit: u64) -> std::io::Result<String> {
    let mut text = String::new();
    source
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(oversized(text.len() as u64, limit));
    }
    Ok(text)
}

fn oversized(size: u64, limit: u64) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("file is {size} bytes (limit {limit})"),
    )
}

/// Looks up `model` in a parsed table, returning `None` when no table was
/// loaded or the model has no row.
pub fn handling_for(data: Option<&HandlingData>, model: &str) -> Option<HandlingConfig> {
    data?.get(model).map(|entry| entry.config.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicles::Car;
    use ow_gameplay::handling::DrivetrainType;
    use ow_math::Vec3;

    // Synthetic rows: mass, ..., drive bias (6), gears (7), ..., brake (11),
    // ..., steering lock in degrees (14), traction (15).
    const SYNTHETIC: &str = r#"
! Synthetic handling.dat used by the unit tests.
RANCHERXL 2600.0 1.0 85 0.0 0.0 -0.1 0.5 6 0.5 1.0 150.0 1.2 0.35 1.0 32.0 1.6 1.5 1.4 0.1 0.5
ADDER     1000.0 1.0 85 0.0 0.0 -0.1 0.0 5 0.5 1.0 150.0 1.0 0.35 1.0 35.0 1.8 1.5 1.4 0.1 0.5
"#;

    fn data() -> HandlingData {
        HandlingData::parse(SYNTHETIC).expect("synthetic handling.dat should parse")
    }

    #[test]
    fn maps_synthetic_handling_dat_rows() {
        let data = data();

        let suv = handling_for(Some(&data), "rancherxl").expect("rancherxl row");
        assert_eq!(suv.mass, 2600.0);
        assert_eq!(suv.gear_count, 6);
        assert_eq!(suv.drive_bias_front, 0.5);
        assert_eq!(suv.drivetrain, DrivetrainType::AllWheelDrive);
        assert!((suv.brake_force - 1.2 * 8500.0).abs() < 1e-3);
        assert!((suv.steering_lock - 32.0_f32.to_radians()).abs() < 1e-6);
        assert!((suv.tire_grip_lateral - 1.6).abs() < 1e-6);
        assert!((suv.tire_grip_longitudinal - 1.6).abs() < 1e-6);

        // Model lookup ignores ASCII case.
        assert!(handling_for(Some(&data), "RancherXL").is_some());
        let adder = handling_for(Some(&data), "ADDER").expect("adder row");
        assert_eq!(adder.drivetrain, DrivetrainType::RearWheelDrive);
    }

    #[test]
    fn resolves_project_pool_before_install_roots() {
        let root = std::env::temp_dir().join(format!("ferge-handling-{}", std::process::id()));
        let legacy = root.join("game/assets");
        let base = root.join("prologue/assets");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("handling.dat"), "RANCHERXL 1.0\n").unwrap();
        std::fs::write(legacy.join("handling.dat"), "RANCHERXL 2.0\n").unwrap();

        let roots = AssetRoots {
            base: base.clone(),
            generated: base.join("generated"),
            authored: base.join("generated"),
            local: base.join("local"),
            legacy: legacy.clone(),
        };
        assert_eq!(resolve_handling_path(&roots), Some(legacy.join("handling.dat")));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn bounded_read_refuses_oversized_files() {
        let root = std::env::temp_dir().join(format!("ferge-handling-cap-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("handling.dat");
        std::fs::write(&path, "RANCHERXL 1.0\n").unwrap();

        assert_eq!(read_bounded(&path, 64).unwrap(), "RANCHERXL 1.0\n");
        let error = read_bounded(&path, 4).expect_err("a file past the cap must be rejected");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn capped_read_stops_a_stream_that_outgrows_the_metadata_bound() {
        use std::io::Cursor;

        // A special file reports length 0 and can still stream forever; the
        // read must stop at the cap, not trust the metadata.
        let stream = Cursor::new(b"0123456789".to_vec());
        assert_eq!(read_capped(stream, 10).unwrap(), "0123456789");

        let stream = Cursor::new(b"0123456789".to_vec());
        let error = read_capped(stream, 9).expect_err("one byte past the cap must fail");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        let stream = Cursor::new(b"0123456789".to_vec());
        assert_eq!(
            read_capped(stream, 0).expect_err("any byte past a zero cap must fail").kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn empty_asset_root_does_not_resolve_against_the_working_directory() {
        let mut candidates = Vec::new();
        push_under(&mut candidates, Path::new(""));
        assert!(
            candidates.is_empty(),
            "an empty root must not produce relative candidates: {candidates:?}"
        );
    }

    #[test]
    fn missing_handling_falls_back_to_suv_defaults() {
        // No file loaded, or a model with no row: no override is produced.
        assert!(handling_for(None, "rancherxl").is_none());
        assert!(handling_for(Some(&data()), "not_a_vehicle").is_none());

        // `Car::suv` keeps the engine-authored baseline.
        let baseline = Car::suv(Vec3::ZERO, 0.0);
        assert_eq!(baseline.vehicle.handling.mass, 2100.0);
        assert_eq!(baseline.vehicle.handling.drive_force, 8200.0);
        assert_eq!(
            baseline.vehicle.handling.drivetrain,
            DrivetrainType::AllWheelDrive
        );

        // An explicit override replaces the baseline tuning.
        let parsed = handling_for(Some(&data()), "rancherxl").unwrap();
        let suv = Car::suv_with_handling(Vec3::ZERO, 0.0, parsed);
        assert_eq!(suv.vehicle.handling.mass, 2600.0);
        assert_eq!(suv.vehicle.handling.gear_count, 6);
    }
}
