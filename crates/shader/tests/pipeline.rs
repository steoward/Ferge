//! End-to-end pins for the HLSL -> SPIR-V -> GLSL path.
//!
//! Every test here is a real pipeline run against the checked-in sources: no
//! mocks, no synthetic shader text except the deliberately broken source and
//! the scratch copies used to prove the cache key. When the Vulkan SDK is
//! absent the regeneration half prints a loud skip line and the goldens are
//! still checked for shape; there is no `#[ignore]` anywhere.
//!
//! That default — **absent toolchain means skipped, printed, not failed** — keeps
//! a developer box without the SDK usable, but it also means a bare CI box would
//! report green without running a single pipeline. Set
//! `FERGE_REQUIRE_SHADER_TOOLCHAIN=1` to turn every one of those skips into a
//! panic that names the two ways to point the crate at the tools.

use std::path::{Path, PathBuf};

use ow_shader::golden::{GlslangOnly, GoldenSet, ShaderJob, VerifyOutcome};
use ow_shader::interface::{combined_sampler_name, hlsl_texture_sampler_pairs, is_combined_sampler};
use ow_shader::toolchain::{ToolVersions, Toolchain};
use ow_shader::translate::{cache_key_material, Stage, TranslateError, TranslationRequest, Translator};

/// `crates/shader` -> repository root.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve repository root")
}

fn shader_root() -> PathBuf {
    repo_root().join("shaders")
}

/// A clean scratch directory under `target/`, one per test.
fn scratch(name: &str) -> PathBuf {
    let dir = repo_root().join("target").join("ow-shader-tests").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Whether a missing toolchain must fail the run instead of skipping it.
///
/// `FERGE_REQUIRE_SHADER_TOOLCHAIN=1` is for CI: without it these tests report
/// "skipped" and the suite stays honest on a box with no Vulkan SDK, but a
/// pipeline that never ran is not a pipeline that passed.
fn toolchain_is_required() -> bool {
    std::env::var("FERGE_REQUIRE_SHADER_TOOLCHAIN")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn missing_toolchain(name: &str, missing: &ow_shader::toolchain::MissingToolchain) -> Option<Translator> {
    if toolchain_is_required() {
        panic!(
            "{name}: no shader toolchain on this machine ({missing}), and \
             FERGE_REQUIRE_SHADER_TOOLCHAIN is set. Point the crate at the tools with \
             FERGE_SHADER_TOOLCHAIN=<path to the Vulkan SDK Bin directory> (or without its \
             Bin suffix), or install the SDK so VULKAN_SDK is set."
        );
    }
    println!("SKIP (regeneration only): no shader toolchain on this machine — {missing}");
    None
}

fn translator_or_skip(name: &str) -> Option<Translator> {
    match Translator::discover(scratch(name).join("cache")) {
        Ok(translator) => Some(translator),
        Err(TranslateError::ToolchainAbsent(missing)) => missing_toolchain(name, &missing),
        Err(other) => panic!("unexpected discovery failure: {other}"),
    }
}

fn read_source(job: &ShaderJob) -> String {
    std::fs::read_to_string(&job.source).expect("read HLSL source")
}

#[test]
fn goldens_regenerate_byte_for_byte() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    // Every port in the tree: discovery yields one source per file under
    // `shaders/hlsl/`, and each has a checked-in golden.
    let names: Vec<&str> = set.jobs().iter().map(|job| job.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "DownsampleFragment",
            "FxaaFragment",
            "GroundShadowFragment",
            "GroundShadowVertex",
            "LightingFragment",
            "PbrFragment",
            "PbrVertex",
            "QuadVertex",
            "SkyDomeFragment",
            "SkyDomeVertex",
            "TaaFragment"
        ],
        "the golden set is every port in the tree, sorted"
    );

    // Shape of every golden holds with or without the toolchain.
    for job in set.jobs() {
        let golden = set
            .read_golden(job)
            .expect("read golden")
            .unwrap_or_else(|| panic!("{} has no checked-in golden", job.name));
        assert!(
            !golden.trim().is_empty(),
            "{} golden is empty",
            job.name
        );
        assert!(
            golden.starts_with("#version 450\n"),
            "{} golden must be raw spirv-cross --version 450 output",
            job.name
        );
    }

    let translator = match translator_or_skip("goldens") {
        Some(translator) => translator,
        None => return,
    };

    let mut digests = Vec::new();
    for job in set.jobs() {
        match set.verify(&translator, job).expect("regenerate golden") {
            VerifyOutcome::Match { name, digest } => digests.push(format!("{name}={digest}")),
            VerifyOutcome::Mismatch {
                name,
                golden_digest,
                generated_digest,
            } => panic!(
                "{name} golden is stale: checked-in {golden_digest}, regenerated {generated_digest}"
            ),
            VerifyOutcome::MissingGolden { name, golden } => {
                panic!("{name} has no golden at {}", golden.display())
            }
        }
    }
    println!("golden digests: {}", digests.join(" "));
}

#[test]
fn broken_hlsl_is_rejected_with_dxc_diagnostics() {
    let translator = match translator_or_skip("broken") {
        Some(translator) => translator,
        None => return,
    };
    // A real HLSL defect: `float2 uv = ;` cannot parse.
    let broken = "cbuffer Params : register(b0) { float4 u_color; };\n\
                  float4 PSMain() : SV_Target {\n\
                      float2 uv = ;\n\
                      return u_color + float4(uv, 0.0, 0.0);\n\
                  }\n";
    let error = translator
        .translate(&TranslationRequest::new(broken, Stage::Fragment))
        .expect_err("dxc must refuse broken HLSL");
    match error {
        TranslateError::HlslRejected {
            stage,
            exit_code,
            diagnostics,
        } => {
            assert_eq!(stage, Stage::Fragment);
            assert_ne!(exit_code, Some(0), "a rejection cannot exit 0");
            assert!(
                diagnostics.contains("error"),
                "dxc diagnostics must be carried, got {diagnostics:?}"
            );
        }
        other => panic!("expected HlslRejected, got {other:?}"),
    }

    // D4: a rejection must not leave intermediate files behind.
    //
    // The filter is `-{pid}.` because the scratch directory is shared between
    // test processes. `scratch()` removes the whole directory before each use,
    // so this scan can only see this process's files; the pid filter is a
    // second line of defence, and it is the one that could false-fail if a
    // crashed earlier run left a file for a recycled pid in a directory that
    // survived. Nothing to fix unless that happens.
    let leftovers: Vec<String> = std::fs::read_dir(translator.cache_dir())
        .expect("read cache dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        // `-{pid}-` (not `-{pid}.`): intermediates are numbered per call, so
        // concurrent translations in one process cannot collide.
        .filter(|name| name.contains(&format!("-{}-", std::process::id())))
        .collect();
    assert!(
        leftovers.is_empty(),
        "the rejection path leaked intermediates: {leftovers:?}"
    );
}

#[test]
fn absent_toolchain_is_a_typed_state() {
    // The injected empty PATH: no directories, no SDK roots.
    let error = Toolchain::discover_with(&[], &[]).expect_err("no tools can be found");
    assert!(!error.missing.is_empty(), "missing list must name the tools");
    assert!(error.to_string().contains("no shader toolchain"));

    // The same absence through the pipeline entry point.
    match Translator::discover_with(scratch("absent").join("cache"), &[], &[]) {
        Err(TranslateError::ToolchainAbsent(missing)) => {
            assert!(missing.missing.iter().any(|name| name == "dxc"));
        }
        other => panic!("expected ToolchainAbsent, got {other:?}"),
    }
}

#[test]
fn concurrent_translations_of_the_same_shader_do_not_collide() {
    // Intermediate files are named `{key}-{pid}-{seq}`: the pid alone was not
    // enough, because two threads in one process translate the same shader to
    // the same key. With four threads on one request, every intermediate name
    // must still be private, or the outputs disagree.
    let translator = match translator_or_skip("concurrent") {
        Some(translator) => translator,
        None => return,
    };
    let source = "float4 PSMain(float2 uv : TEXCOORD0) : SV_Target\n{\n    return float4(uv, 0.0, 1.0);\n}\n";
    let outputs: Vec<Result<String, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let translator = &translator;
                scope.spawn(move || {
                    translator
                        .translate_uncached(&TranslationRequest::new(source, Stage::Fragment))
                        .map(|translation| translation.glsl)
                        .map_err(|error| format!("{error:?}"))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("worker did not panic"))
            .collect()
    });
    let first = outputs[0].clone().expect("the first translation succeeds");
    for (index, output) in outputs.iter().enumerate() {
        let glsl = output
            .as_ref()
            .unwrap_or_else(|error| panic!("translation {index} failed: {error}"));
        assert_eq!(glsl, &first, "translation {index} disagreed with the first");
    }
    assert!(first.starts_with("#version 450"), "the output is GLSL 450");
    assert!(first.contains("void main()"), "the output has an entry point");
}

#[test]
fn repeated_translation_is_byte_identical() {
    let translator = match translator_or_skip("cache") {
        Some(translator) => translator,
        None => return,
    };
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let job = set.job("GroundShadowFragment").expect("fragment job");
    let source = read_source(job);
    let request = TranslationRequest::new(&source, job.stage);

    let first = translator.translate(&request).expect("first translation");
    let second = translator.translate(&request).expect("cached translation");
    assert!(!first.cache_hit, "the first call cannot be a cache hit");
    assert!(second.cache_hit, "the second call must come from the cache");
    assert_eq!(first.glsl, second.glsl, "cached GLSL must be byte-identical");
    assert_eq!(first.spirv, second.spirv, "cached SPIR-V must match");
    assert_eq!(first.cache_key, second.cache_key);
}

/// Per port: the file stem, a constant that exists in that source, and a
/// replacement that must change the generated GLSL.
const CONSTANT_EDITS: &[(&str, &str, &str)] = &[
    ("DownsampleFragment", "= 0.25 * (", "= 0.35 * ("),
    ("FxaaFragment", "0.2126", "0.3126"),
    ("GroundShadowFragment", "0.78", "0.88"),
    (
        "GroundShadowVertex",
        "= input.in_uv0 * 2.0 - 1.0;",
        "= input.in_uv0 * 2.5 - 1.0;",
    ),
    ("LightingFragment", "0.12 * occlusion", "0.13 * occlusion"),
    ("PbrFragment", "lerp(256.0, 8.0, roughness)", "lerp(255.0, 8.0, roughness)"),
    ("PbrVertex", "min(x, 127.0) : 0.0);", "min(x, 126.0) : 0.0);"),
    ("QuadVertex", "input.in_position * 0.5 + 0.5", "input.in_position * 0.6 + 0.5"),
    ("SkyDomeFragment", "float a = 2.51;", "float a = 2.61;"),
    (
        "SkyDomeVertex",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
    ("TaaFragment", "0.02 * clip.w", "0.03 * clip.w"),
];

#[test]
fn cache_key_is_source_sensitive_for_every_port() {
    let translator = match translator_or_skip("key") {
        Some(translator) => translator,
        None => return,
    };
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    for (name, constant, replacement) in CONSTANT_EDITS {
        let job = set
            .job(name)
            .unwrap_or_else(|| panic!("{name} is a port with a constant edit"));
        let original = read_source(job);
        assert!(
            original.contains(constant),
            "{name} must still contain {constant:?} for this pin to mean anything"
        );
        let baseline = translator
            .translate(&TranslationRequest::new(&original, job.stage))
            .unwrap_or_else(|error| panic!("{name} baseline: {error}"));

        // (a) A comment-only edit is a different source, so it is a different
        // cache key, but it must not change a single byte of the output.
        let commented = format!("// porting note, no semantic effect\n{original}");
        let commented_request = TranslationRequest::new(&commented, job.stage);
        assert_ne!(
            translator.cache_key(&commented_request),
            baseline.cache_key,
            "{name}: the key is a function of the source text"
        );
        let commented_translation = translator
            .translate(&commented_request)
            .unwrap_or_else(|error| panic!("{name} comment-only: {error}"));
        assert!(
            !commented_translation.cache_hit,
            "{name}: a new source is a new key"
        );
        assert_eq!(
            commented_translation.glsl, baseline.glsl,
            "{name}: a comment cannot change the generated GLSL"
        );

        // (b) A constant edit is a different source and a different output, so
        // a stale cache entry can never be returned for it.
        let edited = original.replacen(constant, replacement, 1);
        assert_ne!(edited, original, "{name}: the edit must apply");
        let edited_request = TranslationRequest::new(&edited, job.stage);
        assert_ne!(
            translator.cache_key(&edited_request),
            baseline.cache_key,
            "{name}: an edited constant must invalidate the key"
        );
        let edited_translation = translator
            .translate(&edited_request)
            .unwrap_or_else(|error| panic!("{name} edited: {error}"));
        assert!(!edited_translation.cache_hit, "{name}: a new key cannot hit");
        assert_ne!(
            edited_translation.glsl, baseline.glsl,
            "{name}: editing a constant must change the generated GLSL"
        );
    }
}

#[test]
fn checked_in_glsl_compiles_with_glslang_when_present() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let glslang = match GlslangOnly::discover() {
        Some(glslang) => glslang,
        None => {
            if toolchain_is_required() {
                panic!(
                    "no glslangValidator on this machine, and FERGE_REQUIRE_SHADER_TOOLCHAIN \
                     is set. Point the crate at the tools with FERGE_SHADER_TOOLCHAIN=<path to \
                     the Vulkan SDK Bin directory>, or install the SDK so VULKAN_SDK is set."
                );
            }
            println!(
                "SKIP (compile check only): no glslangValidator on this machine; \
                 the goldens were still checked for presence and shape above"
            );
            return;
        }
    };
    let scratch = scratch("glslang");
    for job in set.jobs() {
        let golden = set
            .read_golden(job)
            .expect("read golden")
            .unwrap_or_else(|| panic!("{} has no golden", job.name));
        let path = scratch.join(format!("{}.glsl", job.name));
        std::fs::write(&path, golden.as_bytes()).expect("write golden copy");
        let output = glslang.check(&path, job.stage);
        assert!(
            output.succeeded(),
            "{} golden rejected by glslangValidator (-S {}): {}",
            job.name,
            job.stage.glslang_stage(),
            output.diagnostics()
        );
    }
}

#[test]
fn unknown_file_name_is_a_typed_golden_error() {
    let root = scratch("unknown-stage");
    std::fs::create_dir_all(root.join("hlsl")).expect("create hlsl dir");
    std::fs::write(root.join("hlsl/Mystery.hlsl"), "// no stage in the name\n")
        .expect("write source");
    let error = GoldenSet::discover(&root).expect_err("stage is underivable");
    assert_eq!(
        error.to_string(),
        format!(
            "{} does not end in Vertex/Fragment/Compute, so its stage is unknown",
            root.join("hlsl").join("Mystery.hlsl").display()
        )
    );
}

#[test]
fn cache_key_material_covers_the_tool_versions() {
    let source = "float4 PSMain() : SV_Target { return float4(1.0, 1.0, 1.0, 1.0); }\n";
    let request = TranslationRequest::new(source, Stage::Fragment);
    let shipped = ToolVersions {
        dxc: "dxcompiler.dll: 1.9(5399-a107ba61)".to_string(),
        spirv_cross: "spirv-cross vulkan-sdk-1.4.350.0-32-g6c09849f".to_string(),
    };
    let base = cache_key_material(&request, &shipped);
    assert!(
        base.starts_with("ow-shader-cache-v2"),
        "the tuple changed, so old v1 entries must not be readable: {base}"
    );
    assert_eq!(base, cache_key_material(&request, &shipped.clone()));

    let dxc_bumped = ToolVersions {
        dxc: "dxcompiler.dll: 1.10(6000-b6f0d0a1)".to_string(),
        ..shipped.clone()
    };
    assert_ne!(
        base,
        cache_key_material(&request, &dxc_bumped),
        "a Vulkan SDK bump that changes dxc must change the key"
    );
    let cross_bumped = ToolVersions {
        spirv_cross: "spirv-cross vulkan-sdk-1.4.357.0-40-g0a1b2c3d".to_string(),
        ..shipped
    };
    assert_ne!(
        base,
        cache_key_material(&request, &cross_bumped),
        "a spirv-cross bump must change the key"
    );
}

#[test]
fn incomplete_cache_entries_regenerate_instead_of_returning_a_shader() {
    let translator = match translator_or_skip("incomplete") {
        Some(translator) => translator,
        None => return,
    };
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let job = set.job("GroundShadowFragment").expect("fragment job");
    let source = read_source(job);
    let request = TranslationRequest::new(&source, job.stage);
    let warm = translator.translate(&request).expect("warm the cache");
    let key = translator.cache_key(&request);
    let glsl_path = translator.cache_dir().join(format!("{key}.glsl"));
    let spv_path = translator.cache_dir().join(format!("{key}.spv"));

    // (a) A writer was killed before flushing the GLSL: the entry exists and is
    // zero length, which must never be served as `Ok(Translation { glsl: "" })`.
    std::fs::write(&glsl_path, b"").expect("truncate the cached GLSL");
    let after_empty = translator.translate(&request).expect("regenerate");
    assert!(!after_empty.cache_hit, "an empty GLSL entry is not a hit");
    assert_eq!(after_empty.glsl, warm.glsl, "the shader is regenerated");
    assert!(
        !after_empty.glsl.trim().is_empty(),
        "a cache entry must never yield an empty shader"
    );

    // (b) A truncated SPIR-V module: no magic word, so the pair is unusable.
    std::fs::write(&spv_path, b"not a spirv module").expect("truncate the cached SPIR-V");
    let after_truncated = translator.translate(&request).expect("regenerate");
    assert!(!after_truncated.cache_hit, "a truncated SPIR-V entry is not a hit");
    assert!(
        after_truncated.spirv.starts_with(&ow_shader::SPIRV_MAGIC),
        "the regenerated module is real SPIR-V"
    );
}

#[test]
fn combined_sampler_names_are_reconstructed_from_the_hlsl() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let mut checked = 0;
    for job in set.jobs() {
        let golden = set
            .read_golden(job)
            .expect("read golden")
            .unwrap_or_else(|| panic!("{} has no golden", job.name));
        let hlsl = read_source(job);
        let expected: Vec<String> = hlsl_texture_sampler_pairs(&hlsl)
            .into_iter()
            .map(|(texture, sampler)| combined_sampler_name(&texture, &sampler))
            .collect();
        let mut declared: Vec<String> = golden
            .lines()
            .filter(|line| line.trim_start().starts_with("uniform"))
            .flat_map(|line| {
                line.split(|character: char| {
                    !(character.is_ascii_alphanumeric() || character == '_')
                })
            })
            .filter(|token| is_combined_sampler(token))
            .map(|token| token.to_string())
            .collect();
        declared.sort();
        declared.dedup();
        let mut expected_sorted = expected;
        expected_sorted.sort();
        assert_eq!(
            declared, expected_sorted,
            "{}: the combined sampler name must be reconstructible from the HLSL \
             texture and sampler variables",
            job.name
        );
        checked += declared.len();
    }
    assert!(
        checked >= 1,
        "at least one port samples a texture, so this pin is not vacuous"
    );
}