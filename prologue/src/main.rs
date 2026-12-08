//! `ferge-prologue` — Ludendorff 2004.
//!
//! Parses the command line, then hands off to the app shell.
//!
//! ```text
//! ferge-prologue [--width N] [--height N] [--assets DIR] [--frames N]
//!                [--smoke] [--screenshot PATH] [--no-audio] [--splash] [--help]
//! ```

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(windows)]
use ferge_prologue::app::{self, Options};

#[cfg(windows)]
fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(Some(o)) => o,
        Ok(None) => {
            print_help();
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n");
            print_help();
            return ExitCode::from(2);
        }
    };

    println!("Ferge - Prologue {} (Ludendorff 2004)", ferge_prologue::VERSION);
    println!("Controls: WASD move | mouse look | RMB aim | LMB fire | E interact/enter |");
    println!("          F enter/exit vehicle | R reload (and retry on the fail screen) |");
    println!("          Shift sprint | Space jump / handbrake | Esc pause menu");

    ExitCode::from(app::run(opts) as u8)
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("ferge-prologue currently targets Windows (Win32 + WGL).");
    ExitCode::from(3)
}

#[cfg(windows)]
fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut opts = Options::default();
    let mut it = args.peekable();

    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => return Ok(None),
            "--width" => opts.width = next_u32(&mut it, "--width")?,
            "--height" => opts.height = next_u32(&mut it, "--height")?,
            "--frames" => opts.frames = Some(next_u64(&mut it, "--frames")? as u64),
            "--assets" => {
                let v = it.next().ok_or("--assets needs a directory")?;
                opts.assets = Some(PathBuf::from(v));
            }
            "--screenshot" => {
                let v = it.next().ok_or("--screenshot needs a path")?;
                opts.screenshot = Some(PathBuf::from(v));
            }
            "--shot-every" => opts.shot_every = Some(next_u64(&mut it, "--shot-every")?),
            "--shot-prefix" => {
                let v = it.next().ok_or("--shot-prefix needs a path")?;
                opts.shot_prefix = Some(PathBuf::from(v));
            }
            "--smoke" => opts.smoke = true,
            "--gpu-deferred" => opts.gpu_deferred = true,
            "--forward" => opts.gpu_deferred = false,
            "--gpu-skinning" => opts.gpu_skinning = true,
            "--no-audio" | "--mute" => opts.no_audio = true,
            "--splash" => opts.splash = true,
            other => {
                if let Some(v) = other.strip_prefix("--frames=") {
                    opts.frames = Some(v.parse().map_err(|_| format!("bad --frames={v}"))?);
                } else if let Some(v) = other.strip_prefix("--width=") {
                    opts.width = v.parse().map_err(|_| format!("bad --width={v}"))?;
                } else if let Some(v) = other.strip_prefix("--height=") {
                    opts.height = v.parse().map_err(|_| format!("bad --height={v}"))?;
                } else if let Some(v) = other.strip_prefix("--assets=") {
                    opts.assets = Some(PathBuf::from(v));
                } else if let Some(v) = other.strip_prefix("--screenshot=") {
                    opts.screenshot = Some(PathBuf::from(v));
                } else if let Some(v) = other.strip_prefix("--shot-every=") {
                    opts.shot_every = Some(v.parse().map_err(|_| format!("bad --shot-every={v}"))?);
                } else if let Some(v) = other.strip_prefix("--shot-prefix=") {
                    opts.shot_prefix = Some(PathBuf::from(v));
                } else {
                    return Err(format!("unknown argument `{other}`"));
                }
            }
        }
    }

    Ok(Some(opts))
}

#[cfg(windows)]
fn next_u32(it: &mut std::iter::Peekable<impl Iterator<Item = String>>, flag: &str) -> Result<u32, String> {
    let v = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
    v.parse().map_err(|_| format!("bad value for {flag}: {v}"))
}

#[cfg(windows)]
fn next_u64(it: &mut std::iter::Peekable<impl Iterator<Item = String>>, flag: &str) -> Result<u64, String> {
    let v = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
    v.parse().map_err(|_| format!("bad value for {flag}: {v}"))
}

#[cfg(windows)]
fn print_help() {
    println!(
        "ferge-prologue - Prologue: Ludendorff 2004

USAGE:
    ferge-prologue [OPTIONS]

OPTIONS:
    --width N            Window width  (default 1280)
    --height N           Window height (default 720)
    --assets DIR         Asset root    (default prologue/assets)
    --frames N           Run exactly N fixed 60 Hz frames, then exit
    --smoke              Play the scripted mission and validate the result
    --screenshot PATH    Write a BMP of the final frame
    --shot-every N       Capture a frame every N frames (needs --shot-prefix)
    --shot-prefix PATH   Base path for periodic captures (PATH_00000.bmp)
    --gpu-deferred       Render the opaque scene through the GPU deferred path (default)
    --forward            Use the forward PBR renderer instead
    --gpu-skinning       Skin characters in the G-buffer shader (needs --gpu-deferred)
    --no-audio           Start muted
    --splash             Show the title card before the mission
    -h, --help           Show this help

EXAMPLES:
    ferge-prologue --frames 120
    ferge-prologue --smoke --frames 3600 --screenshot prologue\\smoke.bmp
    ferge-prologue --assets prologue\\assets --width 1600 --height 900"
    );
}
