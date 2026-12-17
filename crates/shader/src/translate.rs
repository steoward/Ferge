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

/// Maps a spawn failure: a tool that vanished after discovery is absence, the
/// documented fallback state, not an anonymous IO error.
fn spawn_error(program: &Path, error: std::io::Error) -> TranslateError {
    if error.kind() == std::io::ErrorKind::NotFound {
        return TranslateError::ToolchainAbsent(MissingToolchain {
            looked_in: program.parent().map(Path::to_path_buf).into_iter().collect(),
            missing: vec![program
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| program.display().to_string())],
        });
    }
    io_error(format!("spawn {}", program.display()), error)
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
        store_cache_entry(
            &glsl_path,
            &translation.glsl,
            &spv_path,
            &translation.spirv,
        )?;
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
            .map_err(|error| spawn_error(self.toolchain.dxc(), error))?;
        if !dxc.succeeded() {
            return Err(from_dxc(&dxc, request.stage));
        }

        let val_args = vec![spv_path.display().to_string()];
        let validation = self
            .toolchain
            .run(self.toolchain.spirv_val(), &val_args)
            .map_err(|error| spawn_error(self.toolchain.spirv_val(), error))?;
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
            .map_err(|error| spawn_error(self.toolchain.spirv_cross(), error))?;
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
    if !is_complete_spirv(&spirv) {
        return None;
    }
    Some((glsl, spirv))
}

/// Stores a cache entry so a reader can never see a half-written pair: both
/// files are written under unique temporary names, the module is moved into
/// place first, and the GLSL text - the marker `complete_cache_entry` looks
/// for first - is committed last.
fn store_cache_entry(
    glsl_path: &Path,
    glsl: &str,
    spv_path: &Path,
    spirv: &[u8],
) -> Result<(), TranslateError> {
    let seq = INTERMEDIATE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let glsl_temp = temporary_path(glsl_path, seq);
    let spv_temp = temporary_path(spv_path, seq);
    let result: Result<(), TranslateError> = (|| {
        std::fs::write(&glsl_temp, glsl.as_bytes())
            .map_err(|error| io_error(format!("write cache entry {}", glsl_temp.display()), error))?;
        std::fs::write(&spv_temp, spirv)
            .map_err(|error| io_error(format!("write cache entry {}", spv_temp.display()), error))?;
        std::fs::rename(&spv_temp, spv_path)
            .map_err(|error| io_error(format!("store cache entry {}", spv_path.display()), error))?;
        std::fs::rename(&glsl_temp, glsl_path)
            .map_err(|error| io_error(format!("store cache entry {}", glsl_path.display()), error))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&glsl_temp);
        let _ = std::fs::remove_file(&spv_temp);
    }
    result
}

fn temporary_path(path: &Path, seq: u64) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{name}.tmp-{}-{seq}", std::process::id()))
}

/// True when `module` is a structurally complete SPIR-V stream: the five-word
/// header, then instructions whose word counts exactly consume the module.
///
/// The magic word alone is not enough - a writer killed mid-flush leaves a
/// prefix that still starts with it - and this walks the instruction stream so
/// a module truncated at any point that is not an instruction boundary is
/// rejected. It does not validate the module (that is `spirv-val`'s job), only
/// that every byte present belongs to a complete instruction.
fn is_complete_spirv(module: &[u8]) -> bool {
    const HEADER_WORDS: usize = 5;
    if !module.starts_with(&SPIRV_MAGIC) || !module.len().is_multiple_of(4) {
        return false;
    }
    let words: Vec<u32> = module
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word))
        .collect();
    if words.len() < HEADER_WORDS {
        return false;
    }
    let mut index = HEADER_WORDS;
    while index < words.len() {
        let word_count = (words[index] >> 16) as usize;
        if word_count == 0 || index + word_count > words.len() {
            return false;
        }
        index += word_count;
    }
    index == words.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_tools::{
        install_cross, install_dxc, install_val, minimal_spirv, scratch, FakeCross, FakeDxc, FakeVal,
    };
    use crate::toolchain::ToolVersions;

    const SOURCE: &str = "float4 PSMain() : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }\n";
    const GLSL: &str = "#version 450\nvoid main() {}\n";

    fn request(source: &str) -> TranslationRequest<'_> {
        TranslationRequest::new(source, Stage::Fragment)
    }

    fn good_dxc(dir: &Path) -> PathBuf {
        install_dxc(
            dir,
            &FakeDxc {
                payload: Some(&minimal_spirv()),
                ..Default::default()
            },
        )
    }

    fn good_val(dir: &Path) -> PathBuf {
        install_val(dir, &FakeVal::default())
    }

    fn good_cross(dir: &Path) -> PathBuf {
        install_cross(
            dir,
            &FakeCross {
                glsl: GLSL,
                ..Default::default()
            },
        )
    }

    fn translator_with_cache(
        dir: &Path,
        cache: PathBuf,
        dxc: PathBuf,
        val: PathBuf,
        cross: PathBuf,
    ) -> Translator {
        Translator::with_versions(
            Toolchain::from_test_paths(dxc, val, cross, dir.join("glslang")),
            cache,
            ToolVersions::default(),
        )
    }

    fn translator(dir: &Path) -> Translator {
        translator_with_cache(
            dir,
            dir.join("cache"),
            good_dxc(dir),
            good_val(dir),
            good_cross(dir),
        )
    }

    #[test]
    fn a_fake_pipeline_produces_glsl_and_serves_it_from_the_cache() {
        let dir = scratch("translate-roundtrip");
        let translator = translator(&dir);
        let request = request(SOURCE);
        let first = translator.translate(&request).expect("first translation");
        assert!(!first.cache_hit);
        assert_eq!(first.glsl, GLSL);
        assert_eq!(first.spirv, minimal_spirv());
        assert_eq!(first.cache_key, translator.cache_key(&request));
        assert!(translator
            .cache_dir()
            .join(format!("{}.glsl", first.cache_key))
            .is_file());

        let second = translator.translate(&request).expect("cached translation");
        assert!(second.cache_hit, "the second call is a cache hit");
        assert_eq!(second.glsl, first.glsl);
        assert_eq!(second.spirv, first.spirv);
    }

    #[test]
    fn garbage_from_dxc_is_a_typed_rejection_with_its_stderr() {
        let dir = scratch("translate-dxc-garbage");
        let dxc = install_dxc(
            &dir,
            &FakeDxc {
                exit: 7,
                stdout: "stdout noise",
                stderr: "dxc exploded",
                ..Default::default()
            },
        );
        let translator =
            translator_with_cache(&dir, dir.join("cache"), dxc, good_val(&dir), good_cross(&dir));
        match translator
            .translate(&request(SOURCE))
            .expect_err("dxc rejects")
        {
            TranslateError::HlslRejected {
                stage,
                exit_code,
                diagnostics,
            } => {
                assert_eq!(stage, Stage::Fragment);
                assert_eq!(exit_code, Some(7));
                assert_eq!(diagnostics, "dxc exploded", "stderr wins over stdout");
            }
            other => panic!("expected HlslRejected, got {other:?}"),
        }
    }

    #[test]
    fn invalid_spirv_is_typed_and_carries_stdout_when_stderr_is_empty() {
        let dir = scratch("translate-val-rejects");
        let val = install_val(
            &dir,
            &FakeVal {
                exit: 9,
                stdout: "spirv-val says no",
                require_input_exists: true,
            },
        );
        let translator = translator_with_cache(
            &dir,
            dir.join("cache"),
            good_dxc(&dir),
            val,
            good_cross(&dir),
        );
        match translator
            .translate(&request(SOURCE))
            .expect_err("spirv-val rejects")
        {
            TranslateError::InvalidSpirv {
                exit_code,
                diagnostics,
            } => {
                assert_eq!(exit_code, Some(9));
                assert_eq!(diagnostics, "spirv-val says no");
            }
            other => panic!("expected InvalidSpirv, got {other:?}"),
        }
    }

    #[test]
    fn a_cross_compile_rejection_is_typed() {
        let dir = scratch("translate-cross-rejects");
        let cross = install_cross(
            &dir,
            &FakeCross {
                exit: 2,
                stderr: "cross exploded",
                ..Default::default()
            },
        );
        let translator = translator_with_cache(
            &dir,
            dir.join("cache"),
            good_dxc(&dir),
            good_val(&dir),
            cross,
        );
        match translator
            .translate(&request(SOURCE))
            .expect_err("spirv-cross rejects")
        {
            TranslateError::CrossCompileRejected {
                exit_code,
                diagnostics,
            } => {
                assert_eq!(exit_code, Some(2));
                assert_eq!(diagnostics, "cross exploded");
            }
            other => panic!("expected CrossCompileRejected, got {other:?}"),
        }
    }

    #[test]
    fn a_tool_missing_mid_chain_is_toolchain_absent_not_io() {
        let dir = scratch("translate-missing-mid-chain");
        // No script at this path: dxc still runs, then spirv-val cannot spawn.
        // A real SDK tool is an `.exe`, so a vanished one is `NotFound`, not a
        // shell that reports a missing command.
        let val = dir.join(if cfg!(windows) {
            "spirv-val.exe"
        } else {
            "spirv-val"
        });
        let translator = translator_with_cache(
            &dir,
            dir.join("cache"),
            good_dxc(&dir),
            val,
            good_cross(&dir),
        );
        match translator
            .translate(&request(SOURCE))
            .expect_err("the chain breaks")
        {
            TranslateError::ToolchainAbsent(missing) => {
                assert!(
                    !missing.looked_in.is_empty(),
                    "the error says where it looked"
                );
                assert!(
                    missing.missing.iter().any(|name| name.contains("val")),
                    "the error names the vanished tool: {missing:?}"
                );
                assert!(missing.to_string().contains("no shader toolchain"));
            }
            other => panic!("expected ToolchainAbsent, got {other:?}"),
        }
    }

    #[test]
    fn cache_paths_with_spaces_reach_the_tools_intact() {
        let base = scratch("translate-paths-spaces");
        let cache_dir = base.join("cache dir with spaces");
        let log = base.join("dxc log.txt");
        let dxc = install_dxc(
            &base,
            &FakeDxc {
                payload: Some(&minimal_spirv()),
                log: Some(&log),
                require_source_exists: true,
                ..Default::default()
            },
        );
        let translator = translator_with_cache(
            &base,
            cache_dir.clone(),
            dxc,
            good_val(&base),
            good_cross(&base),
        );
        let request = request(SOURCE);
        let key = translator.cache_key(&request);
        translator
            .translate(&request)
            .expect("spaces are not a quoting hazard");

        let logged = std::fs::read_to_string(&log).expect("read the argument log");
        let value = |prefix: &str| -> PathBuf {
            let line = logged
                .lines()
                .find(|line| line.starts_with(prefix))
                .unwrap_or_else(|| panic!("{prefix} not logged: {logged}"));
            PathBuf::from(line.trim_start_matches(prefix).trim_end_matches(']'))
        };
        let source = value("SRC=[");
        assert_eq!(source.parent(), Some(cache_dir.as_path()));
        let source_name = source.file_name().unwrap().to_str().unwrap();
        assert!(
            source_name.starts_with(&format!("{key}-{}-", std::process::id())),
            "{source_name}"
        );
        assert!(source_name.ends_with(".hlsl"), "{source_name}");
        let module = value("OUT=[");
        assert_eq!(module.parent(), Some(cache_dir.as_path()));
        assert!(module
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with(".spv"));
    }

    #[test]
    fn cache_paths_with_unicode_reach_the_tools_intact() {
        let base = scratch("translate-paths-unicode");
        let cache_dir = base.join("cache ünïcode dir");
        let dxc = install_dxc(
            &base,
            &FakeDxc {
                payload: Some(&minimal_spirv()),
                require_source_exists: true,
                ..Default::default()
            },
        );
        let val = install_val(
            &base,
            &FakeVal {
                require_input_exists: true,
                ..Default::default()
            },
        );
        let cross = install_cross(
            &base,
            &FakeCross {
                glsl: GLSL,
                require_input_exists: true,
                ..Default::default()
            },
        );
        let translator = translator_with_cache(&base, cache_dir, dxc, val, cross);
        let translation = translator
            .translate(&request(SOURCE))
            .expect("unicode paths survive the tool invocations");
        assert_eq!(translation.glsl, GLSL);
        assert_eq!(translation.spirv, minimal_spirv());
    }

    #[test]
    fn a_truncated_spirv_cache_entry_is_not_a_hit() {
        let dir = scratch("translate-truncated-cache");
        let translator = translator(&dir);
        let request = request(SOURCE);
        let key = translator.cache_key(&request);
        let cache = translator.cache_dir();
        std::fs::create_dir_all(cache).expect("cache dir");
        let glsl_path = cache.join(format!("{key}.glsl"));
        let spv_path = cache.join(format!("{key}.spv"));
        std::fs::write(&glsl_path, GLSL).expect("write glsl");
        let full = minimal_spirv();
        std::fs::write(&spv_path, &full[..4]).expect("write the magic word alone");
        let translation = translator
            .translate(&request)
            .expect("regenerate instead of serving a stub");
        assert!(
            !translation.cache_hit,
            "four magic bytes are not a SPIR-V module"
        );
        assert_eq!(translation.spirv, full);

        // A complete module is a hit: the check rejects truncation, not the cache.
        std::fs::write(&spv_path, &full).expect("write the full module");
        assert!(translator.translate(&request).expect("hit").cache_hit);
    }

    #[test]
    fn a_failed_cache_write_leaves_no_half_entry() {
        let dir = scratch("translate-cache-write-failure");
        let translator = translator(&dir);
        let request = request(SOURCE);
        let key = translator.cache_key(&request);
        let cache = translator.cache_dir();
        std::fs::create_dir_all(cache).expect("cache dir");
        std::fs::create_dir(cache.join(format!("{key}.spv")))
            .expect("a directory where the module goes");
        let error = translator
            .translate(&request)
            .expect_err("the module cannot be stored");
        assert!(matches!(error, TranslateError::Io { .. }), "{error:?}");
        assert!(
            !cache.join(format!("{key}.glsl")).exists(),
            "the GLSL must not be committed before its module"
        );
    }

    #[test]
    fn cache_key_material_is_byte_sensitive_to_the_source() {
        let base = cache_key_material(&request("float4 x;\n"), &ToolVersions::default());
        assert_eq!(
            base,
            cache_key_material(&request("float4 x;\n"), &ToolVersions::default())
        );
        for mutated in [
            "float4 x;",
            "float4 x; \n",
            "float4 x;\r\n",
            "// note\nfloat4 x;\n",
            "float4 x;\n\n",
        ] {
            assert_ne!(
                base,
                cache_key_material(&request(mutated), &ToolVersions::default()),
                "the key hashes the source bytes: {mutated:?}"
            );
        }
    }

    fn material_of(source: &str, stage: Stage, entry: &str, glsl_version: u32) -> String {
        cache_key_material(
            &TranslationRequest {
                source,
                stage,
                entry,
                glsl_version,
            },
            &ToolVersions::default(),
        )
    }

    #[test]
    fn cache_key_material_covers_stage_entry_and_target_version() {
        let source = "float4 PSMain() : SV_Target { return 1; }\n";
        let base = material_of(source, Stage::Fragment, "PSMain", 450);
        assert_ne!(base, material_of(source, Stage::Vertex, "PSMain", 450));
        assert_ne!(base, material_of(source, Stage::Fragment, "PSMainAlt", 450));
        assert_ne!(base, material_of(source, Stage::Fragment, "PSMain", 460));
    }

    #[test]
    fn cache_key_material_names_every_field_in_order() {
        let versions = ToolVersions {
            dxc: "d".to_string(),
            spirv_cross: "c".to_string(),
        };
        let text = cache_key_material(
            &TranslationRequest {
                source: "src",
                stage: Stage::Vertex,
                entry: "VSMain",
                glsl_version: 450,
            },
            &versions,
        );
        assert_eq!(
            text,
            format!(
                "ow-shader-cache-v2\nsource-sha256={}\nstage=vertex\nentry=VSMain\n\
                 glsl=450\ndxc-flags=-spirv,-fvk-use-gl-layout,-O3\n\
                 spirv-cross-flags=--version 450\ndxc=d\nspirv-cross=c\n",
                crate::sha256::hex(b"src")
            )
        );
    }

    #[test]
    fn the_cache_key_is_the_sha256_of_the_material() {
        let dir = scratch("translate-key");
        let translator = translator(&dir);
        let request = request(SOURCE);
        assert_eq!(
            translator.cache_key(&request),
            crate::sha256::hex(
                cache_key_material(&request, translator.versions()).as_bytes()
            )
        );
        assert_eq!(translator.cache_key(&request).len(), 64);
    }

    #[test]
    fn a_cache_entry_needs_a_non_empty_shader_and_a_module() {
        let dir = scratch("translate-cache-entry");
        std::fs::create_dir_all(&dir).expect("dir");
        let glsl = dir.join("entry.glsl");
        let spv = dir.join("entry.spv");
        let full = minimal_spirv();

        std::fs::write(&glsl, GLSL).expect("glsl");
        std::fs::write(&spv, &full).expect("spv");
        assert!(complete_cache_entry(&glsl, &spv).is_some());

        std::fs::write(&glsl, " \n").expect("blank glsl");
        assert!(complete_cache_entry(&glsl, &spv).is_none());

        std::fs::write(&glsl, GLSL).expect("glsl");
        std::fs::write(&spv, &full[..4]).expect("magic only");
        assert!(
            complete_cache_entry(&glsl, &spv).is_none(),
            "a truncated module is not an entry"
        );
    }

    #[test]
    fn spirv_completeness_walks_instructions_not_just_the_magic() {
        let valid = minimal_spirv();
        assert!(is_complete_spirv(&valid));
        assert!(!is_complete_spirv(&[]));
        assert!(!is_complete_spirv(&valid[..4]), "the magic word alone");
        assert!(
            !is_complete_spirv(&valid[..valid.len() - 4]),
            "cut mid-instruction"
        );
        assert!(!is_complete_spirv(&valid[..valid.len() - 1]), "not a whole word");
        let mut wrong_magic = valid.clone();
        wrong_magic[0] = 0;
        assert!(!is_complete_spirv(&wrong_magic));
        let mut zero_count = valid.clone();
        zero_count[20..24].copy_from_slice(&0u32.to_le_bytes());
        assert!(
            !is_complete_spirv(&zero_count),
            "a zero word count cannot advance"
        );
        let mut overrun = valid;
        overrun.extend_from_slice(&0x0002_0000u32.to_le_bytes());
        assert!(
            !is_complete_spirv(&overrun),
            "an instruction may not overrun the module"
        );
    }
}