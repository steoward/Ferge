//! End-to-end render check: runs the real binary with the scripted input and
//! inspects the screenshot it writes.
//!
//! This needs a GPU and a desktop session (Win32 + WGL), so it is `#[ignore]`d
//! by default. Run it explicitly:
//!
//! ```text
//! cargo test -p ferge-prologue --test smoke_render -- --ignored --nocapture
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use ferge_prologue::mission::Stage;
use ferge_prologue::smoke::SmokeReport;

fn temp_shot(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ferge_prologue_{name}.bmp"))
}

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ferge-prologue"))
}

/// Parses a 24/32-bit uncompressed BMP and returns `(width, height, pixels)`.
fn read_bmp(path: &Path) -> (u32, u32, Vec<(u8, u8, u8)>) {
    let data = std::fs::read(path).expect("screenshot missing");
    assert_eq!(&data[0..2], b"BM", "not a BMP file");

    let offset = u32::from_le_bytes(data[10..14].try_into().unwrap()) as usize;
    let width = i32::from_le_bytes(data[18..22].try_into().unwrap()) as u32;
    let height = i32::from_le_bytes(data[22..26].try_into().unwrap()).unsigned_abs();
    let bpp = u16::from_le_bytes(data[28..30].try_into().unwrap()) as usize;
    assert!(bpp == 24 || bpp == 32, "unexpected BMP depth {bpp}");

    let stride = (width as usize * bpp / 8).div_ceil(4) * 4;
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let i = offset + y * stride + x * bpp / 8;
            pixels.push((data[i + 2], data[i + 1], data[i]));
        }
    }
    (width, height, pixels)
}

#[test]
#[ignore = "requires a GPU and a desktop session"]
fn the_game_renders_a_frame_with_geometry_in_it() {
    let shot = temp_shot("render");
    let _ = std::fs::remove_file(&shot);

    // No `--smoke` here: that mode validates a complete run and exits non-zero
    // when the frame budget cuts the mission short, which is not what this test
    // is checking.
    let output = Command::new(bin())
        .args([
            "--frames",
            "240",
            "--screenshot",
            shot.to_str().unwrap(),
            "--no-audio",
        ])
        .output()
        .expect("failed to launch the prologue binary");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    println!("{stdout}");
    eprintln!("{stderr}");
    assert!(
        output.status.success(),
        "the binary exited with {:?}",
        output.status.code()
    );
    assert!(
        shot.exists(),
        "no screenshot was written to {}",
        shot.display()
    );

    let (w, h, pixels) = read_bmp(&shot);
    assert_eq!((w, h), (1280, 720), "unexpected screenshot size");

    // The M1 acceptance bar: more than 8% of the frame is not the dominant
    // colour, and at least 6 distinct colours appear.
    let mut counts: std::collections::HashMap<(u8, u8, u8), usize> =
        std::collections::HashMap::new();
    for p in pixels.iter().step_by(7) {
        *counts.entry(*p).or_default() += 1;
    }
    let sampled = counts.values().sum::<usize>();
    let dominant = counts.values().copied().max().unwrap_or(0);
    let non_background = 1.0 - dominant as f32 / sampled as f32;
    let distinct = counts.len();

    println!(
        "screenshot: {}x{}, {:.1}% non-background, {} distinct colours",
        w,
        h,
        non_background * 100.0,
        distinct
    );
    assert!(
        non_background > 0.08,
        "only {:.1}% of the frame is geometry",
        non_background * 100.0
    );
    assert!(
        distinct >= 6,
        "the frame has only {distinct} distinct colours"
    );

    let _ = std::fs::remove_file(&shot);
}

#[test]
#[ignore = "requires a GPU and a desktop session"]
fn the_full_mission_passes_in_the_real_binary() {
    let output = Command::new(bin())
        .args(["--smoke", "--frames", "3600", "--no-audio"])
        .output()
        .expect("failed to launch the prologue binary");

    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stdout}");
    assert!(
        output.status.success(),
        "the binary exited with {:?}",
        output.status.code()
    );
    assert!(
        stdout.contains("SMOKE] PASS"),
        "the smoke run did not pass"
    );

    // The log must show every stage in order.
    let stages: Vec<Stage> = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("[MISSION] stage -> "))
        .filter_map(|name| match name.split_whitespace().next()? {
            "ColdOpen" => Some(Stage::ColdOpen),
            "FollowTrevor" => Some(Stage::FollowTrevor),
            "HostageControl" => Some(Stage::HostageControl),
            "PlantC4" => Some(Stage::PlantC4),
            "BlowVault" => Some(Stage::BlowVault),
            "CollectCash" => Some(Stage::CollectCash),
            "PoliceArrival" => Some(Stage::PoliceArrival),
            "StreetShootout" => Some(Stage::StreetShootout),
            "Getaway" => Some(Stage::Getaway),
            "TrainCrossing" => Some(Stage::TrainCrossing),
            "Passed" => Some(Stage::Passed),
            _ => None,
        })
        .collect();

    let mut it = stages.iter();
    for expected in SmokeReport::EXPECTED {
        assert!(
            it.any(|s| *s == expected),
            "stage {expected:?} missing from the log: {stages:?}"
        );
    }
}
