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
            versioned.sort();
            versioned.reverse();
            for version in versioned {
                dirs.push(version.join("Bin"));
            }
        }
        dirs.extend(path_entries.iter().cloned());

        for dir in dirs {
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
