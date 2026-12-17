//! Parser for the classic RAGE text vehicle handling file (`handling.dat`).
//!
//! The file is a whitespace-separated table: every data line starts with a
//! vehicle model name followed by numeric columns. This parser interprets a
//! small, documented subset of those columns and keeps the complete numeric
//! row in [`HandlingEntry::columns`] so callers can read the rest themselves.
//!
//! # Documented column subset
//!
//! Indices are 0-based over the numeric fields (the model name is not a
//! column) and follow the classic RAGE `handling.dat` layout:
//!
//! | Index | RAGE field | Mapped to |
//! |-------|------------|-----------|
//! | 0 | `fMass` (kg) | [`HandlingConfig::mass`] |
//! | 6 | `m_nDriveBias` (0 = rear, 1 = front) | [`HandlingConfig::drive_bias_front`] and [`HandlingConfig::drivetrain`] |
//! | 7 | `m_nDriveGears` | [`HandlingConfig::gear_count`] |
//! | 11 | `m_fBrakeForce` | [`HandlingConfig::brake_force`] |
//! | 14 | `m_fSteeringLock` (degrees) | [`HandlingConfig::steering_lock`] (radians) |
//! | 15 | `m_fTractionCurveMax` | [`HandlingConfig::tire_grip_lateral`] and [`HandlingConfig::tire_grip_longitudinal`] |
//!
//! Gear ratios are not stored in `handling.dat`, so
//! [`HandlingConfig::gear_ratios`] and [`HandlingConfig::final_drive_ratio`]
//! keep their defaults.
//!
//! # Chassis geometry
//!
//! The classic table carries no track, wheelbase, wheel radius or mount height
//! columns, so [`HandlingConfig::chassis`] keeps its default here. A caller
//! that knows the vehicle's real dimensions (for example from the parsed model
//! bounds via [`crate::handling::ChassisGeometry::from_model_bounds`]) sets
//! them on the config explicitly; the parser never guesses them from unrelated
//! columns. The complete numeric row stays available in
//! [`HandlingEntry::columns`] for a caller whose table variant does carry
//! geometry.
//!
//! # Parsing policy
//!
//! - A `!` starts a comment that runs to the end of the line. Lines whose
//!   first non-whitespace character is `;` are also skipped, because some
//!   releases use `;` for header comments.
//! - Blank lines are ignored.
//! - A UTF-8 byte-order mark (`U+FEFF`) at the start of any line is ignored:
//!   files edited on Windows often carry one, and concatenated files can have
//!   one mid-document; it must not become part of a model name (or a phantom
//!   entry of its own).
//! - The first token on a line is the model name. [`HandlingData::get`]
//!   matches names case-insensitively (ASCII).
//! - A malformed or non-finite number is a hard error carrying the 1-based
//!   line number and 0-based column index ([`HandlingDataError`]); bad rows
//!   are not silently skipped.
//! - If a row is shorter than a documented column index, that field keeps its
//!   [`HandlingConfig::default`] value.
//! - If the same model appears more than once, the last row wins.

use std::collections::HashMap;
use std::fmt;

use crate::handling::{DrivetrainType, HandlingConfig};

/// Column index of `fMass` in kilograms.
pub const COL_MASS: usize = 0;
/// Column index of `m_nDriveBias` (0.0 = rear-wheel drive, 1.0 = front-wheel drive).
pub const COL_DRIVE_BIAS: usize = 6;
/// Column index of `m_nDriveGears` (number of forward gears).
pub const COL_GEAR_COUNT: usize = 7;
/// Column index of `m_fBrakeForce`.
pub const COL_BRAKE_FORCE: usize = 11;
/// Column index of `m_fSteeringLock` in degrees.
pub const COL_STEERING_LOCK: usize = 14;
/// Column index of `m_fTractionCurveMax` (peak tire traction coefficient).
pub const COL_TRACTION_MAX: usize = 15;

const MASS_MIN: f32 = 100.0;
const MASS_MAX: f32 = 20_000.0;

const MIN_GEARS: usize = 1;
const MAX_GEARS: usize = 6;

/// Newtons per `m_fBrakeForce` unit. Chosen so 1.0 maps to
/// [`HandlingConfig::default`]'s 8500 N brake force.
const BRAKE_FORCE_PER_UNIT: f32 = 8500.0;
const BRAKE_FORCE_MIN: f32 = 500.0;
const BRAKE_FORCE_MAX: f32 = 30_000.0;

const STEERING_LOCK_MIN: f32 = 0.05;
const STEERING_LOCK_MAX: f32 = 1.2;

const TIRE_GRIP_MIN: f32 = 0.2;
const TIRE_GRIP_MAX: f32 = 2.5;

/// One parsed `handling.dat` row.
#[derive(Debug, Clone)]
pub struct HandlingEntry {
    /// Model name exactly as written in the file (e.g. `ADDER`).
    pub name: String,
    /// Every numeric column on the row, including undocumented ones.
    pub columns: Vec<f32>,
    /// Documented columns mapped onto the engine's handling configuration.
    pub config: HandlingConfig,
}

/// All vehicle entries from one `handling.dat` text.
#[derive(Debug, Clone, Default)]
pub struct HandlingData {
    /// Keyed by ASCII-uppercase model name; values keep the original casing.
    entries: HashMap<String, HandlingEntry>,
}

impl HandlingData {
    /// Parses a complete `handling.dat` document.
    ///
    /// See the [module documentation](self) for the recognised syntax and
    /// the documented column subset.
    pub fn parse(text: &str) -> Result<HandlingData, HandlingDataError> {
        let mut entries = HashMap::new();

        for (index, raw_line) in text.lines().enumerate() {
            let line_number = index + 1;
            // A UTF-8 BOM is not whitespace, so it would otherwise stick to
            // the first token of the line it starts: that model would be
            // unfindable under its real name (or a BOM-named phantom entry
            // would appear before a comment). It is stripped on every line,
            // not only the first, because concatenated or re-encoded files
            // can carry one mid-file.
            let line = raw_line
                .split('!')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_start_matches('\u{feff}')
                .trim();

            if line.is_empty() || line.starts_with(';') {
                continue;
            }

            let mut tokens = line.split_whitespace();
            let Some(name) = tokens.next() else {
                continue;
            };

            let mut columns = Vec::new();
            for (column, token) in tokens.enumerate() {
                let value =
                    token
                        .parse::<f32>()
                        .map_err(|_| HandlingDataError::MalformedNumber {
                            line: line_number,
                            column,
                            value: token.to_string(),
                        })?;

                if !value.is_finite() {
                    return Err(HandlingDataError::NonFiniteNumber {
                        line: line_number,
                        column,
                        value: token.to_string(),
                    });
                }

                columns.push(value);
            }

            let config = to_config(&columns);
            let entry = HandlingEntry {
                name: name.to_string(),
                columns,
                config,
            };
            entries.insert(name.to_ascii_uppercase(), entry);
        }

        Ok(HandlingData { entries })
    }

    /// Looks up a vehicle by model name, ignoring ASCII case.
    pub fn get(&self, model: &str) -> Option<&HandlingEntry> {
        self.entries.get(&model.to_ascii_uppercase())
    }

    /// Iterates over all entries in unspecified order.
    pub fn iter(&self) -> impl Iterator<Item = &HandlingEntry> {
        self.entries.values()
    }

    /// Number of distinct vehicle entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the document contained no vehicle entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Maps the documented columns onto [`HandlingConfig`], clamping each value to
/// a safe range.
///
/// Missing or non-finite columns leave the corresponding default in place.
/// See the [module documentation](self) for the column table and the
/// unit conversions used for brake force and steering lock.
pub fn to_config(columns: &[f32]) -> HandlingConfig {
    let mut config = HandlingConfig::default();

    if let Some(mass) = finite(columns, COL_MASS) {
        config.mass = mass.clamp(MASS_MIN, MASS_MAX);
    }

    if let Some(drive_bias) = finite(columns, COL_DRIVE_BIAS) {
        let bias = drive_bias.clamp(0.0, 1.0);
        config.drive_bias_front = bias;
        config.drivetrain = if bias <= 0.0 {
            DrivetrainType::RearWheelDrive
        } else if bias >= 1.0 {
            DrivetrainType::FrontWheelDrive
        } else {
            DrivetrainType::AllWheelDrive
        };
    }

    if let Some(gears) = finite(columns, COL_GEAR_COUNT) {
        config.gear_count = (gears.round() as usize).clamp(MIN_GEARS, MAX_GEARS);
    }

    if let Some(brake) = finite(columns, COL_BRAKE_FORCE) {
        config.brake_force = (brake * BRAKE_FORCE_PER_UNIT).clamp(BRAKE_FORCE_MIN, BRAKE_FORCE_MAX);
    }

    if let Some(lock_degrees) = finite(columns, COL_STEERING_LOCK) {
        config.steering_lock = lock_degrees
            .to_radians()
            .clamp(STEERING_LOCK_MIN, STEERING_LOCK_MAX);
    }

    if let Some(traction) = finite(columns, COL_TRACTION_MAX) {
        let grip = traction.clamp(TIRE_GRIP_MIN, TIRE_GRIP_MAX);
        config.tire_grip_lateral = grip;
        config.tire_grip_longitudinal = grip;
    }

    config
}

/// Returns a column only when it exists and is finite.
fn finite(columns: &[f32], index: usize) -> Option<f32> {
    columns
        .get(index)
        .copied()
        .filter(|value| value.is_finite())
}

/// Errors produced while parsing `handling.dat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlingDataError {
    /// A numeric token was not a valid `f32`.
    MalformedNumber {
        /// 1-based line number.
        line: usize,
        /// 0-based numeric column index (the model name is not counted).
        column: usize,
        /// The offending token.
        value: String,
    },
    /// A numeric token parsed as `NaN` or infinity.
    NonFiniteNumber {
        /// 1-based line number.
        line: usize,
        /// 0-based numeric column index (the model name is not counted).
        column: usize,
        /// The offending token.
        value: String,
    },
}

impl fmt::Display for HandlingDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandlingDataError::MalformedNumber {
                line,
                column,
                value,
            } => write!(
                f,
                "handling.dat line {line}: column {column} is not a number: {value:?}"
            ),
            HandlingDataError::NonFiniteNumber {
                line,
                column,
                value,
            } => write!(
                f,
                "handling.dat line {line}: column {column} is not finite: {value:?}"
            ),
        }
    }
}

impl std::error::Error for HandlingDataError {}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
! Synthetic handling.dat used by the unit tests.
; A legacy header comment style is also skipped.

ADDER  1000.0 1.0  85 0.0 0.0 -0.1 0.0 5 0.5 1.0 150.0 1.0 0.35 1.0 35.0 1.8 1.5 1.4 0.1 0.5
suv    2100.0 1.2  80 0.0 0.0  0.1 1.0 6 0.6 1.2 160.0 0.8 0.50 1.2 30.0 1.4 1.2 1.1 0.1 0.5
"#;

    fn sample() -> HandlingData {
        HandlingData::parse(SAMPLE).expect("sample handling.dat should parse")
    }

    #[test]
    fn parses_two_vehicles_and_skips_comments() {
        let data = sample();
        assert_eq!(data.len(), 2);
        assert!(!data.is_empty());
        assert!(data.get("ADDER").is_some());
        assert!(data.get("SUV").is_some());
    }

    #[test]
    fn maps_documented_columns_to_config() {
        let data = sample();

        let adder = data.get("ADDER").unwrap();
        assert_eq!(adder.config.mass, 1000.0);
        assert_eq!(adder.config.brake_force, 8500.0);
        assert!((adder.config.steering_lock - 35.0_f32.to_radians()).abs() < 1e-6);
        assert_eq!(adder.config.tire_grip_lateral, 1.8);
        assert_eq!(adder.config.tire_grip_longitudinal, 1.8);
        assert_eq!(adder.config.gear_count, 5);
        assert_eq!(adder.config.drive_bias_front, 0.0);
        assert_eq!(adder.config.drivetrain, DrivetrainType::RearWheelDrive);

        let suv = data.get("SUV").unwrap();
        assert_eq!(suv.config.mass, 2100.0);
        assert!((suv.config.brake_force - 0.8 * 8500.0).abs() < 1e-3);
        assert!((suv.config.steering_lock - 30.0_f32.to_radians()).abs() < 1e-6);
        assert_eq!(suv.config.tire_grip_lateral, 1.4);
        assert_eq!(suv.config.gear_count, 6);
        assert_eq!(suv.config.drive_bias_front, 1.0);
        assert_eq!(suv.config.drivetrain, DrivetrainType::FrontWheelDrive);
    }

    #[test]
    fn classic_rows_leave_chassis_geometry_at_its_default() {
        // The RAGE text layout has no wheelbase/track/radius columns; even a
        // long row must not be reinterpreted as geometry.
        let data = HandlingData::parse(
            "SUV 2100.0 1.2 80 0.0 0.0 0.1 1.0 6 0.6 1.2 160.0 0.8 0.50 1.2 30.0 1.4 1.2 1.1 0.1 0.5\n",
        )
        .unwrap();
        assert_eq!(
            data.get("SUV").unwrap().config.chassis,
            crate::handling::ChassisGeometry::default()
        );
    }

    #[test]
    fn lookup_is_case_insensitive() {
        let data = sample();
        for query in ["ADDER", "Adder", "adder", "aDdEr"] {
            let entry = data
                .get(query)
                .unwrap_or_else(|| panic!("{query} should resolve"));
            assert_eq!(entry.name, "ADDER");
        }
        assert!(data.get("Suv").is_some());
        assert!(data.get("not_a_vehicle").is_none());
    }

    #[test]
    fn keeps_raw_columns() {
        let data = sample();
        let adder = data.get("ADDER").unwrap();
        assert_eq!(adder.columns.len(), 20);
        assert_eq!(adder.columns[COL_MASS], 1000.0);
        assert_eq!(adder.columns[COL_DRIVE_BIAS], 0.0);
        assert_eq!(adder.columns[COL_GEAR_COUNT], 5.0);
        assert_eq!(adder.columns[COL_BRAKE_FORCE], 1.0);
        assert_eq!(adder.columns[COL_STEERING_LOCK], 35.0);
        assert_eq!(adder.columns[COL_TRACTION_MAX], 1.8);
        // Undocumented columns are preserved untouched.
        assert_eq!(adder.columns[2], 85.0);
        assert_eq!(adder.columns[19], 0.5);
    }

    #[test]
    fn malformed_number_reports_line_and_column() {
        let text = "ADDER 1000.0 1.0 85\nSUV 2100.0 oops 80\n";
        let err = HandlingData::parse(text).unwrap_err();
        assert_eq!(
            err,
            HandlingDataError::MalformedNumber {
                line: 2,
                column: 1,
                value: "oops".to_string(),
            }
        );
        let message = err.to_string();
        assert!(message.contains("line 2"), "message was: {message}");
        assert!(message.contains("oops"), "message was: {message}");
    }

    #[test]
    fn non_finite_number_is_rejected() {
        let err = HandlingData::parse("ADDER 1000.0 NaN\n").unwrap_err();
        assert_eq!(
            err,
            HandlingDataError::NonFiniteNumber {
                line: 1,
                column: 1,
                value: "NaN".to_string(),
            }
        );
    }

    #[test]
    fn clamps_out_of_range_values() {
        // Indexed 0..=15 so every documented column is out of range.
        let columns = [
            5.0,    // 0: mass below minimum
            0.0,    // 1
            0.0,    // 2
            0.0,    // 3
            0.0,    // 4
            0.0,    // 5
            2.0,    // 6: drive bias above maximum
            0.0,    // 7: gear count below minimum
            0.0,    // 8
            0.0,    // 9
            0.0,    // 10
            1.0e6,  // 11: brake force above maximum
            0.0,    // 12
            0.0,    // 13
            1000.0, // 14: steering lock above maximum
            50.0,   // 15: traction above maximum
        ];
        let config = to_config(&columns);

        assert_eq!(config.mass, MASS_MIN);
        assert_eq!(config.drive_bias_front, 1.0);
        assert_eq!(config.drivetrain, DrivetrainType::FrontWheelDrive);
        assert_eq!(config.gear_count, MIN_GEARS);
        assert_eq!(config.brake_force, BRAKE_FORCE_MAX);
        assert_eq!(config.steering_lock, STEERING_LOCK_MAX);
        assert_eq!(config.tire_grip_lateral, TIRE_GRIP_MAX);
        assert_eq!(config.tire_grip_longitudinal, TIRE_GRIP_MAX);
    }

    #[test]
    fn short_rows_keep_defaults() {
        let config = to_config(&[1200.0]);
        assert_eq!(config.mass, 1200.0);
        assert_eq!(config.brake_force, HandlingConfig::default().brake_force);
        assert_eq!(
            config.steering_lock,
            HandlingConfig::default().steering_lock
        );
        assert_eq!(config.drivetrain, HandlingConfig::default().drivetrain);
    }

    #[test]
    fn duplicate_model_last_row_wins() {
        let data = HandlingData::parse("ADDER 1000.0\nadder 1200.0\n").unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(data.get("Adder").unwrap().config.mass, 1200.0);
        assert_eq!(data.get("Adder").unwrap().name, "adder");
    }

    #[test]
    fn inline_comment_is_ignored() {
        let data = HandlingData::parse("ADDER 1000.0 ! trailing comment\n").unwrap();
        let adder = data.get("adder").unwrap();
        assert_eq!(adder.columns, vec![1000.0]);
    }

    #[test]
    fn empty_document_is_valid_and_empty() {
        let data = HandlingData::parse("! only comments\n\n; header\n").unwrap();
        assert!(data.is_empty());
        assert_eq!(data.iter().count(), 0);
    }

    /// Every `HandlingConfig` the parser can produce must stay finite and
    /// inside the clamps the vehicle simulation relies on.
    fn assert_config_invariants(config: &HandlingConfig) {
        let scalars = [
            ("mass", config.mass),
            ("drag_coefficient", config.drag_coefficient),
            ("downforce_mult", config.downforce_mult),
            ("drive_bias_front", config.drive_bias_front),
            ("final_drive_ratio", config.final_drive_ratio),
            ("drive_force", config.drive_force),
            ("brake_force", config.brake_force),
            ("handbrake_force", config.handbrake_force),
            ("steering_lock", config.steering_lock),
            ("suspension_stiffness", config.suspension_stiffness),
            ("suspension_comp_damping", config.suspension_comp_damping),
            ("suspension_rebound_damping", config.suspension_rebound_damping),
            ("suspension_travel", config.suspension_travel),
            ("suspension_rest_length", config.suspension_rest_length),
            ("anti_roll_bar_stiffness", config.anti_roll_bar_stiffness),
            ("tire_grip_lateral", config.tire_grip_lateral),
            ("tire_grip_longitudinal", config.tire_grip_longitudinal),
        ];
        for (name, value) in scalars {
            assert!(value.is_finite(), "{name} is not finite: {value}");
        }
        for (index, ratio) in config.gear_ratios.iter().enumerate() {
            assert!(ratio.is_finite(), "gear_ratios[{index}] is not finite: {ratio}");
        }

        assert!(config.mass > 0.0, "mass must be positive: {}", config.mass);
        assert!((100.0..=20_000.0).contains(&config.mass), "mass {}", config.mass);
        assert!(
            (0.0..=1.0).contains(&config.drive_bias_front),
            "bias {}",
            config.drive_bias_front
        );
        assert!((1..=6).contains(&config.gear_count), "gears {}", config.gear_count);
        assert!(
            (500.0..=30_000.0).contains(&config.brake_force),
            "brake {}",
            config.brake_force
        );
        assert!(
            (0.05..=1.2).contains(&config.steering_lock),
            "steering {}",
            config.steering_lock
        );
        assert!(
            (0.2..=2.5).contains(&config.tire_grip_lateral),
            "lateral grip {}",
            config.tire_grip_lateral
        );
        assert!(
            (0.2..=2.5).contains(&config.tire_grip_longitudinal),
            "longitudinal grip {}",
            config.tire_grip_longitudinal
        );

        // The classic table has no chassis geometry columns: the parser must
        // leave the historical chassis untouched (sanitisation happens in the
        // vehicle simulation, not here).
        assert_eq!(
            config.chassis,
            crate::handling::ChassisGeometry::default(),
            "the parser must not invent chassis geometry"
        );

        let drivetrain_matches = match config.drivetrain {
            DrivetrainType::RearWheelDrive => config.drive_bias_front == 0.0,
            DrivetrainType::FrontWheelDrive => config.drive_bias_front == 1.0,
            DrivetrainType::AllWheelDrive => {
                config.drive_bias_front > 0.0 && config.drive_bias_front < 1.0
            }
        };
        assert!(
            drivetrain_matches,
            "drivetrain {:?} with bias {}",
            config.drivetrain, config.drive_bias_front
        );
    }

    /// Small deterministic LCG so hostile-input tests are reproducible
    /// without a dev-dependency.
    struct Lcg(u64);

    impl Lcg {
        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn next_f32(&mut self) -> f32 {
            // Raw bit patterns reach NaN, infinities, subnormals and huge values.
            f32::from_bits(self.next_u32())
        }
    }

    #[test]
    fn bom_prefixed_first_model_is_still_found() {
        let data = HandlingData::parse("\u{feff}ADDER 1000.0 1.0\n").unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(data.get("ADDER").unwrap().name, "ADDER");
        assert_eq!(data.get("adder").unwrap().config.mass, 1000.0);
    }

    #[test]
    fn bom_before_a_comment_does_not_create_a_phantom_entry() {
        let data = HandlingData::parse("\u{feff}! header\nADDER 1000.0\n").unwrap();
        assert_eq!(data.len(), 1);
        assert!(data.get("ADDER").is_some());
        assert!(data.iter().all(|entry| entry.name == "ADDER"));
    }

    #[test]
    fn bom_at_the_start_of_a_later_line_is_stripped_too() {
        // Concatenated or re-encoded files can carry a BOM on any line, not
        // only the first: it must not become part of that line's model name.
        let data = HandlingData::parse("ADDER 1000.0\n\u{feff}SUV 2100.0\n").unwrap();
        assert_eq!(data.len(), 2);
        assert_eq!(data.get("SUV").unwrap().name, "SUV");
        assert_eq!(data.get("suv").unwrap().config.mass, 2100.0);
        assert!(data.iter().all(|entry| !entry.name.contains('\u{feff}')));

        // The same applies when the BOM precedes a comment: no phantom entry.
        let data = HandlingData::parse("ADDER 1000.0\n\u{feff}! note\n").unwrap();
        assert_eq!(data.len(), 1);
        assert!(data.get("ADDER").is_some());
    }

    #[test]
    fn every_non_finite_spelling_is_rejected() {
        for token in [
            "NaN", "nan", "NAN", "-NaN", "inf", "INF", "+inf", "-inf", "Infinity",
            "-Infinity", "1e39", "-1e39", "3.5e38",
        ] {
            let text = format!("ADDER 1000.0 {token}\n");
            let err = HandlingData::parse(&text).unwrap_err();
            assert!(
                matches!(err, HandlingDataError::NonFiniteNumber { line: 1, column: 1, .. }),
                "{token} produced {err:?}"
            );
        }
    }

    #[test]
    fn extreme_values_at_every_documented_column_keep_config_invariants() {
        const NASTY: &[f32] = &[
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            f32::MIN,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            f32::EPSILON,
            0.0,
            -0.0,
            1.0,
            -1.0,
            1.0e30,
            -1.0e30,
        ];
        let documented = [
            COL_MASS,
            COL_DRIVE_BIAS,
            COL_GEAR_COUNT,
            COL_BRAKE_FORCE,
            COL_STEERING_LOCK,
            COL_TRACTION_MAX,
        ];
        for column in documented {
            for value in NASTY {
                let mut columns = vec![1.0f32; 16];
                columns[column] = *value;
                assert_config_invariants(&to_config(&columns));
            }
        }
    }

    #[test]
    fn overflowing_derived_values_clamp_instead_of_going_infinite() {
        let mut columns = [1.0f32; 16];
        columns[COL_BRAKE_FORCE] = f32::MAX; // MAX * 8500 overflows before the clamp.
        columns[COL_STEERING_LOCK] = f32::MAX; // MAX.to_radians() overflows too.
        columns[COL_GEAR_COUNT] = f32::MAX; // Saturating float-to-int cast.
        let config = to_config(&columns);
        assert_eq!(config.brake_force, BRAKE_FORCE_MAX);
        assert_eq!(config.steering_lock, STEERING_LOCK_MAX);
        assert_eq!(config.gear_count, MAX_GEARS);
        assert_config_invariants(&config);

        columns[COL_BRAKE_FORCE] = f32::MIN;
        columns[COL_STEERING_LOCK] = f32::MIN;
        columns[COL_GEAR_COUNT] = f32::MIN;
        let config = to_config(&columns);
        assert_eq!(config.brake_force, BRAKE_FORCE_MIN);
        assert_eq!(config.steering_lock, STEERING_LOCK_MIN);
        assert_eq!(config.gear_count, MIN_GEARS);
        assert_config_invariants(&config);
    }

    #[test]
    fn arbitrary_f32_columns_keep_config_invariants() {
        let mut rng = Lcg(0x5eed_1234_9876_abcd);
        for _ in 0..4_000 {
            let len = (rng.next_u32() % 40) as usize;
            let columns: Vec<f32> = (0..len).map(|_| rng.next_f32()).collect();
            assert_config_invariants(&to_config(&columns));
        }
    }

    #[test]
    fn arbitrary_text_never_panics_and_parsed_entries_are_sane() {
        const TOKENS: &[&str] = &[
            "ADDER", "adder", "SUV", "1000.0", "-0.0", "NaN", "inf", "-inf", "1e39", "oops",
            "!", ";", "\t", "\r", "1", "6", "35.0", "1.8", "1e-45",
        ];
        let mut rng = Lcg(0xdead_beef_cafe_f00d);
        for _ in 0..1_000 {
            let mut text = String::new();
            if rng.next_u32().is_multiple_of(8) {
                text.push('\u{feff}');
            }
            for _ in 0..(rng.next_u32() % 12) {
                for _ in 0..(rng.next_u32() % 8) {
                    text.push_str(TOKENS[(rng.next_u32() as usize) % TOKENS.len()]);
                    text.push(if rng.next_u32().is_multiple_of(2) { ' ' } else { '\t' });
                }
                text.push_str(if rng.next_u32().is_multiple_of(2) { "\n" } else { "\r\n" });
            }
            match HandlingData::parse(&text) {
                Ok(data) => {
                    for entry in data.iter() {
                        assert!(
                            entry.columns.iter().all(|column| column.is_finite()),
                            "non-finite column in {:?}",
                            entry.name
                        );
                        assert_config_invariants(&entry.config);
                    }
                }
                Err(error) => {
                    // The error must stay printable, never panic.
                    assert!(!error.to_string().is_empty());
                }
            }
        }
    }

    #[test]
    fn many_lines_parse_without_panic_and_deduplicate() {
        let mut text = String::new();
        for index in 0..10_000 {
            text.push_str(&format!("MODEL{index} 1000.0 1.0 85\n"));
        }
        for _ in 0..10_000 {
            text.push_str("MODEL0 1200.0\n");
        }
        let data = HandlingData::parse(&text).unwrap();
        assert_eq!(data.len(), 10_000);
        assert_eq!(data.get("MODEL0").unwrap().config.mass, 1200.0);
    }

    #[test]
    fn rows_with_zero_or_extra_columns_are_kept_with_sane_configs() {
        let data = HandlingData::parse(
            "EMPTY_ROW\nONE 1000.0\n\
             MANY 1000.0 1.0 85 0.0 0.0 -0.1 0.0 5 0.5 1.0 150.0 1.0 0.35 1.0 35.0 1.8 2.0 3.0 4.0 5.0 6.0\n",
        )
        .unwrap();

        let empty = data.get("EMPTY_ROW").unwrap();
        assert!(empty.columns.is_empty());
        assert_eq!(empty.config.mass, HandlingConfig::default().mass);
        assert_config_invariants(&empty.config);

        let one = data.get("ONE").unwrap();
        assert_eq!(one.columns, vec![1000.0]);
        assert_eq!(one.config.mass, 1000.0);
        assert_eq!(one.config.brake_force, HandlingConfig::default().brake_force);

        let many = data.get("MANY").unwrap();
        assert_eq!(many.columns.len(), 21);
        assert_eq!(many.columns[16], 2.0);
        assert_eq!(many.columns[20], 6.0);
        assert_config_invariants(&many.config);
    }

    #[test]
    fn duplicate_rows_are_last_wins_even_when_the_later_row_is_short() {
        let data = HandlingData::parse(
            "ADDER 1000.0 1.0 85 0.0 0.0 -0.1 0.0 5 0.5 1.0 150.0 1.0 0.35 1.0 35.0 1.8\nadder 1200.0\n",
        )
        .unwrap();
        assert_eq!(data.len(), 1);
        let entry = data.get("Adder").unwrap();
        assert_eq!(entry.name, "adder");
        assert_eq!(entry.config.mass, 1200.0);
        assert_eq!(entry.config.gear_count, HandlingConfig::default().gear_count);
        assert_config_invariants(&entry.config);
    }

    #[test]
    fn crlf_and_mixed_line_endings_parse() {
        let data =
            HandlingData::parse("ADDER 1000.0\r\nSUV 2100.0 1.0\r\nlast 900.0\n").unwrap();
        assert_eq!(data.len(), 3);
        assert_eq!(data.get("ADDER").unwrap().columns, vec![1000.0]);
        assert_eq!(data.get("SUV").unwrap().columns, vec![2100.0, 1.0]);
        assert_eq!(data.get("LAST").unwrap().columns, vec![900.0]);
    }

    #[test]
    fn non_utf8_input_is_a_caller_boundary_not_silent_garbage() {
        // `parse` takes `&str`, so non-UTF-8 bytes cannot reach it directly.
        let mut bytes = b"ADDER 1000.0 ".to_vec();
        bytes.push(0xff);
        bytes.push(b'\n');
        assert!(std::str::from_utf8(&bytes).is_err());

        // A caller that decodes lossily gets a normal, reported error instead
        // of a bogus numeric column.
        let lossy = String::from_utf8_lossy(&bytes);
        let err = HandlingData::parse(&lossy).unwrap_err();
        assert!(
            matches!(err, HandlingDataError::MalformedNumber { line: 1, column: 1, .. }),
            "unexpected error: {err:?}"
        );
    }
}
