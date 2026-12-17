//! Fake shader tools for the unit tests: real subprocesses, scripted behaviour.
//!
//! The pins must not require the Vulkan SDK, so they run against scripts shaped
//! like the real tools: a `.cmd` on Windows (a `Command` runs batch files
//! through `cmd.exe`) and a POSIX shell script elsewhere. Nothing here reaches
//! the library: `lib.rs` declares the module only under `#[cfg(test)]`.
//!
//! Text embedded in a script stays plain ASCII without cmd metacharacters.
//! Paths that carry spaces or non-ASCII characters are passed as *arguments*,
//! which cmd keeps as UTF-16 and the shell keeps as UTF-8, so they exercise the
//! real quoting path instead of the script file's encoding.

use std::path::{Path, PathBuf};

/// A clean scratch directory under `target/`, one per test.
pub(crate) fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target")
        .join("ow-shader-tests")
        .join(format!("unit-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Minimal structurally complete SPIR-V: the five-word header plus one
/// two-word instruction (`OpName %1 "x"` shape: word count 2, opcode 5).
pub(crate) fn minimal_spirv() -> Vec<u8> {
    let words: [u32; 7] = [0x0723_0203, 0x0001_0000, 0, 1, 0, 0x0002_0005, 1];
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Writes one executable script and returns its path.
pub(crate) fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, body.replace('\n', "\r\n")).expect("write fake tool");
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write fake tool");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make the fake tool executable");
        path
    }
}

/// Appends the lines a fake tool prints on each stream.
fn push_output(body: &mut String, stdout: &str, stderr: &str) {
    if !stdout.is_empty() {
        body.push_str(&format!("echo {stdout}\n"));
    }
    if !stderr.is_empty() {
        body.push_str(&format!("echo {stderr} 1>&2\n"));
    }
}

/// Behaviour of the fake `dxc`.
#[derive(Default)]
pub(crate) struct FakeDxc<'a> {
    /// Bytes copied to the `-Fo` path; `None` writes no module at all.
    pub(crate) payload: Option<&'a [u8]>,
    pub(crate) exit: i32,
    pub(crate) stdout: &'a str,
    pub(crate) stderr: &'a str,
    /// Records the parsed source and output paths, one `KEY=[path]` per line.
    pub(crate) log: Option<&'a Path>,
    /// Exits 41 unless the source path names an existing file.
    pub(crate) require_source_exists: bool,
}

/// Installs the fake `dxc` and returns its path.
pub(crate) fn install_dxc(dir: &Path, fake: &FakeDxc<'_>) -> PathBuf {
    let payload = fake.payload.map(|bytes| {
        let path = dir.join("dxc-payload.spv");
        std::fs::write(&path, bytes).expect("write dxc payload");
        path
    });
    let body = dxc_body(fake, payload.as_deref());
    write_script(dir, "dxc", &body)
}

#[cfg(windows)]
fn dxc_body(fake: &FakeDxc<'_>, payload: Option<&Path>) -> String {
    let mut body = String::from(
        r#"@echo off
setlocal
set "OUT="
set "SRC="
:parse
if "%~1"=="" goto parsed
if "%~1"=="-Fo" (
  set "OUT=%~2"
  shift
) else (
  set "SRC=%~1"
)
shift
goto parse
:parsed
"#,
    );
    if let Some(log) = fake.log {
        let log = log.display();
        body.push_str(&format!(
            ">>\"{log}\" echo SRC=[%SRC%]\n>>\"{log}\" echo OUT=[%OUT%]\n"
        ));
    }
    if fake.require_source_exists {
        body.push_str("if not exist \"%SRC%\" exit /b 41\n");
    }
    if let Some(payload) = payload {
        body.push_str(&format!(
            "copy /y \"{}\" \"%OUT%\" >nul\n",
            payload.display()
        ));
    }
    push_output(&mut body, fake.stdout, fake.stderr);
    body.push_str(&format!("exit /b {}\n", fake.exit));
    body
}

#[cfg(unix)]
fn dxc_body(fake: &FakeDxc<'_>, payload: Option<&Path>) -> String {
    let mut body = String::from(
        r#"#!/bin/sh
out=""
src=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -Fo) shift; out="$1" ;;
    *) src="$1" ;;
  esac
  shift
done
"#,
    );
    if let Some(log) = fake.log {
        body.push_str(&format!(
            "printf 'SRC=[%s]\\nOUT=[%s]\\n' \"$src\" \"$out\" >> '{}'\n",
            log.display()
        ));
    }
    if fake.require_source_exists {
        body.push_str("[ -f \"$src\" ] || exit 41\n");
    }
    if let Some(payload) = payload {
        body.push_str(&format!("cp '{}' \"$out\"\n", payload.display()));
    }
    push_output(&mut body, fake.stdout, fake.stderr);
    body.push_str(&format!("exit {}\n", fake.exit));
    body
}

/// Behaviour of the fake `spirv-val`.
#[derive(Default)]
pub(crate) struct FakeVal<'a> {
    pub(crate) exit: i32,
    pub(crate) stdout: &'a str,
    /// Exits 42 unless the module path names an existing file.
    pub(crate) require_input_exists: bool,
}

/// Installs the fake `spirv-val` and returns its path.
pub(crate) fn install_val(dir: &Path, fake: &FakeVal<'_>) -> PathBuf {
    let body = val_body(fake);
    write_script(dir, "spirv-val", &body)
}

#[cfg(windows)]
fn val_body(fake: &FakeVal<'_>) -> String {
    let mut body = String::from("@echo off\nsetlocal\n");
    if fake.require_input_exists {
        body.push_str("if not exist \"%~1\" exit /b 42\n");
    }
    push_output(&mut body, fake.stdout, "");
    body.push_str(&format!("exit /b {}\n", fake.exit));
    body
}

#[cfg(unix)]
fn val_body(fake: &FakeVal<'_>) -> String {
    let mut body = String::from("#!/bin/sh\n");
    if fake.require_input_exists {
        body.push_str("[ -f \"$1\" ] || exit 42\n");
    }
    push_output(&mut body, fake.stdout, "");
    body.push_str(&format!("exit {}\n", fake.exit));
    body
}

/// Behaviour of the fake `spirv-cross`.
#[derive(Default)]
pub(crate) struct FakeCross<'a> {
    /// Text copied to the `--output` path.
    pub(crate) glsl: &'a str,
    pub(crate) exit: i32,
    pub(crate) stderr: &'a str,
    /// Exits 43 unless the module path names an existing file.
    pub(crate) require_input_exists: bool,
}

/// Installs the fake `spirv-cross` and returns its path.
pub(crate) fn install_cross(dir: &Path, fake: &FakeCross<'_>) -> PathBuf {
    let payload = dir.join("cross-payload.glsl");
    std::fs::write(&payload, fake.glsl).expect("write cross payload");
    let body = cross_body(fake, &payload);
    write_script(dir, "spirv-cross", &body)
}

#[cfg(windows)]
fn cross_body(fake: &FakeCross<'_>, payload: &Path) -> String {
    let mut body = String::from(
        r#"@echo off
setlocal
set "IN="
set "OUT="
:parse
if "%~1"=="" goto parsed
if "%~1"=="--version" (
  shift
  shift
  goto parse
)
if "%~1"=="--output" (
  set "OUT=%~2"
  shift
  shift
  goto parse
)
if not defined IN set "IN=%~1"
shift
goto parse
:parsed
"#,
    );
    if fake.require_input_exists {
        body.push_str("if not exist \"%IN%\" exit /b 43\n");
    }
    body.push_str(&format!(
        "copy /y \"{}\" \"%OUT%\" >nul\n",
        payload.display()
    ));
    push_output(&mut body, "", fake.stderr);
    body.push_str(&format!("exit /b {}\n", fake.exit));
    body
}

#[cfg(unix)]
fn cross_body(fake: &FakeCross<'_>, payload: &Path) -> String {
    let mut body = String::from(
        r#"#!/bin/sh
in=""
out=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) shift ;;
    --output) shift; out="$1" ;;
    *) [ -n "$in" ] || in="$1" ;;
  esac
  shift
done
"#,
    );
    if fake.require_input_exists {
        body.push_str("[ -f \"$in\" ] || exit 43\n");
    }
    body.push_str(&format!("cp '{}' \"$out\"\n", payload.display()));
    push_output(&mut body, "", fake.stderr);
    body.push_str(&format!("exit {}\n", fake.exit));
    body
}

/// Installs a tool that records every argument it receives, one `[arg]` per
/// line, and exits 0.
pub(crate) fn install_echo(dir: &Path, name: &str, log: &Path) -> PathBuf {
    #[cfg(windows)]
    let body = format!(
        "@echo off\n:loop\nif \"%~1\"==\"\" goto done\n>>\"{}\" echo [%~1]\nshift\ngoto loop\n:done\nexit /b 0\n",
        log.display()
    );
    #[cfg(unix)]
    let body = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  printf '[%s]\\n' \"$arg\" >> '{}'\ndone\nexit 0\n",
        log.display()
    );
    write_script(dir, name, &body)
}

/// Installs a tool that floods both captured streams with more than a pipe
/// buffer of text, then exits with `exit`.
pub(crate) fn install_flood(dir: &Path, bytes: usize, exit: i32) -> PathBuf {
    let payload = dir.join("flood.txt");
    let line = format!("{}\n", "x".repeat(199));
    std::fs::write(&payload, line.repeat(bytes / line.len())).expect("write flood payload");
    #[cfg(windows)]
    let body = format!(
        "@echo off\ntype \"{}\"\ntype \"{}\" 1>&2\nexit /b {}\n",
        payload.display(),
        payload.display(),
        exit
    );
    #[cfg(unix)]
    let body = format!(
        "#!/bin/sh\ncat '{}'\ncat '{}' >&2\nexit {}\n",
        payload.display(),
        payload.display(),
        exit
    );
    write_script(dir, "flood", &body)
}
