//! HLSL -> SPIR-V -> GLSL translation with a content-addressed cache.

use std::path::{Path, PathBuf};

use crate::sha256;
use crate::toolchain::{CommandOutput, MissingToolchain, Toolchain, ToolVersions};

/// First four bytes of every SPIR-V module (little-endian `0x07230203`).
pub const SPIRV_MAGIC: [u8; 4] = [0x03, 0x02, 0x23, 0x07];

/// Target GLSL version of the checked-in goldens. `spirv-cross --version`.
pub const GLSL_VERSION: u32 = 450;
/// `dxc` flags the goldens were generated with (`shaders/README.md`).
pub const DXC_FLAGS: &[&str] = &["-spirv", "-fvk-use-gl-layout", "-O3"];

/// Shader stage of one translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

impl Stage {
    /// `dxc -T` profile.
    pub fn dxc_profile(self) -> &'static str {
        match self {
            Self::Vertex => "vs_6_0",
            Self::Fragment => "ps_6_0",
            Self::Compute => "cs_6_0",
        }
    }

    /// `dxc -E` entry point used by every port in this tree.
    pub fn default_entry(self) -> &'static str {
        match self {
            Self::Vertex => "VSMain",
            Self::Fragment => "PSMain",
            Self::Compute => "CSMain",
        }
    }

    /// `glslangValidator -S` stage name.
    pub fn glslang_stage(self) -> &'static str {
        match self {
            Self::Vertex => "vert",
            Self::Fragment => "frag",
            Self::Compute => "comp",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Vertex => "vertex",
            Self::Fragment => "fragment",
            Self::Compute => "compute",
        }
    }
}

/// One translation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationRequest<'a> {
    /// Full HLSL source text.
    pub source: &'a str,
    pub stage: Stage,
    /// HLSL entry point.
    pub entry: &'a str,
    /// Target GLSL version handed to `spirv-cross --version`.
    pub glsl_version: u32,
}

impl<'a> TranslationRequest<'a> {
    /// Request with the tree's conventions: default entry, GLSL 450.
    pub fn new(source: &'a str, stage: Stage) -> Self {
        Self {
            source,
            stage,
            entry: stage.default_entry(),
            glsl_version: GLSL_VERSION,
        }
    }

    pub fn with_entry(mut self, entry: &'a str) -> Self {
        self.entry = entry;
        self
    }

    pub fn with_glsl_version(mut self, version: u32) -> Self {
        self.glsl_version = version;
        self
    }
}

/// A successful translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    /// The generated GLSL, byte-exact from `spirv-cross`.
    pub glsl: String,
    /// The validated SPIR-V module the GLSL came from.
    pub spirv: Vec<u8>,
    /// Cache key this translation is stored under.
    pub cache_key: String,
    /// True when the result came from the cache instead of the tools.
    pub cache_hit: bool,
}

/// Typed translation failure. Absence of a tool is data, not a panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranslateError {
    /// `dxc`/`spirv-val`/`spirv-cross`/`glslangValidator` not found.
    ToolchainAbsent(MissingToolchain),
    /// `dxc` refused the HLSL; `diagnostics` is its stderr.
    HlslRejected {
        stage: Stage,
        exit_code: Option<i32>,
        diagnostics: String,
    },
    /// `spirv-val` refused the module `dxc` produced.
    InvalidSpirv {
        exit_code: Option<i32>,
        diagnostics: String,
    },
    /// `spirv-cross` refused to lower the module to GLSL.
    CrossCompileRejected {
        exit_code: Option<i32>,
        diagnostics: String,
    },
    /// Local IO failed (cache directory, temp files).
    Io { context: String, message: String },
}

impl std::fmt::Display for TranslateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ToolchainAbsent(missing) => write!(f, "{missing}"),
            Self::HlslRejected {
                stage,
                exit_code,
                diagnostics,
            } => write!(
                f,
                "dxc rejected the {} HLSL (exit {exit_code:?}): {diagnostics}",
                stage.name()
            ),
            Self::InvalidSpirv {
                exit_code,
                diagnostics,
            } => write!(f, "spirv-val rejected the module (exit {exit_code:?}): {diagnostics}"),
            Self::CrossCompileRejected {
                exit_code,
                diagnostics,
            } => write!(
                f,
                "spirv-cross rejected the module (exit {exit_code:?}): {diagnostics}"
            ),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
        }
    }
}

impl std::error::Error for TranslateError {}

fn io_error(context: impl Into<String>, error: std::io::Error) -> TranslateError {
    TranslateError::Io {
        context: context.into(),
        message: error.to_string(),
    }
}

fn from_dxc(output: &CommandOutput, stage: Stage) -> TranslateError {
    TranslateError::HlslRejected {
        stage,
        exit_code: output.exit_code,
        diagnostics: output.diagnostics(),
    }
}

/// A toolchain plus a cache directory.
///
/// The tool *versions* are captured once here, because they are part of the
/// cache identity: a Vulkan SDK bump re-emits different GLSL, and a key that
/// ignored the versions would serve the old bytes forever.
#[derive(Debug, Clone)]
pub struct Translator {
    toolchain: Toolchain,
    cache_dir: PathBuf,
    versions: ToolVersions,
}

impl Translator {
    /// Discovers the toolchain from the environment; absence is
    /// [`TranslateError::ToolchainAbsent`].
    ///
    /// Runs the two `--version` probes once; discovery plus construction is the
    /// only place that spawns them.
    pub fn discover(cache_dir: impl Into<PathBuf>) -> Result<Self, TranslateError> {
        match Toolchain::discover() {
            Ok(toolchain) => Ok(Self::new(toolchain, cache_dir)),
            Err(missing) => Err(TranslateError::ToolchainAbsent(missing)),
        }
    }

    /// Discovery driven by an explicit view of the environment; absence maps to
    /// [`TranslateError::ToolchainAbsent`] exactly as [`Self::discover`] does.
    /// `path_entries` and `sdk_roots` are the injection points for tests.
    pub fn discover_with(
        cache_dir: impl Into<PathBuf>,
        path_entries: &[PathBuf],
        sdk_roots: &[PathBuf],
    ) -> Result<Self, TranslateError> {
        match Toolchain::discover_with(path_entries, sdk_roots) {
            Ok(toolchain) => Ok(Self::new(toolchain, cache_dir)),
            Err(missing) => Err(TranslateError::ToolchainAbsent(missing)),
        }
    }

    pub fn new(toolchain: Toolchain, cache_dir: impl Into<PathBuf>) -> Self {
        let versions = toolchain.probe_versions();
        Self {
            toolchain,
            cache_dir: cache_dir.into(),
            versions,
        }
    }

    /// Construction with versions supplied by the caller, so the cache-key
    /// contract can be pinned without a toolchain on the machine.
    pub fn with_versions(
        toolchain: Toolchain,
        cache_dir: impl Into<PathBuf>,
        versions: ToolVersions,
    ) -> Self {
        Self {
            toolchain,
            cache_dir: cache_dir.into(),
            versions,
        }
    }
    pub fn toolchain(&self) -> &Toolchain {
        &self.toolchain
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// The probed tool versions that participate in every cache key.
    pub fn versions(&self) -> &ToolVersions {
        &self.versions
    }

    /// Cache identity: everything that changes the output.
    ///
    /// Key material, in order: the prefix, the full HLSL source (via its
    /// SHA-256), the stage, the entry point, the target GLSL version, the dxc
    /// flags, the spirv-cross flags **and the two tool versions**. Dropping any
    /// one of these ships a stale shader after an unrelated-looking change; the
    /// prefix is `v2` because the tuple changed and `v1` entries must not be
    /// readable.
    pub fn cache_key(&self, request: &TranslationRequest<'_>) -> String {
        sha256::hex(cache_key_material(request, &self.versions).as_bytes())
    }

    /// Translates, reusing the cache when a *complete* entry is already present.
    pub fn translate(&self, request: &TranslationRequest<'_>) -> Result<Translation, TranslateError> {
        let key = self.cache_key(request);
        let glsl_path = self.cache_dir.join(format!("{key}.glsl"));
        let spv_path = self.cache_dir.join(format!("{key}.spv"));
        if let Some((glsl, spirv)) = complete_cache_entry(&glsl_path, &spv_path) {
            return Ok(Translation {
                glsl,
                spirv,
                cache_key: key,
                cache_hit: true,
            });
        }

        let mut translation = self.translate_uncached(request)?;
        std::fs::create_dir_all(&self.cache_dir).map_err(|error| {
            io_error(format!("create cache dir {}", self.cache_dir.display()), error)
        })?;
        std::fs::write(&glsl_path, translation.glsl.as_bytes()).map_err(|error| {
            io_error(format!("write cache entry {}", glsl_path.display()), error)
        })?;
        std::fs::write(&spv_path, &translation.spirv).map_err(|error| {
            io_error(format!("write cache entry {}", spv_path.display()), error)
        })?;
        translation.cache_hit = false;
        Ok(translation)
    }

    /// Runs the pipeline unconditionally: dxc -> spirv-val -> spirv-cross.
    ///
    /// The intermediate files are removed on every exit path, including the
    /// rejection paths, so a failing shader leaves no debris in the cache.
    pub fn translate_uncached(
        &self,
        request: &TranslationRequest<'_>,
    ) -> Result<Translation, TranslateError> {
        let key = self.cache_key(request);
        std::fs::create_dir_all(&self.cache_dir).map_err(|error| {
            io_error(format!("create cache dir {}", self.cache_dir.display()), error)
        })?;
        // Unique per *call*, not per process: two threads in one process can
        // translate the same shader concurrently, and with the pid alone they
        // would share `{key}-{pid}.spv` and clobber each other's intermediates.
        let seq = INTERMEDIATE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stem = format!("{key}-{}-{seq}", std::process::id());
        let hlsl_path = self.cache_dir.join(format!("{stem}.hlsl"));
        let spv_path = self.cache_dir.join(format!("{stem}.spv"));
        let glsl_path = self.cache_dir.join(format!("{stem}.glsl"));
        std::fs::write(&hlsl_path, request.source.as_bytes())
            .map_err(|error| io_error(format!("write {}", hlsl_path.display()), error))?;

        let result = self.run_pipeline(request, &key, &hlsl_path, &spv_path, &glsl_path);

        // D4: clean up unconditionally, success or rejection.
        let _ = std::fs::remove_file(&hlsl_path);
        let _ = std::fs::remove_file(&spv_path);
        let _ = std::fs::remove_file(&glsl_path);
        result
    }

    fn run_pipeline(
        &self,
        request: &TranslationRequest<'_>,
        key: &str,
        hlsl_path: &Path,
        spv_path: &Path,
        glsl_path: &Path,
    ) -> Result<Translation, TranslateError> {
        let dxc_args: Vec<String> = vec![
            "-T".to_string(),
            request.stage.dxc_profile().to_string(),
            "-E".to_string(),
            request.entry.to_string(),
        ]
        .into_iter()
        .chain(DXC_FLAGS.iter().map(|flag| flag.to_string()))
        .chain(["-Fo".to_string(), spv_path.display().to_string()])
        .chain([hlsl_path.display().to_string()])
        .collect();
        let dxc = self
            .toolchain
            .run(self.toolchain.dxc(), &dxc_args)
            .map_err(|error| io_error(format!("spawn {}", self.toolchain.dxc().display()), error))?;
        if !dxc.succeeded() {
            return Err(from_dxc(&dxc, request.stage));
        }

        let val_args = vec![spv_path.display().to_string()];
        let validation = self
            .toolchain
            .run(self.toolchain.spirv_val(), &val_args)
            .map_err(|error| {
                io_error(
                    format!("spawn {}", self.toolchain.spirv_val().display()),
                    error,
                )
            })?;
        if !validation.succeeded() {
            return Err(TranslateError::InvalidSpirv {
                exit_code: validation.exit_code,
                diagnostics: validation.diagnostics(),
            });
        }

        let cross_args = vec![
            spv_path.display().to_string(),
            "--version".to_string(),
            request.glsl_version.to_string(),
            "--output".to_string(),
            glsl_path.display().to_string(),
        ];
        let cross = self
            .toolchain
            .run(self.toolchain.spirv_cross(), &cross_args)
            .map_err(|error| {
                io_error(
                    format!("spawn {}", self.toolchain.spirv_cross().display()),
                    error,
                )
            })?;
        if !cross.succeeded() {
            return Err(TranslateError::CrossCompileRejected {
                exit_code: cross.exit_code,
                diagnostics: cross.diagnostics(),
            });
        }

        let glsl = std::fs::read_to_string(glsl_path)
            .map_err(|error| io_error(format!("read {}", glsl_path.display()), error))?;
        let spirv = std::fs::read(spv_path)
            .map_err(|error| io_error(format!("read {}", spv_path.display()), error))?;

        Ok(Translation {
            glsl,
            spirv,
            cache_key: key.to_string(),
            cache_hit: false,
        })
    }
}

/// Cache identity: everything that changes the output.
///
/// Key material, in order: the prefix, the full HLSL source (via its SHA-256),
/// the stage, the entry point, the target GLSL version, the dxc flags, the
/// spirv-cross flags **and the two tool versions**. Dropping any one of these
/// ships a stale shader after an unrelated-looking change; the prefix is `v2`
/// because the tuple changed and `v1` entries must not be readable.
pub fn cache_key_material(
    request: &TranslationRequest<'_>,
    versions: &ToolVersions,
) -> String {
    format!(
        "ow-shader-cache-v2\nsource-sha256={}\nstage={}\nentry={}\nglsl={}\ndxc-flags={}\nspirv-cross-flags=--version {}\n{}",
        sha256::hex(request.source.as_bytes()),
        request.stage.name(),
        request.entry,
        request.glsl_version,
        DXC_FLAGS.join(","),
        request.glsl_version,
        versions.cache_material(),
    )
}

/// Disambiguates intermediate file names between concurrent translations.
static INTERMEDIATE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A cache entry is only usable when it is *complete*: a non-empty GLSL text
/// and a SPIR-V module that still starts with the magic word.
///
/// A zero-length `{key}.glsl` — killed writer, restored CI cache, truncated
/// copy — must never come back as `Ok(Translation { glsl: "" })`, because that
/// hands an empty shader to `glShaderSource`.
fn complete_cache_entry(glsl_path: &Path, spv_path: &Path) -> Option<(String, Vec<u8>)> {
    let glsl = std::fs::read_to_string(glsl_path).ok()?;
    if glsl.trim().is_empty() {
        return None;
    }
    let spirv = std::fs::read(spv_path).ok()?;
    if !spirv.starts_with(&SPIRV_MAGIC) {
        return None;
    }
    Some((glsl, spirv))
}