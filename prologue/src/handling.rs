//! Classic RAGE `handling.dat` resolution for the prologue's getaway SUV.
//!
//! The parser itself lives in [`ow_gameplay::handling_data`]; this module only
//! decides which local file to read (if any) and lays an entry over the
//! prologue car's baseline [`HandlingConfig`]. Nothing is shipped: when no file
//! is found the vehicles keep their engine-authored tuning, and a parsed body
//! still supplies the chassis geometry.

use std::io::Read;
use std::path::{Path, PathBuf};

use ow_gameplay::handling::HandlingConfig;
use ow_gameplay::handling_data::{
    HandlingData, HandlingEntry, COL_BRAKE_FORCE, COL_DRIVE_BIAS, COL_GEAR_COUNT, COL_MASS,
    COL_STEERING_LOCK, COL_TRACTION_MAX,
};

use crate::assets::AssetRoots;
use crate::vehicles::Car;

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

/// Looks up `model` in a parsed table and lays its documented columns over the
/// prologue car's baseline, returning `None` when no table was loaded or the
/// model has no row.
///
/// # Semantics: overlay, not replace
///
/// A `handling.dat` row only carries the columns the parser maps (see
/// [`ow_gameplay::handling_data`]). Everything else in a [`HandlingConfig`] -
/// engine drive force, gear ratios, final drive, suspension, handbrake, drag -
/// is left at [`HandlingConfig::default`] by the parser. Returning that config
/// wholesale would silently drop the SUV's engine-authored 8200 N drive force,
/// 12000 N brakes and 1.15 lateral grip for parser defaults whenever a file is
/// present. Instead every mapped column *overrides* its baseline field and
/// unmapped fields *inherit* the baseline, so loading a file only changes what
/// the file actually specifies.
///
/// Column presence decides what overrides, not the value: a row that writes
/// the parser default (brake `1.0` -> 8500 N) still means it, so the SUV's
/// 12000 N must not win just because the numbers happen to match a default.
///
/// The prologue's cars share one chassis, so the SUV baseline is the baseline
/// for every model looked up here, not only `rancherxl`.
pub fn handling_for(data: Option<&HandlingData>, model: &str) -> Option<HandlingConfig> {
    handling_for_model(data, model, None)
}

/// [`handling_for`] with the parsed vehicle model, when the caller has it.
///
/// The two inputs are independent sources of the returned config:
///
/// - A `handling.dat` row overlays its documented tuning columns on the SUV
///   baseline (see [`handling_for`]); the classic table carries no chassis
///   columns, so it never supplies geometry.
/// - The parsed model supplies the chassis, estimated from its real body
///   bounds. A procedural fallback model is engine-authored silhouette
///   geometry, not a parsed body, so it supplies nothing.
///
/// Because the chassis is geometry, not tuning, it does not depend on the
/// table: with no `handling.dat`, or with a table that has no row for `model`,
/// a parsed model still returns the SUV baseline ([`Car::suv_handling_for`]:
/// 2100 kg, 8200 N drive, 12000 N brakes, 0.58 rad steering lock, 1.15 lateral
/// grip, AWD and the SUV gear ratios) carrying its model-derived chassis. That
/// is exactly the config `Car::suv` would build, except the wheel mounts match
/// the drawn body. `None` therefore means neither a row nor parsed geometry is
/// available, and the caller keeps its engine-authored defaults.
pub fn handling_for_model(
    data: Option<&HandlingData>,
    model: &str,
    model_asset: Option<&crate::assets::ModelAsset>,
) -> Option<HandlingConfig> {
    let baseline = Car::suv_handling_for(model_asset);
    match data.and_then(|table| table.get(model)) {
        Some(entry) => Some(overlay(baseline, entry)),
        // No table (or no row): the model still decides the chassis. Without
        // parsed geometry there is nothing to add over the caller's defaults.
        None if model_asset.is_some_and(|asset| !asset.procedural) => Some(baseline),
        None => None,
    }
}

/// Applies one parsed entry's documented columns to `base`.
///
/// The per-field mapping mirrors [`ow_gameplay::handling_data`]'s column
/// table; the conversions and clamps stay in the parser, this only decides
/// which fields the row spoke for.
fn overlay(mut base: HandlingConfig, entry: &HandlingEntry) -> HandlingConfig {
    let parsed = &entry.config;
    let has = |column: usize| entry.columns.get(column).is_some();

    if has(COL_MASS) {
        base.mass = parsed.mass;
    }
    if has(COL_DRIVE_BIAS) {
        base.drive_bias_front = parsed.drive_bias_front;
        base.drivetrain = parsed.drivetrain;
    }
    if has(COL_GEAR_COUNT) {
        base.gear_count = parsed.gear_count;
    }
    if has(COL_BRAKE_FORCE) {
        base.brake_force = parsed.brake_force;
    }
    if has(COL_STEERING_LOCK) {
        base.steering_lock = parsed.steering_lock;
    }
    if has(COL_TRACTION_MAX) {
        base.tire_grip_lateral = parsed.tire_grip_lateral;
        base.tire_grip_longitudinal = parsed.tire_grip_longitudinal;
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_gameplay::handling::{ChassisGeometry, DrivetrainType};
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

        // An explicit override is laid over the baseline tuning, not
        // substituted for it.
        let parsed = handling_for(Some(&data()), "rancherxl").unwrap();
        let suv = Car::suv_with_handling(Vec3::ZERO, 0.0, parsed);
        assert_eq!(suv.vehicle.handling.mass, 2600.0);
        assert_eq!(suv.vehicle.handling.gear_count, 6);
    }

    #[test]
    fn parsed_rows_overlay_the_suv_baseline_instead_of_replacing_it() {
        let baseline = Car::suv_handling();
        let suv = handling_for(Some(&data()), "rancherxl").expect("rancherxl row");

        // Overridden: every field the row has a column for.
        assert_eq!(suv.mass, 2600.0);
        assert_eq!(suv.gear_count, 6);
        assert_eq!(suv.drive_bias_front, 0.5);
        assert_eq!(suv.drivetrain, DrivetrainType::AllWheelDrive);
        assert!((suv.brake_force - 1.2 * 8500.0).abs() < 1e-3);
        assert!((suv.steering_lock - 32.0_f32.to_radians()).abs() < 1e-6);
        assert!((suv.tire_grip_lateral - 1.6).abs() < 1e-6);
        assert!((suv.tire_grip_longitudinal - 1.6).abs() < 1e-6);

        // Inherited: fields the parser never maps keep the SUV's tuning.
        assert_eq!(suv.drive_force, baseline.drive_force);
        assert_eq!(suv.gear_ratios, baseline.gear_ratios);
        assert_eq!(suv.final_drive_ratio, baseline.final_drive_ratio);
        assert_eq!(suv.handbrake_force, baseline.handbrake_force);
        assert_eq!(suv.suspension_stiffness, baseline.suspension_stiffness);
        assert_eq!(
            suv.suspension_rest_length,
            baseline.suspension_rest_length
        );
        assert_eq!(
            suv.anti_roll_bar_stiffness,
            baseline.anti_roll_bar_stiffness
        );
        assert_eq!(suv.drag_coefficient, baseline.drag_coefficient);
    }

    #[test]
    fn an_explicit_column_overrides_even_when_it_equals_the_parser_default() {
        // Brake column 1.0 maps to the parser's default 8500 N while the SUV
        // baseline is 12000 N: a value-based overlay would wrongly keep the
        // latter. Presence, not value, is what the row spoke for.
        let row = "RANCHERXL 2600.0 1.0 85 0.0 0.0 -0.1 0.5 6 0.5 1.0 150.0 1.0 0.35 1.0 32.0 1.6\n";
        let data = HandlingData::parse(row).expect("row should parse");
        let suv = handling_for(Some(&data), "rancherxl").expect("rancherxl row");

        assert_eq!(suv.brake_force, HandlingConfig::default().brake_force);
        assert_ne!(suv.brake_force, Car::suv_handling().brake_force);
        assert_eq!(suv.mass, 2600.0);
    }

    /// Parsed body bounds of the prologue SUV (2.3047 m wide, 1.8022 m tall,
    /// 5.2773 m long), the same fixture the gameplay chassis tests use.
    fn suv_model_bounds() -> (Vec3, Vec3) {
        (
            Vec3::new(-1.15235, 0.0, -2.63865),
            Vec3::new(1.15235, 1.8022, 2.63865),
        )
    }

    fn suv_model() -> crate::assets::ModelAsset {
        let (bounds_min, bounds_max) = suv_model_bounds();
        crate::assets::ModelAsset {
            name: "rancherxl".into(),
            mesh: crate::geom::MeshBuf::new(),
            bounds_min,
            bounds_max,
            source: Some("rancherxl.yft".into()),
            procedural: false,
        }
    }

    #[test]
    fn a_classic_row_never_overwrites_a_model_derived_chassis() {
        let (min, max) = suv_model_bounds();
        let model_chassis = ChassisGeometry::from_model_bounds(min, max);
        assert_ne!(model_chassis, ChassisGeometry::default());

        let data = data();
        let entry = data.get("rancherxl").expect("rancherxl row");
        // The classic table has no geometry columns: the row's config keeps
        // the default chassis, which is exactly why copying it wholesale
        // would throw the model-derived geometry away.
        assert_eq!(entry.config.chassis, ChassisGeometry::default());

        let base = HandlingConfig {
            chassis: model_chassis,
            ..Car::suv_handling()
        };
        let overlaid = overlay(base, entry);
        assert_eq!(
            overlaid.chassis, model_chassis,
            "the overlay must keep the model-derived chassis"
        );
        // The mapped columns still override.
        assert_eq!(overlaid.mass, 2600.0);
    }

    #[test]
    fn model_bounds_reach_the_suv_chassis_through_the_handling_overlay() {
        let (min, max) = suv_model_bounds();
        let expected = ChassisGeometry::from_model_bounds(min, max);
        let data = data();
        let model = suv_model();

        let handling = handling_for_model(Some(&data), "rancherxl", Some(&model))
            .expect("rancherxl row");
        assert_eq!(handling.chassis, expected);
        assert_eq!(handling.mass, 2600.0, "the row still overlays its columns");

        // Without a model the historical default chassis is kept, and a
        // procedural fallback is not parsed geometry either.
        let no_model = handling_for(Some(&data), "rancherxl").expect("rancherxl row");
        assert_eq!(no_model.chassis, ChassisGeometry::default());
        let procedural = crate::assets::ModelAsset {
            procedural: true,
            ..suv_model()
        };
        let fallback = handling_for_model(Some(&data), "rancherxl", Some(&procedural))
            .expect("rancherxl row");
        assert_eq!(fallback.chassis, ChassisGeometry::default());

        // And the car built from it runs the model-derived mounts.
        let car = Car::suv_with_model(Vec3::ZERO, 0.0, handling, None);
        assert_eq!(car.vehicle.handling.chassis, expected);
    }

    #[test]
    fn a_parsed_model_derives_the_chassis_without_a_handling_table() {
        let (min, max) = suv_model_bounds();
        let expected = ChassisGeometry::from_model_bounds(min, max);
        assert_ne!(expected, ChassisGeometry::default());
        let model = suv_model();

        // No table at all: the parsed body alone still yields the SUV baseline
        // with its geometry, so the simulated mounts match the drawn mesh.
        let handling = handling_for_model(None, "rancherxl", Some(&model))
            .expect("parsed geometry is a source even without a handling.dat");
        assert_eq!(handling.chassis, expected);
        // Exact baseline values: the same tuning Car::suv() builds, not
        // HandlingConfig::default (which the parser leaves unmapped fields at).
        assert_eq!(handling.mass, 2100.0);
        assert_eq!(handling.drive_force, 8200.0);
        assert_eq!(handling.brake_force, 12000.0);
        assert_eq!(handling.steering_lock, 0.58);
        assert_eq!(handling.tire_grip_lateral, 1.15);
        assert_eq!(handling.drivetrain, DrivetrainType::AllWheelDrive);
        assert_eq!(handling.gear_ratios, [-3.0, 3.4, 2.2, 1.55, 1.15, 0.92, 0.78]);
        assert_ne!(handling.mass, HandlingConfig::default().mass);

        // A table without this model's row behaves the same as no table.
        let no_row = handling_for_model(Some(&data()), "not_a_vehicle", Some(&model))
            .expect("parsed geometry is a source even without a row");
        assert_eq!(no_row.chassis, expected);
        assert_eq!(no_row.mass, 2100.0);

        // Nothing parsed: the caller keeps its defaults.
        assert!(handling_for_model(None, "rancherxl", None).is_none());
        let procedural = crate::assets::ModelAsset {
            procedural: true,
            ..suv_model()
        };
        assert!(handling_for_model(None, "rancherxl", Some(&procedural)).is_none());

        // The car built from the no-table config runs the same baseline tuning
        // on the model-derived mounts.
        let car = Car::suv_with_handling(Vec3::ZERO, 0.0, handling);
        assert_eq!(car.vehicle.handling.chassis, expected);
        assert_eq!(car.vehicle.handling.mass, 2100.0);
    }
}
