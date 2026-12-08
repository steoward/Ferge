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
//! # Parsing policy
//!
//! - A `!` starts a comment that runs to the end of the line. Lines whose
//!   first non-whitespace character is `;` are also skipped, because some
//!   releases use `;` for header comments.
//! - Blank lines are ignored.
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
            let line = raw_line.split('!').next().unwrap_or_default().trim();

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
}
