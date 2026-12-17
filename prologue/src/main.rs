//! `ferge-prologue` — Ludendorff 2004.
//!
//! Parses the command line, then hands off to the app shell.
//!
//! ```text
//! ferge-prologue [--width N] [--height N] [--assets DIR] [--frames N]
//!                [--smoke] [--screenshot PATH] [--no-audio] [--splash]
//!                [--netplay host:ADDR|join:ADDR|off] [--help]
//! ```

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(windows)]
use ferge_prologue::app::{self, parse_netplay_setting, Options, SystemFlags, SystemId};

/// Largest accepted window dimension.
///
/// Win32 builds the window rect from `i32` values (`crates/platform/src/window.rs`),
/// so a larger `u32` wraps negative, and the renderer allocates targets of the
/// same size. 16384 is the common GPU render-target limit, so anything above it
/// could not be rendered anyway.
#[cfg(windows)]
const MAX_WINDOW_DIM: u32 = 16_384;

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

    ExitCode::from(run_exit_code(app::run(opts)))
}

/// Maps the app's `i32` result onto a process exit code.
///
/// A plain `as u8` cast truncates: a future code such as `256` would become 0
/// and report success for a failed run. Anything outside `0..=255` is treated
/// as a generic failure instead.
#[cfg(windows)]
fn run_exit_code(code: i32) -> u8 {
    u8::try_from(code).unwrap_or(1)
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("ferge-prologue currently targets Windows (Win32 + WGL).");
    ExitCode::from(3)
}

/// Parses the command line.
///
/// # Grammar
///
/// ```text
/// cmdline      := option*
/// option       := flag
///               | value_option SP value
///               | value_option "=" value
/// flag         := "--help" | "-h" | "--smoke" | "--gpu-deferred" | "--forward"
///               | "--gpu-skinning" | "--no-audio" | "--mute" | "--splash"
/// value_option := "--width" | "--height" | "--frames" | "--assets"
///               | "--screenshot" | "--shot-every" | "--shot-prefix"
///               | "--netplay" | "--systems" | "--without"
/// ```
///
/// - `--netplay` takes `host:ADDR`, `join:ADDR` (`ADDR` is `IP:port`) or `off`,
///   parsed by [`parse_netplay_setting`]. When it is absent the
///   `FERGE_NETPLAY` environment variable is the fallback; an explicit
///   `--netplay off` still wins over it.
/// - `--systems` and `--without` take a comma-separated module list
///   (`stream,ambient,navigator,actors,wanted,mission,audio,hud,render,netplay`).
///   All modules are on by default; `--without` turns some off and `--systems`
///   runs only the listed ones. They apply left to right like every value
///   option, and `--no-audio` still only mutes instead of disabling the audio
///   module.
/// - The space form takes the next argument as the value. It must be present,
///   non-empty, and must not start with `-`: a following flag
///   (`--assets --smoke`) or a negative number (`--frames -1`) is a usage
///   error, never a value.
/// - The inline form (`--flag=value`) takes everything after the first `=`
///   verbatim, so `--assets=-h` is the only way to pass a path that begins
///   with a dash. An empty value (`--assets=`) is still a usage error.
/// - Numeric values must parse as unsigned integers (`u32`/`u64`) and, for
///   `--width`/`--height`, stay within [`MAX_WINDOW_DIM`]. `--width 0` and
///   `--height 0` mean "use the app default", not an invalid size. (Rust's
///   integer parser also accepts a leading `+`, so `--frames=+5` is 5.)
/// - Options apply left to right; a repeated value option keeps the last
///   occurrence. `--help`/`-h` stops parsing and returns `Ok(None)`.
/// - Anything that is not one of the forms above is a usage error.
#[cfg(windows)]
fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut opts = Options::default();
    let mut it = args.peekable();

    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => return Ok(None),
            "--width" => opts.width = next_dimension(&mut it, "--width")?,
            "--height" => opts.height = next_dimension(&mut it, "--height")?,
            "--frames" => opts.frames = Some(next_u64(&mut it, "--frames")?),
            "--assets" => opts.assets = Some(PathBuf::from(next_value(&mut it, "--assets")?)),
            "--screenshot" => {
                opts.screenshot = Some(PathBuf::from(next_value(&mut it, "--screenshot")?));
            }
            "--shot-every" => opts.shot_every = Some(next_u64(&mut it, "--shot-every")?),
            "--shot-prefix" => {
                opts.shot_prefix = Some(PathBuf::from(next_value(&mut it, "--shot-prefix")?));
            }
            "--netplay" => set_netplay(&mut opts, &next_value(&mut it, "--netplay")?)?,
            "--systems" => only_systems(&mut opts, &next_value(&mut it, "--systems")?)?,
            "--without" => without_systems(&mut opts, &next_value(&mut it, "--without")?)?,
            "--smoke" => opts.smoke = true,
            "--gpu-deferred" => opts.gpu_deferred = true,
            "--forward" => opts.gpu_deferred = false,
            "--gpu-skinning" => opts.gpu_skinning = true,
            "--no-audio" | "--mute" => opts.no_audio = true,
            "--splash" => opts.splash = true,
            other => {
                if let Some(v) = other.strip_prefix("--frames=") {
                    opts.frames = Some(parse_u64("--frames", v)?);
                } else if let Some(v) = other.strip_prefix("--width=") {
                    opts.width = parse_dimension("--width", v)?;
                } else if let Some(v) = other.strip_prefix("--height=") {
                    opts.height = parse_dimension("--height", v)?;
                } else if let Some(v) = other.strip_prefix("--assets=") {
                    opts.assets = Some(inline_path("--assets", v)?);
                } else if let Some(v) = other.strip_prefix("--screenshot=") {
                    opts.screenshot = Some(inline_path("--screenshot", v)?);
                } else if let Some(v) = other.strip_prefix("--shot-every=") {
                    opts.shot_every = Some(parse_u64("--shot-every", v)?);
                } else if let Some(v) = other.strip_prefix("--shot-prefix=") {
                    opts.shot_prefix = Some(inline_path("--shot-prefix", v)?);
                } else if let Some(v) = other.strip_prefix("--netplay=") {
                    set_netplay(&mut opts, v)?;
                } else if let Some(v) = other.strip_prefix("--systems=") {
                    only_systems(&mut opts, v)?;
                } else if let Some(v) = other.strip_prefix("--without=") {
                    without_systems(&mut opts, v)?;
                } else {
                    return Err(format!("unknown argument `{other}`"));
                }
            }
        }
    }

    Ok(Some(opts))
}

/// The inline form takes the value verbatim, so a literal path beginning with
/// a dash (`--assets=-h`) stays expressible; only an empty path is rejected.
#[cfg(windows)]
fn inline_path(flag: &str, value: &str) -> Result<PathBuf, String> {
    if value.is_empty() {
        return Err(format!("{flag} needs a non-empty value"));
    }
    Ok(PathBuf::from(value))
}

/// Applies one `--netplay` value.
///
/// The flag being present is recorded even for `off`: that is what lets an
/// explicit `off` override an enabled `FERGE_NETPLAY` fallback instead of
/// being indistinguishable from "not given".
#[cfg(windows)]
fn set_netplay(opts: &mut Options, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("--netplay needs a non-empty value".to_string());
    }
    opts.netplay = parse_netplay_setting(value).map_err(|error| format!("--netplay: {error}"))?;
    opts.netplay_explicit = true;
    Ok(())
}

/// Parses a comma-separated module list for `--systems` / `--without`.
///
/// Names are matched case-insensitively by [`SystemId::from_name`]; an empty
/// entry or an unknown name is a usage error that lists the known modules.
#[cfg(windows)]
fn parse_system_list(flag: &str, list: &str) -> Result<Vec<SystemId>, String> {
    let mut systems = Vec::new();
    for name in list.split(',') {
        let name = name.trim();
        let system = SystemId::from_name(name).ok_or_else(|| {
            let known: Vec<&str> = SystemId::ORDER.iter().map(|system| system.name()).collect();
            format!("{flag}: unknown system `{name}` (known: {})", known.join(", "))
        })?;
        systems.push(system);
    }
    Ok(systems)
}

/// Applies `--without NAME[,NAME...]`: turns those modules off, keeps the rest.
#[cfg(windows)]
fn without_systems(opts: &mut Options, list: &str) -> Result<(), String> {
    for system in parse_system_list("--without", list)? {
        opts.systems.set(system, false);
    }
    Ok(())
}

/// Applies `--systems NAME[,NAME...]`: runs only those modules.
#[cfg(windows)]
fn only_systems(opts: &mut Options, list: &str) -> Result<(), String> {
    let systems = parse_system_list("--systems", list)?;
    opts.systems = SystemFlags::none();
    for system in systems {
        opts.systems.set(system, true);
    }
    Ok(())
}

/// Takes the value that follows `flag` (the space form).
///
/// A following flag is not a value: `--assets --smoke` used to set the asset
/// root to `"--smoke"` and silently drop the smoke request. Single-dash
/// values are rejected for the same reason (`--assets -h` would swallow the
/// help flag); the inline form is the escape hatch for literal dash-paths.
#[cfg(windows)]
fn next_value(
    it: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    flag: &str,
) -> Result<String, String> {
    match it.next() {
        Some(v) if v.is_empty() => Err(format!("{flag} needs a non-empty value")),
        Some(v) if !v.starts_with('-') => Ok(v),
        Some(v) => Err(format!(
            "{flag} needs a value (got `{v}`, which starts with `-`)"
        )),
        None => Err(format!("{flag} needs a value")),
    }
}

/// Parses an unsigned integer option value.
#[cfg(windows)]
fn parse_u64(flag: &str, v: &str) -> Result<u64, String> {
    v.parse()
        .map_err(|_| format!("bad value for {flag}: `{v}` (expected an unsigned integer)"))
}

#[cfg(windows)]
fn next_u64(it: &mut std::iter::Peekable<impl Iterator<Item = String>>, flag: &str) -> Result<u64, String> {
    let v = next_value(it, flag)?;
    parse_u64(flag, &v)
}

#[cfg(windows)]
fn parse_dimension(flag: &str, v: &str) -> Result<u32, String> {
    let n: u32 = v
        .parse()
        .map_err(|_| format!("bad value for {flag}: `{v}` (expected an unsigned integer)"))?;
    if n > MAX_WINDOW_DIM {
        return Err(format!("{flag} must be at most {MAX_WINDOW_DIM} (got {n})"));
    }
    Ok(n)
}

#[cfg(windows)]
fn next_dimension(
    it: &mut std::iter::Peekable<impl Iterator<Item = String>>,
    flag: &str,
) -> Result<u32, String> {
    let v = next_value(it, flag)?;
    parse_dimension(flag, &v)
}

#[cfg(windows)]
fn print_help() {
    println!(
        "ferge-prologue - Prologue: Ludendorff 2004

USAGE:
    ferge-prologue [OPTIONS]

OPTIONS:
    --width N            Window width  (default 1280, 0 = default, max 16384)
    --height N           Window height (default 720, 0 = default, max 16384)
    --assets DIR         Asset root    (default prologue/assets)
    --frames N           Run exactly N fixed 60 Hz frames, then exit
    --smoke              Play the scripted mission and validate the result
    --screenshot PATH    Write a BMP of the final frame
    --shot-every N       Capture a frame every N frames (needs --shot-prefix)
    --shot-prefix PATH   Base path for periodic captures (PATH_00000.bmp)
    --netplay SPEC       Two-peer session: host:ADDR, join:ADDR or off
                         (FERGE_NETPLAY is the fallback when the flag is absent)
    --systems LIST       Run only these modules (comma separated; default all):
                         stream,ambient,navigator,actors,wanted,mission,audio,
                         hud,render,netplay
    --without LIST       Turn these modules off, keep the rest
    --gpu-deferred       Render the opaque scene through the GPU deferred path (default)
    --forward            Use the forward PBR renderer instead
    --gpu-skinning       Skin characters in the G-buffer shader (needs --gpu-deferred)
    --no-audio           Start muted
    --splash             Show the title card before the mission
    -h, --help           Show this help

EXAMPLES:
    ferge-prologue --assets=-literal-path
    ferge-prologue --frames 120
    ferge-prologue --smoke --frames 3600 --screenshot prologue\\smoke.bmp
    ferge-prologue --assets prologue\\assets --width 1600 --height 900"
    );
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ferge_prologue::netplay::NetplayMode;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        parse_args(args.iter().map(|arg| (*arg).to_string()))
    }

    fn parsed(args: &[&str]) -> Options {
        parse(args)
            .expect("arguments should parse")
            .expect("not a help invocation")
    }

    #[test]
    fn defaults_match_the_documented_launch() {
        let opts = parsed(&[]);
        assert_eq!(opts.width, 1280);
        assert_eq!(opts.height, 720);
        assert_eq!(opts.frames, None);
        assert!(!opts.smoke);
        assert!(opts.gpu_deferred);
        assert!(!opts.gpu_skinning);
        assert!(!opts.no_audio);
        assert!(!opts.splash);
        assert_eq!(opts.netplay.mode, NetplayMode::Disabled);
        assert!(!opts.netplay_explicit);
        assert_eq!(opts.systems, SystemFlags::all());
    }

    #[test]
    fn module_flags_default_on_and_can_be_bisected() {
        let opts = parsed(&[]);
        for system in SystemId::ORDER {
            assert!(opts.systems.enabled(system), "{system:?} must default on");
        }

        // `--without` removes modules and keeps the rest.
        let opts = parsed(&["--without", "ambient,wanted"]);
        assert!(!opts.systems.enabled(SystemId::Ambient));
        assert!(!opts.systems.enabled(SystemId::Wanted));
        assert!(opts.systems.enabled(SystemId::Mission));

        // The inline form is the same option.
        let opts = parsed(&["--without=render"]);
        assert!(!opts.systems.enabled(SystemId::Render));
        assert!(opts.systems.enabled(SystemId::Hud));

        // `--systems` is an allow-list, still scheduled in the fixed order.
        let opts = parsed(&["--systems=audio,mission"]);
        assert_eq!(
            opts.systems.schedule(),
            vec![SystemId::Mission, SystemId::Audio]
        );

        // Left to right like every value option: a later allow-list replaces an
        // earlier exclusion, and vice versa.
        let opts = parsed(&["--without", "mission", "--systems", "mission,audio"]);
        assert!(opts.systems.enabled(SystemId::Mission));
        let opts = parsed(&["--systems", "mission,audio", "--without", "audio"]);
        assert!(!opts.systems.enabled(SystemId::Audio));
        assert_eq!(opts.systems.schedule(), vec![SystemId::Mission]);

        // `--no-audio` mutes the game; it does not disable the audio module.
        let opts = parsed(&["--no-audio"]);
        assert!(opts.no_audio);
        assert!(opts.systems.enabled(SystemId::Audio));

        // Every name is accepted in any case; unknown or empty names are usage
        // errors for both options and both value forms.
        let opts = parsed(&["--systems=HUD,Navigator"]);
        assert_eq!(
            opts.systems.schedule(),
            vec![SystemId::Navigator, SystemId::Hud]
        );
        for flag in ["--systems", "--without"] {
            for bad in ["bogus", "hud,bogus", "", "hud,", ","] {
                assert!(
                    parse(&[flag, bad]).is_err(),
                    "{flag} {bad:?} must be rejected"
                );
                let inline = format!("{flag}={bad}");
                assert!(parse(&[inline.as_str()]).is_err(), "{inline} must be rejected");
            }
        }
    }

    #[test]
    fn help_short_circuits_parsing() {
        assert!(parse(&["--help"]).unwrap().is_none());
        assert!(parse(&["-h"]).unwrap().is_none());
        assert!(parse(&["--frames", "10", "--help"]).unwrap().is_none());
    }

    #[test]
    fn unknown_flags_are_rejected() {
        for args in [
            &["--bogus"][..],
            &["--widthx=10"],
            &["-x"],
            &["positional"],
        ] {
            let err = parse(args).unwrap_err();
            assert!(err.contains("unknown argument"), "{args:?}: {err}");
        }
    }

    #[test]
    fn frame_counts_reject_negative_invalid_and_overflowing_values() {
        assert_eq!(parsed(&["--frames", "12"]).frames, Some(12));
        assert_eq!(parsed(&["--frames=34"]).frames, Some(34));
        for args in [
            &["--frames"][..],
            &["--frames", "-1"],
            &["--frames=abc"],
            // u64::MAX + 1
            &["--frames", "18446744073709551616"],
        ] {
            assert!(parse(args).is_err(), "{args:?} should be rejected");
        }
    }

    #[test]
    fn dimensions_reject_negative_invalid_and_overflowing_values() {
        // 0 means "use the app default", not an invalid size.
        assert_eq!(parsed(&["--width", "0"]).width, 0);
        assert_eq!(parsed(&["--width", "1920"]).width, 1920);
        assert_eq!(parsed(&["--height=1080"]).height, 1080);
        assert_eq!(parsed(&["--width", "16384"]).width, MAX_WINDOW_DIM);
        for args in [
            &["--width"][..],
            &["--width", "-1"],
            &["--width=abc"],
            // u32 overflow
            &["--width", "4294967296"],
            &["--height", "4294967295"],
            // i32 overflow once Win32 builds the window rect
            &["--height=2147483648"],
            &["--width", "16385"],
        ] {
            assert!(parse(args).is_err(), "{args:?} should be rejected");
        }
    }

    #[test]
    fn path_options_do_not_swallow_the_following_flag() {
        assert_eq!(
            parsed(&["--assets", "prologue/assets"]).assets,
            Some(PathBuf::from("prologue/assets"))
        );
        assert_eq!(
            parsed(&["--assets=prologue/assets"]).assets,
            Some(PathBuf::from("prologue/assets"))
        );
        for args in [
            &["--assets", "--smoke"][..],
            &["--screenshot", "--frames", "1"],
            &["--shot-prefix", "--smoke"],
        ] {
            assert!(parse(args).is_err(), "{args:?} should be rejected");
        }
        assert_eq!(
            parsed(&["--screenshot", "out.bmp"]).screenshot,
            Some(PathBuf::from("out.bmp"))
        );
        assert_eq!(
            parsed(&["--shot-prefix=out/frame"]).shot_prefix,
            Some(PathBuf::from("out/frame"))
        );
    }

    #[test]
    fn paths_require_values_and_allow_inline_dash_prefixes() {
        for flag in ["--assets", "--screenshot", "--shot-prefix"] {
            assert!(parse(&[&format!("{flag}=")]).is_err());
            assert!(parse(&[flag, ""]).is_err());
            assert!(parse(&[flag, "-h"]).is_err());
            assert!(parse(&[flag, "-other"]).is_err());
        }
        assert_eq!(parsed(&["--assets=-h"]).assets, Some(PathBuf::from("-h")));
    }

    #[test]
    fn both_value_forms_parse_for_every_value_option() {
        let opts = parsed(&[
            "--width=1600",
            "--height",
            "900",
            "--frames=120",
            "--assets=prologue/assets",
            "--screenshot=out.bmp",
            "--shot-every=5",
            "--shot-prefix=out/frame",
        ]);
        assert_eq!(opts.width, 1600);
        assert_eq!(opts.height, 900);
        assert_eq!(opts.frames, Some(120));
        assert_eq!(opts.assets, Some(PathBuf::from("prologue/assets")));
        assert_eq!(opts.screenshot, Some(PathBuf::from("out.bmp")));
        assert_eq!(opts.shot_every, Some(5));
        assert_eq!(opts.shot_prefix, Some(PathBuf::from("out/frame")));

        // The same options through the space form.
        let opts = parsed(&[
            "--width", "1600", "--height=900", "--frames", "120", "--assets",
            "prologue/assets", "--screenshot", "out.bmp", "--shot-every", "5",
            "--shot-prefix", "out/frame",
        ]);
        assert_eq!(opts.width, 1600);
        assert_eq!(opts.height, 900);
        assert_eq!(opts.frames, Some(120));
        assert_eq!(opts.assets, Some(PathBuf::from("prologue/assets")));
        assert_eq!(opts.screenshot, Some(PathBuf::from("out.bmp")));
        assert_eq!(opts.shot_every, Some(5));
        assert_eq!(opts.shot_prefix, Some(PathBuf::from("out/frame")));
    }

    #[test]
    fn inline_values_reject_empty_for_every_value_option() {
        for flag in [
            "--width",
            "--height",
            "--frames",
            "--assets",
            "--screenshot",
            "--shot-every",
            "--shot-prefix",
            "--netplay",
        ] {
            let arg = format!("{flag}=");
            let err = parse(&[&arg]).unwrap_err();
            assert!(err.contains(flag), "{arg}: {err}");
        }
    }

    #[test]
    fn space_values_reject_empty_and_dash_prefixed_arguments() {
        for flag in [
            "--width",
            "--height",
            "--frames",
            "--assets",
            "--screenshot",
            "--shot-every",
            "--shot-prefix",
            "--netplay",
        ] {
            for bad in ["", "-h", "-1", "-", "--smoke", "--width=10"] {
                assert!(parse(&[flag, bad]).is_err(), "{flag} {bad:?} must be rejected");
            }
        }
    }

    #[test]
    fn inline_path_values_may_begin_with_a_dash() {
        assert_eq!(parsed(&["--assets=-h"]).assets, Some(PathBuf::from("-h")));
        assert_eq!(
            parsed(&["--screenshot=--smoke"]).screenshot,
            Some(PathBuf::from("--smoke"))
        );
        assert_eq!(parsed(&["--shot-prefix=-"]).shot_prefix, Some(PathBuf::from("-")));
    }

    #[test]
    fn inline_numeric_values_must_be_unsigned_and_fit_their_bound() {
        for bad in [
            "--frames=",
            "--frames=-1",
            "--frames=abc",
            // u64::MAX + 1
            "--frames=18446744073709551616",
            "--width=",
            "--width=-1",
            "--width=abc",
            "--width=16385",
            "--height=4294967296",
            "--shot-every=",
            "--shot-every=-1",
            "--shot-every=abc",
        ] {
            assert!(parse(&[bad]).is_err(), "{bad} must be rejected");
        }
        assert_eq!(parsed(&["--width=16384"]).width, MAX_WINDOW_DIM);
        assert_eq!(parsed(&["--frames=0"]).frames, Some(0));
        assert_eq!(parsed(&["--shot-every=0"]).shot_every, Some(0));
    }

    #[test]
    fn the_last_occurrence_of_a_value_option_wins() {
        let opts = parsed(&["--width", "800", "--width=1024", "--frames=1", "--frames", "2"]);
        assert_eq!(opts.width, 1024);
        assert_eq!(opts.frames, Some(2));

        // The boolean pairs are last-wins too.
        assert!(!parsed(&["--gpu-deferred", "--forward"]).gpu_deferred);
        assert!(parsed(&["--forward", "--gpu-deferred"]).gpu_deferred);
    }

    #[test]
    fn flags_do_not_take_inline_values() {
        // `--smoke=1` is not a flag with a value; it is not a known form.
        let err = parse(&["--smoke=1"]).unwrap_err();
        assert!(err.contains("unknown argument"), "{err}");
    }

    #[test]
    fn netplay_takes_the_documented_spec_and_records_explicitness() {
        let opts = parsed(&["--netplay", "host:127.0.0.1:9000"]);
        assert_eq!(opts.netplay.mode, NetplayMode::Host);
        assert_eq!(
            opts.netplay.peer,
            Some("127.0.0.1:9000".parse().unwrap())
        );
        assert!(opts.netplay_explicit);

        let opts = parsed(&["--netplay=join:127.0.0.1:9001"]);
        assert_eq!(opts.netplay.mode, NetplayMode::Join);
        assert!(opts.netplay_explicit);

        // `off` is explicit too: that is what lets it override the env fallback.
        let opts = parsed(&["--netplay=off"]);
        assert_eq!(opts.netplay.mode, NetplayMode::Disabled);
        assert!(opts.netplay_explicit);

        // Left to right: the last occurrence wins, like every value option.
        let opts = parsed(&["--netplay=host:127.0.0.1:1", "--netplay", "off"]);
        assert_eq!(opts.netplay.mode, NetplayMode::Disabled);

        for bad in [
            "",
            "host",
            "peer:127.0.0.1:1",
            "host:not-an-address",
            "host:127.0.0.1",
        ] {
            assert!(
                parse(&[&format!("--netplay={bad}")]).is_err(),
                "--netplay={bad} must be rejected"
            );
        }
    }

    #[test]
    fn flags_and_aliases_set_their_options() {
        let opts = parsed(&[
            "--smoke",
            "--splash",
            "--mute",
            "--forward",
            "--gpu-skinning",
            "--shot-every",
            "5",
            "--shot-prefix",
            "out/frame",
        ]);
        assert!(opts.smoke);
        assert!(opts.splash);
        assert!(opts.no_audio);
        assert!(!opts.gpu_deferred);
        assert!(opts.gpu_skinning);
        assert_eq!(opts.shot_every, Some(5));
        assert_eq!(opts.shot_prefix, Some(PathBuf::from("out/frame")));
    }

    #[test]
    fn exit_codes_are_not_truncated_to_success() {
        assert_eq!(run_exit_code(0), 0);
        assert_eq!(run_exit_code(1), 1);
        assert_eq!(run_exit_code(2), 2);
        assert_eq!(run_exit_code(255), 255);
        assert_eq!(run_exit_code(256), 1);
        assert_eq!(run_exit_code(-1), 1);
    }
}
