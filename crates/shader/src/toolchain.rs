//! Discovery of the Vulkan SDK shader tools.
//!
//! The tools are invoked as subprocesses, so this module's whole job is to
//! locate four executables and to report absence as data. `spirv-cross`'s
//! `--version` exits non-zero on success, so presence is decided by the file
//! existing, never by probing the binary.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::translate::Stage;

/// Names of the four executables the pipeline needs.
pub const TOOL_NAMES: [&str; 4] = ["dxc", "spirv-val", "spirv-cross", "glslangValidator"];

/// Why discovery failed: where it looked, and which executables were missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingToolchain {
    /// Directories searched, in order.
    pub looked_in: Vec<PathBuf>,
    /// Executable names that were not found anywhere.
    pub missing: Vec<String>,
}

impl std::fmt::Display for MissingToolchain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.missing.is_empty() {
            // Every tool exists somewhere, but no single directory held all
            // four; saying " missing among [...]" with an empty list would be
            // a message that names nothing.
            return write!(
                f,
                "no shader toolchain: no single directory holds all of {} (looked in {} directory/directories)",
                TOOL_NAMES.join(", "),
                self.looked_in.len()
            );
        }
        write!(
            f,
            "no shader toolchain: {} missing among {:?} (looked in {} directory/directories)",
            self.missing.join(", "),
            TOOL_NAMES,
            self.looked_in.len()
        )
    }
}

impl std::error::Error for MissingToolchain {}

/// Captured result of one tool invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub program: PathBuf,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    /// True when the tool exited with status 0.
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }

    /// Combined diagnostics, preferring stderr (every tool here reports there).
    pub fn diagnostics(&self) -> String {
        if self.stderr.trim().is_empty() {
            self.stdout.trim().to_string()
        } else {
            self.stderr.trim().to_string()
        }
    }
}

fn executable_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// A directory name read as dot-separated version numbers (`1.4.357.0`), or
/// `None` when it is not one - the caller then falls back to a string order.
fn version_components(path: &Path) -> Option<Vec<u64>> {
    path.file_name()?
        .to_str()?
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

/// Directories searched for the tools, in order: each SDK root, its `Bin/`,
/// every `<root>/<version>/Bin` newest first, then `PATH` entries.
///
/// Shared by the full toolchain and the glslang-only lookup so they cannot
/// disagree about where an installed SDK lives.
pub(crate) fn candidate_dirs(path_entries: &[PathBuf], sdk_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for root in sdk_roots {
        dirs.push(root.clone());
        dirs.push(root.join("Bin"));
        let mut versioned: Vec<PathBuf> = std::fs::read_dir(root)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        // Newest first, compared numerically: a plain string sort puts
        // `1.4.9` above `1.4.10` and silently selects the older SDK.
        versioned.sort_by(|left, right| {
            match (version_components(left), version_components(right)) {
                (Some(left), Some(right)) => right.cmp(&left),
                _ => right.cmp(left),
            }
        });
        for version in versioned {
            dirs.push(version.join("Bin"));
        }
    }
    dirs.extend(path_entries.iter().cloned());
    dirs
}

/// Version strings of the two tools whose output bytes depend on them.
///
/// `spirv-val` is deliberately absent: it decides accept/reject and cannot
/// change a byte of the generated GLSL, so it must not invalidate a cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolVersions {
    pub dxc: String,
    pub spirv_cross: String,
}

impl ToolVersions {
    /// Material for the cache key: one canonical block, both tools, in order.
    pub fn cache_material(&self) -> String {
        format!(
            "dxc={}\nspirv-cross={}\n",
            self.dxc.trim(),
            self.spirv_cross.trim()
        )
    }
}

impl Default for ToolVersions {
    fn default() -> Self {
        Self {
            dxc: "unknown".to_string(),
            spirv_cross: "unknown".to_string(),
        }
    }
}

/// The four located executables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    root: PathBuf,
    dxc: PathBuf,
    spirv_val: PathBuf,
    spirv_cross: PathBuf,
    glslang: PathBuf,
}

impl Toolchain {
    /// Locates the toolchain from this process's environment.
    ///
    /// Order: `FERGE_SHADER_TOOLCHAIN`, then `VULKAN_SDK` (both as a directory
    /// or one holding `Bin/`), then the fixed SDK root `C:\VulkanSDK`, then
    /// every `PATH` entry.
    pub fn discover() -> Result<Self, MissingToolchain> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for variable in ["FERGE_SHADER_TOOLCHAIN", "VULKAN_SDK"] {
            if let Some(dir) = std::env::var_os(variable) {
                let dir = PathBuf::from(dir);
                candidates.push(dir.clone());
                candidates.push(dir.join("Bin"));
            }
        }
        let sdk_root = PathBuf::from(if cfg!(windows) {
            "C:\\VulkanSDK"
        } else {
            "/usr/local/vulkan-sdk"
        });
        candidates.push(sdk_root.clone());
        let path_entries: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).collect())
            .unwrap_or_default();
        Self::discover_with(&path_entries, &candidates).or_else(|_| {
            Self::discover_with(&path_entries, &[sdk_root])
        })
    }

    /// Discovery driven by an explicit view of the environment.
    ///
    /// `path_entries` behave like `PATH` shims; `sdk_roots` are searched
    /// recursively one level (each `<root>`, its `Bin/`, and each
    /// `<root>/<version>/Bin`). Passing two empty slices is the test hook for
    /// "this machine has no toolchain at all".
    pub fn discover_with(
        path_entries: &[PathBuf],
        sdk_roots: &[PathBuf],
    ) -> Result<Self, MissingToolchain> {
        let mut looked_in: Vec<PathBuf> = Vec::new();
        for dir in candidate_dirs(path_entries, sdk_roots) {
            let found: Vec<PathBuf> = TOOL_NAMES
                .iter()
                .map(|name| dir.join(executable_name(name)))
                .collect();
            let present = found.iter().filter(|path| path.is_file()).count();
            if !looked_in.contains(&dir) {
                looked_in.push(dir.clone());
            }
            if present == TOOL_NAMES.len() {
                return Ok(Self {
                    root: dir,
                    dxc: found[0].clone(),
                    spirv_val: found[1].clone(),
                    spirv_cross: found[2].clone(),
                    glslang: found[3].clone(),
                });
            }
        }

        let missing = TOOL_NAMES
            .iter()
            .filter(|name| {
                !looked_in
                    .iter()
                    .any(|dir| dir.join(executable_name(name)).is_file())
            })
            .map(|name| name.to_string())
            .collect();
        Err(MissingToolchain { looked_in, missing })
    }

    /// Builds a toolchain rooted at one directory already known to hold the
    /// tools (the pinned SDK layout).
    pub fn from_root(root: impl AsRef<Path>) -> Result<Self, MissingToolchain> {
        Self::discover_with(&[], &[root.as_ref().to_path_buf()])
    }

    /// Directory the tools were found in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dxc(&self) -> &Path {
        &self.dxc
    }

    pub fn spirv_val(&self) -> &Path {
        &self.spirv_val
    }

    pub fn spirv_cross(&self) -> &Path {
        &self.spirv_cross
    }

    pub fn glslang(&self) -> &Path {
        &self.glslang
    }

    /// Runs one tool, capturing stdout and stderr (never panics on spawn
    /// failure only IO failures are surfaced).
    pub fn run(&self, program: &Path, args: &[String]) -> std::io::Result<CommandOutput> {
        run(program, args)
    }

    /// Probes the versions of the two tools whose bytes reach the output.
    ///
    /// `spirv-cross --version` prints its version on stderr and exits non-zero,
    /// so the text is read regardless of the exit status; a tool that cannot be
    /// spawned at all yields `"unknown"` rather than pretending to be current.
    pub fn probe_versions(&self) -> ToolVersions {
        let dxc = self
            .run(&self.dxc, &["--version".to_string()])
            .map(|output| version_text(&output))
            .unwrap_or_else(|error| format!("unknown ({error})"));
        let spirv_cross = self
            .run(&self.spirv_cross, &["--version".to_string()])
            .map(|output| version_text(&output))
            .unwrap_or_else(|error| format!("unknown ({error})"));
        ToolVersions { dxc, spirv_cross }
    }

    /// Compiles `glsl` with `glslangValidator` for `stage`; `Ok(())` means the
    /// generated GLSL is accepted by a real front end.
    pub fn check_glsl(&self, path: &Path, stage: Stage) -> CommandOutput {
        let args = vec![
            "-S".to_string(),
            stage.glslang_stage().to_string(),
            path.display().to_string(),
        ];
        run(&self.glslang, &args).unwrap_or_else(|error| CommandOutput {
            program: self.glslang.clone(),
            exit_code: None,
            stdout: String::new(),
            stderr: format!("spawn failed: {error}"),
        })
    }
}

/// Runs a tool to completion.
pub fn run(program: &Path, args: &[String]) -> std::io::Result<CommandOutput> {
    let output = Command::new(program).args(args).output()?;
    Ok(CommandOutput {
        program: program.to_path_buf(),
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// Chooses the text a `--version` probe produced: stdout when it said anything,
/// otherwise stderr (which is where `spirv-cross --version` writes).
fn version_text(output: &CommandOutput) -> String {
    let stdout = output.stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_string();
    }
    let stderr = output.stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    format!("empty version output (exit {:?})", output.exit_code)
}

impl std::fmt::Display for CommandOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} exited {:?}",
            self.program.display(),
            self.exit_code
        )
    }
}

#[cfg(test)]
impl Toolchain {
    /// A toolchain over explicit script paths, for pins that must not depend on
    /// the Vulkan SDK being installed. `root` is where `dxc` lives.
    pub(crate) fn from_test_paths(
        dxc: PathBuf,
        spirv_val: PathBuf,
        spirv_cross: PathBuf,
        glslang: PathBuf,
    ) -> Self {
        let root = dxc.parent().map(Path::to_path_buf).unwrap_or_default();
        Self {
            root,
            dxc,
            spirv_val,
            spirv_cross,
            glslang,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_tools::{
        install_cross, install_dxc, install_echo, install_flood, scratch, FakeCross, FakeDxc,
    };

    fn place(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).expect("create tool dir");
        std::fs::write(dir.join(executable_name(name)), b"").expect("write tool placeholder");
    }

    fn complete_dir(dir: &Path) {
        for name in TOOL_NAMES {
            place(dir, name);
        }
    }

    fn output(stdout: &str, stderr: &str) -> CommandOutput {
        CommandOutput {
            program: PathBuf::from("tool"),
            exit_code: Some(1),
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
        }
    }

    #[test]
    fn a_complete_directory_is_found_and_reported_as_the_root() {
        let dir = scratch("discover-complete").join("tool dir ünïcode");
        complete_dir(&dir);
        let toolchain =
            Toolchain::discover_with(&[], std::slice::from_ref(&dir)).expect("all four tools");
        assert_eq!(toolchain.root(), dir);
        assert_eq!(toolchain.dxc(), dir.join(executable_name("dxc")));
        assert_eq!(
            toolchain.glslang(),
            dir.join(executable_name("glslangValidator"))
        );
    }

    #[test]
    fn an_incomplete_directory_names_the_missing_tool() {
        let dir = scratch("discover-partial");
        complete_dir(&dir);
        std::fs::remove_file(dir.join(executable_name("glslangValidator"))).expect("remove one");
        let error = Toolchain::discover_with(&[], &[dir]).expect_err("glslang is missing");
        assert_eq!(error.missing, vec!["glslangValidator".to_string()]);
        assert!(error.to_string().contains("glslangValidator missing among"));
    }

    #[test]
    fn tools_split_across_directories_are_not_a_toolchain() {
        let base = scratch("discover-split");
        let first = base.join("first");
        let second = base.join("second");
        place(&first, "dxc");
        for name in ["spirv-val", "spirv-cross", "glslangValidator"] {
            place(&second, name);
        }
        let error =
            Toolchain::discover_with(&[], &[first, second]).expect_err("no single dir has all");
        assert!(
            error.missing.is_empty(),
            "every tool exists somewhere, so none is missing: {error}"
        );
        assert!(
            error.to_string().contains("no single directory"),
            "the message must say why nothing was found: {error}"
        );
    }

    #[test]
    fn the_newest_sdk_version_is_preferred_numerically() {
        let root = scratch("discover-versions");
        for version in ["1.4.9", "1.4.10"] {
            complete_dir(&root.join(version).join("Bin"));
        }
        let toolchain = Toolchain::discover_with(&[], std::slice::from_ref(&root))
            .expect("a version holds the tools");
        assert_eq!(
            toolchain.root(),
            root.join("1.4.10").join("Bin"),
            "1.4.10 is newer than 1.4.9, and a string sort says otherwise"
        );
    }

    #[test]
    fn diagnostics_prefers_stderr_and_falls_back_to_stdout() {
        assert_eq!(output("out", "err").diagnostics(), "err");
        assert_eq!(output("out", "  \n").diagnostics(), "out");
        assert_eq!(output("", "").diagnostics(), "");
    }

    #[test]
    fn version_text_falls_back_from_stdout_to_stderr_to_the_exit_code() {
        assert_eq!(version_text(&output(" v1 ", "v2")), "v1");
        assert_eq!(version_text(&output("", "v2")), "v2");
        assert_eq!(
            version_text(&output("", "")),
            "empty version output (exit Some(1))"
        );
    }

    #[test]
    fn probe_versions_reads_stdout_for_dxc_and_stderr_for_spirv_cross() {
        let dir = scratch("probe-versions");
        let dxc = install_dxc(
            &dir,
            &FakeDxc {
                stdout: "dxc 9.9.9",
                ..Default::default()
            },
        );
        let cross = install_cross(
            &dir,
            &FakeCross {
                // Real spirv-cross prints its version on stderr and exits non-zero.
                stderr: "spirv-cross 8.8.8",
                exit: 3,
                ..Default::default()
            },
        );
        let toolchain = Toolchain::from_test_paths(
            dxc,
            dir.join("spirv-val"),
            cross,
            dir.join("glslangValidator"),
        );
        let versions = toolchain.probe_versions();
        assert_eq!(versions.dxc, "dxc 9.9.9");
        assert_eq!(versions.spirv_cross, "spirv-cross 8.8.8");
    }

    #[test]
    fn tool_versions_cache_material_is_one_canonical_block() {
        let versions = ToolVersions {
            dxc: " d1 \n".to_string(),
            spirv_cross: "c1".to_string(),
        };
        assert_eq!(versions.cache_material(), "dxc=d1\nspirv-cross=c1\n");
        assert_eq!(
            ToolVersions::default().cache_material(),
            "dxc=unknown\nspirv-cross=unknown\n"
        );
    }

    #[test]
    fn run_reports_a_missing_program_as_io_instead_of_panicking() {
        let error = run(Path::new("ow-shader-no-such-tool-xyz"), &[])
            .expect_err("cannot spawn a tool that does not exist");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn run_drains_both_pipes_when_a_tool_floods_them() {
        let dir = scratch("flood");
        let tool = install_flood(&dir, 512 * 1024, 3);
        let captured = run(&tool, &[]).expect("the flood tool runs");
        assert_eq!(captured.exit_code, Some(3));
        assert_eq!(
            captured.stdout.len(),
            captured.stderr.len(),
            "both streams were drained to the end"
        );
        assert!(
            captured.stdout.len() > 64 * 1024,
            "more than one pipe buffer must have been captured, got {}",
            captured.stdout.len()
        );
    }

    #[test]
    fn check_glsl_passes_the_stage_and_the_path_as_separate_arguments() {
        let dir = scratch("check-glsl");
        let log = dir.join("args.log");
        let glslang = install_echo(&dir, "glslang", &log);
        let toolchain = Toolchain::from_test_paths(
            dir.join("dxc"),
            dir.join("spirv-val"),
            dir.join("spirv-cross"),
            glslang,
        );
        let result = toolchain.check_glsl(Path::new("shader dir/x.glsl"), Stage::Fragment);
        assert!(result.succeeded(), "{result}");
        let logged = std::fs::read_to_string(&log).expect("read the argument log");
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines, vec!["[-S]", "[frag]", "[shader dir/x.glsl]"]);
    }

    #[test]
    fn a_vanished_glslang_is_recorded_as_a_spawn_failure_not_a_panic() {
        let dir = scratch("check-glsl-vanished");
        let toolchain = Toolchain::from_test_paths(
            dir.join("dxc"),
            dir.join("spirv-val"),
            dir.join("spirv-cross"),
            dir.join("glslang-gone"),
        );
        let result = toolchain.check_glsl(Path::new("x.glsl"), Stage::Vertex);
        assert!(!result.succeeded());
        assert_eq!(result.exit_code, None);
        assert!(
            result.stderr.contains("spawn failed"),
            "the failure reason is recorded: {}",
            result.stderr
        );
    }
}
