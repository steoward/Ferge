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

use std::collections::{BTreeMap, BTreeSet};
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
            "BrightFragment",
            "CascadeLightingFragment",
            "CopyFragment",
            "DownsampleFragment",
            "FxaaFragment",
            "GeometryFragment",
            "GeometryVertex",
            "GeometryVertexInstanced",
            "GroundShadowFragment",
            "GroundShadowVertex",
            "LightingFragment",
            "ModernPbrFragment",
            "PbrFragment",
            "PbrInstancedVertex",
            "PbrSimpleVertex",
            "PbrVertex",
            "PointShadowFragment",
            "PostFragment",
            "QuadVertex",
            "ShadowFragment",
            "ShadowVertex",
            "ShadowVertexInstanced",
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
    ("BrightFragment", "0.2126", "0.3126"),
    (
        "CascadeLightingFragment",
        "max(0.02, u_cascade_texel[layer])",
        "max(0.03, u_cascade_texel[layer])",
    ),
    // CopyFragment has no numeric literal: its one edit is the sample
    // coordinate, which must still change the generated GLSL.
    ("CopyFragment", "input.v_uv", "input.v_uv * 0.5"),
    ("DownsampleFragment", "= 0.25 * (", "= 0.35 * ("),
    ("FxaaFragment", "0.2126", "0.3126"),
    (
        "GeometryFragment",
        "clamp(surface.r, 0.05, 1.0)",
        "clamp(surface.r, 0.06, 1.0)",
    ),
    ("GeometryVertex", "clamp(index, 0, 63)", "clamp(index, 0, 62)"),
    (
        "GeometryVertexInstanced",
        "abs(determinant) < 1.0e-8",
        "abs(determinant) < 1.0e-7",
    ),
    ("GroundShadowFragment", "0.78", "0.88"),
    (
        "GroundShadowVertex",
        "= input.in_uv0 * 2.0 - 1.0;",
        "= input.in_uv0 * 2.5 - 1.0;",
    ),
    ("LightingFragment", "0.12 * occlusion", "0.13 * occlusion"),
    ("ModernPbrFragment", "0.0035", "0.0036"),
    ("PbrFragment", "lerp(256.0, 8.0, roughness)", "lerp(255.0, 8.0, roughness)"),
    (
        "PbrInstancedVertex",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
    (
        "PbrSimpleVertex",
        "normalize(u_cam_pos - world_pos.xyz)",
        "normalize(u_cam_pos - world_pos.xyz * 0.5)",
    ),
    ("PbrVertex", "min(x, 127.0) : 0.0);", "min(x, 126.0) : 0.0);"),
    // PointShadowFragment's one literal is the alpha; editing it must still
    // change the generated GLSL, so the pin proves the body is really ported.
    (
        "PointShadowFragment",
        "float4(input.position.z, input.position.z, input.position.z, 1.0)",
        "float4(input.position.z, input.position.z, input.position.z, 0.5)",
    ),
    (
        "PostFragment",
        "color / (color + float3(1.0, 1.0, 1.0))",
        "color / (color + float3(1.1, 1.0, 1.0))",
    ),
    ("QuadVertex", "input.in_position * 0.5 + 0.5", "input.in_position * 0.6 + 0.5"),
    // ShadowFragment has no constant at all - its whole body is empty - so the
    // edit inserts the one statement that must still change the generated GLSL.
    // A port that lost the body would translate to the same empty main.
    (
        "ShadowFragment",
        "void PSMain()\n{\n}",
        "void PSMain()\n{\n    discard;\n}",
    ),
    (
        "ShadowVertex",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
    (
        "ShadowVertexInstanced",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
    ("SkyDomeFragment", "float a = 2.51;", "float a = 2.61;"),
    (
        "SkyDomeVertex",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
    ("TaaFragment", "0.02 * view_depth(clip, orthographic)", "0.03 * view_depth(clip, orthographic)"),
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
        assert_eq!(
            original.matches(constant).count(),
            1,
            "{name}: {constant:?} must occur exactly once, or the edit below could \
             change a different occurrence than the one it names"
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
        let mut expected: Vec<String> = hlsl_texture_sampler_pairs(&hlsl)
            .into_iter()
            // A declared-but-unread texture is dropped by dxc and never
            // becomes a combined sampler.
            .filter(|(texture, _)| texture_is_referenced(&hlsl, texture))
            .map(|(texture, sampler)| combined_sampler_name(&texture, &sampler))
            .collect();
        // A texture fetched by integer coordinate has no sampler of its own,
        // and spirv-cross names the combined object after its dummy sampler;
        // a texture that is also queried for its dimensions gets a second,
        // dummy-named object even when it has a real sampler (trap 14).
        expected.extend(
            expected_combined_samplers(&hlsl, &parse_hlsl(&hlsl))
                .into_iter()
                .map(|(combined, _)| combined)
                .filter(|combined| combined.ends_with(DUMMY_SAMPLER)),
        );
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

// ---------------------------------------------------------------------------
// Per-port interface pins
//
// The ground-shadow port has an interface comparison in `ow-render`
// (`hlsl_derived_ground_shadow_declares_the_same_interface`), but every other
// port was guarded only by a digest and by regeneration - and regeneration is a
// self-consistency check: a golden regenerated from a wrong HLSL still matches
// itself. These pins extract the declared interface from all three texts of a
// port (the HLSL source, the checked-in golden and the Rust constant it
// mirrors) and compare them, so a renamed uniform, a moved attribute location
// or a dropped sampler fails here instead of at a driver.
//
// The Rust constant is read out of its source file rather than imported:
// `ow-shader` deliberately has no dependencies, so it cannot depend on
// `ow-render`, and the raw-string literal is exactly the text the engine
// compiles. A renamed or restructured constant fails the lookup loudly.
// ---------------------------------------------------------------------------

/// One port and the Rust constant its HLSL header says it mirrors.
struct PortPin {
    /// File stem shared by `shaders/hlsl/<name>.hlsl` and the golden.
    name: &'static str,
    /// Rust source file, relative to the repository root.
    rust_file: &'static str,
    /// The `&str` constant in that file.
    rust_constant: &'static str,
}

/// Uniforms the renderer injects into a Rust constant before compiling it,
/// keyed by port name.
///
/// `GeometryFragment` mirrors the *assembled* program: `gpu_deferred.rs`'s
/// `geometry_fragment()` is `GEOMETRY_FRAGMENT` plus the detail/wrinkle
/// declarations inserted after `u_surface_map`, and the base literal alone does
/// not even compile. `ow-shader` cannot call the render-side assembly, so the
/// HLSL side is filtered down to the literal's interface for the comparison,
/// and `geometry_injection_matches_the_render_assembly` checks this list
/// against the assembly function itself.
const INJECTED_UNIFORMS: &[(&str, &[&str])] = &[(
    "GeometryFragment",
    &[
        "u_detail_map",
        "u_wrinkle_map",
        "u_has_detail",
        "u_has_wrinkle",
        "u_detail_scale",
        "u_wrinkle_strength",
    ],
)];

/// Vertex attribute locations the renderer binds by name
/// (`GlProgram::from_source_with_attribs`), for ports whose Rust constant
/// declares attributes in an order different from that binding table.
///
/// `parse_glsl` can only see declaration order, and that is the location
/// contract for every other port. The geometry program declares
/// `in_bone_weights`/`in_bone_indices` sixth and seventh but binds them at 7
/// and 8 (locations 6 and 9-12 belong to other streams), so its real table is
/// stated here instead of inferred.
///
/// This table is still a hand copy, but no longer an unchecked one:
/// `attribute_binding_tables_match_the_renderer` reads every
/// `from_source_with_attribs` call out of `gpu_deferred.rs`, fails when a
/// program binds attributes in an order other than declaration order without
/// an entry here, and compares each pinned entry with the renderer's table.
const ATTRIBUTE_BINDINGS: &[(&str, &[(u32, &str)])] = &[
    (
        "GeometryVertex",
        &[
            (0, "in_position"),
            (1, "in_normal"),
            (2, "in_color"),
            (3, "in_uv0"),
            (4, "in_tangent"),
            (5, "in_bitangent"),
            (7, "in_bone_weights"),
            (8, "in_bone_indices"),
        ],
    ),
    (
        // The assembled shadow variant declares in_position first and the
        // instance columns after it, but the host binds them at 9..12.
        "ShadowVertexInstanced",
        &[
            (0, "in_position"),
            (9, "in_instance_col0"),
            (10, "in_instance_col1"),
            (11, "in_instance_col2"),
            (12, "in_instance_col3"),
        ],
    ),
    (
        // The assembled G-buffer variant adds the current-instance columns at
        // 9..12 and the previous-instance columns at 6 and 13..15 to the base
        // table.
        "GeometryVertexInstanced",
        &[
            (0, "in_position"),
            (1, "in_normal"),
            (2, "in_color"),
            (3, "in_uv0"),
            (4, "in_tangent"),
            (5, "in_bitangent"),
            (6, "in_previous_instance_col0"),
            (7, "in_bone_weights"),
            (8, "in_bone_indices"),
            (9, "in_instance_col0"),
            (10, "in_instance_col1"),
            (11, "in_instance_col2"),
            (12, "in_instance_col3"),
            (13, "in_previous_instance_col1"),
            (14, "in_previous_instance_col2"),
            (15, "in_previous_instance_col3"),
        ],
    ),
];

/// HLSL packing members, keyed by port, that round a cbuffer to a 16-byte
/// multiple and have no Rust twin.
///
/// The `#version 130` constants declare loose uniforms rather than a std140
/// block, so the rounding is the renderer's block layout, not a shader member -
/// `DOWNSAMPLE_PARAMS_BLOCK` in `shader.rs` names `_downsample_pad0` and
/// `downsample_params_bytes` leaves it zero. The golden still carries the pad,
/// so it is compared exactly against the HLSL, and only the golden-vs-Rust
/// comparison drops it. Every port not listed here must have no pad at all.
const PADDING_MEMBERS: &[(&str, &[&str])] = &[
    ("DownsampleFragment", &["_downsample_pad0"]),
    ("SkyDomeFragment", &["_sky_pad0"]),
];

/// HLSL fragment output field names by attachment location, for ports whose
/// fragment stage returns a struct.
///
/// The golden renames every attachment `out_var_<SEMANTIC>` and a
/// `#version 130` constant addresses attachments positionally (`gl_FragData[N]`
/// or one `FragColor`), so neither text carries the HLSL field name. Without
/// this table, swapping two same-typed fields (`color`/`next_position`) changes
/// only the HLSL names and nothing fails.
const HLSL_FRAGMENT_OUTPUT_NAMES: &[(&str, &[(u32, &str)])] = &[
    (
        "GeometryFragment",
        &[(0, "target0"), (1, "target1"), (2, "target2"), (3, "target3")],
    ),
    (
        "TaaFragment",
        &[(0, "color"), (1, "next_position"), (2, "accumulation")],
    ),
];

/// Fragment ports with no render target at all.
///
/// A fragment stage normally returns at least one `SV_Target`, which
/// `assert_port_interface` pins as the unnamed scalar return. The depth-only
/// shadow fragment writes nothing: its only output is the depth attachment,
/// which is not a colour target and does not appear in the interface. This
/// table states that shape explicitly instead of relaxing the one-target check
/// for every port.
const DEPTH_ONLY_FRAGMENTS: &[&str] = &["ShadowFragment"];

/// Every port whose Rust source is stable, mapped to the constant it mirrors.
///
/// `PbrVertex` mirrors `MODERN_PBR_VERTEX_SHADER` in `pbr_pipeline.rs`, and
/// `ModernPbrFragment` mirrors the other half of that pair,
/// `MODERN_PBR_FRAGMENT_SHADER`; `PbrFragment` is the older forward port - its
/// seven varyings are `PBR_FRAGMENT_SHADER`'s, not the modern pipeline's eight.
const PORT_INTERFACE_PINS: &[PortPin] = &[
    PortPin {
        name: "GroundShadowVertex",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "GROUND_SHADOW_VERTEX_SHADER",
    },
    PortPin {
        name: "GroundShadowFragment",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "GROUND_SHADOW_FRAGMENT_SHADER",
    },
    PortPin {
        name: "SkyDomeVertex",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "SKY_DOME_VERTEX_SHADER",
    },
    PortPin {
        name: "SkyDomeFragment",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "SKY_DOME_FRAGMENT_SHADER",
    },
    PortPin {
        name: "QuadVertex",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "QUAD_VERTEX",
    },
    PortPin {
        name: "DownsampleFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "DOWNSAMPLE_FRAGMENT",
    },
    PortPin {
        name: "FxaaFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "FXAA_FRAGMENT",
    },
    PortPin {
        name: "GeometryVertex",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "GEOMETRY_VERTEX",
    },
    PortPin {
        // The base literal; `INJECTED_UNIFORMS` carries the assembly on top.
        name: "GeometryFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "GEOMETRY_FRAGMENT",
    },
    PortPin {
        name: "TaaFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "TAA_FRAGMENT",
    },
    PortPin {
        name: "LightingFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "LIGHTING_FRAGMENT",
    },
    PortPin {
        // The assembled program itself: the pin re-evaluates
        // `cascade_lighting_fragment()` from gpu_deferred.rs.
        name: "CascadeLightingFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "cascade_lighting_fragment",
    },
    PortPin {
        name: "PbrVertex",
        rust_file: "crates/render/src/pbr_pipeline.rs",
        rust_constant: "MODERN_PBR_VERTEX_SHADER",
    },
    PortPin {
        name: "ModernPbrFragment",
        rust_file: "crates/render/src/pbr_pipeline.rs",
        rust_constant: "MODERN_PBR_FRAGMENT_SHADER",
    },
    PortPin {
        name: "PbrFragment",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "PBR_FRAGMENT_SHADER",
    },
    PortPin {
        name: "PbrSimpleVertex",
        rust_file: "crates/render/src/shader.rs",
        rust_constant: "PBR_VERTEX_SHADER",
    },
    PortPin {
        // The assembled program itself: the pin re-evaluates
        // `instanced_pbr_vertex_source()` from prologue/src/render.rs. Its
        // base literal `PBR_VERTEX_SHADER` is imported from ow-render, so
        // `ASSEMBLED_SOURCES` names the file that defines it.
        name: "PbrInstancedVertex",
        rust_file: "prologue/src/render.rs",
        rust_constant: "instanced_pbr_vertex_source",
    },
    PortPin {
        name: "PostFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "POST_FRAGMENT",
    },
    PortPin {
        name: "BrightFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "BRIGHT_FRAGMENT",
    },
    PortPin {
        name: "CopyFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "COPY_FRAGMENT",
    },
    PortPin {
        // The depth-only fragment stage: its interface is empty on all three
        // texts, and `DEPTH_ONLY_FRAGMENTS` records the missing render target.
        name: "ShadowFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "SHADOW_FRAGMENT",
    },
    PortPin {
        // The point (cube) shadow fragment: one SV_Target and the builtin
        // SV_Position (gl_FragCoord), which is not a varying.
        name: "PointShadowFragment",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "POINT_SHADOW_FRAGMENT",
    },
    PortPin {
        // The base literal; `shadow_vertex_instanced()` assembles the
        // instanced variant on top by string replacement.
        name: "ShadowVertex",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "SHADOW_VERTEX",
    },
    PortPin {
        // The assembled program itself: the pin re-evaluates
        // `shadow_vertex_instanced()` from gpu_deferred.rs.
        name: "ShadowVertexInstanced",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "shadow_vertex_instanced",
    },
    PortPin {
        // The assembled program itself: the pin re-evaluates
        // `geometry_vertex_instanced()` from gpu_deferred.rs.
        name: "GeometryVertexInstanced",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "geometry_vertex_instanced",
    },
];

/// One stage's declared interface, canonicalised to GLSL type names so the
/// HLSL, the golden and the Rust constant are comparable.
#[derive(Debug, Default, PartialEq, Eq)]
struct Interface {
    /// Vertex attributes as `(location, name, type)`. Only the HLSL and the
    /// Rust constant share names; `spirv-cross` derives `in_var_<SEMANTIC>`.
    attributes: Vec<(u32, String, String)>,
    /// Block members and loose uniforms in declaration order (the std140 byte
    /// layout), each with the matrix layout qualifier the source wrote.
    uniforms: Vec<Member>,
    /// Samplers as `(texture name, combined name, type)`. The texture name is
    /// the HLSL/Rust variable, the combined name exists only in the golden, and
    /// each source fills only the fields it has.
    samplers: Vec<(String, String, String)>,
    /// Non-attribute stage inputs (varyings) as `(location, name, type)`.
    inputs: Vec<(u32, String, String)>,
    /// Stage outputs as `(location, name, type)`: varyings for a vertex stage,
    /// render targets for a fragment stage.
    outputs: Vec<(u32, String, String)>,
    /// Uniform blocks as `(instance, binding)`.
    blocks: Vec<(String, u32)>,
}

/// One block member or loose uniform: name, GLSL type and the matrix layout
/// qualifier the source wrote (`None` when it wrote none).
///
/// The qualifier is kept instead of dropped: `spirv-cross` prints the
/// transpose of the storage layout because it also moves the vector to the
/// left of every matrix product (shaders/README.md trap 2), and that flip is
/// only checkable if both sides carry the qualifier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    name: String,
    ty: String,
    /// `Some` only when the source spells `row_major`/`column_major`; an
    /// omitted qualifier means column-major in both HLSL and GLSL.
    written: Option<MatrixLayout>,
}

/// The storage layout a matrix member declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatrixLayout {
    ColumnMajor,
    RowMajor,
}

impl MatrixLayout {
    /// The qualifier `spirv-cross` prints for this storage layout.
    fn lowered(self) -> Self {
        match self {
            MatrixLayout::ColumnMajor => MatrixLayout::RowMajor,
            MatrixLayout::RowMajor => MatrixLayout::ColumnMajor,
        }
    }
}

impl Member {
    /// The effective layout: an omitted qualifier is column-major.
    fn layout(&self) -> MatrixLayout {
        self.written.unwrap_or(MatrixLayout::ColumnMajor)
    }

    /// Whether the type is a matrix (possibly an array of them).
    fn is_matrix(&self) -> bool {
        let base = self.ty.split('[').next().unwrap_or_default();
        base.starts_with("mat") || (base.starts_with("float") && base.contains('x'))
    }
}

/// The GLSL spelling of a type, with its array suffix kept.
///
/// HLSL and GLSL name the same types differently (`float4x4`/`mat4`,
/// `float3`/`vec3`); the golden is already GLSL, so HLSL is mapped onto it.
fn canonical_type(raw: &str) -> String {
    let raw = raw.trim();
    let (base, suffix) = match raw.find('[') {
        Some(open) => (&raw[..open], &raw[open..]),
        None => (raw, ""),
    };
    let base = match base {
        "float" => "float",
        "int" => "int",
        "uint" => "uint",
        "bool" => "bool",
        "float2" => "vec2",
        "float3" => "vec3",
        "float4" => "vec4",
        "int2" => "ivec2",
        "int3" => "ivec3",
        "int4" => "ivec4",
        "uint2" => "uvec2",
        "uint3" => "uvec3",
        "uint4" => "uvec4",
        "float2x2" => "mat2",
        "float3x3" => "mat3",
        "float4x4" => "mat4",
        other => other,
    };
    format!("{base}{suffix}")
}

/// Removes `//` comments (the sources have no block comments or strings).
fn strip_line_comments(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.find("//") {
            Some(start) => &line[..start],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The last identifier in a declaration (`Texture2D<float4> u_source` ->
/// `u_source`).
fn last_identifier(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end > 0 && !(bytes[end - 1].is_ascii_alphanumeric() || bytes[end - 1] == b'_') {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    if start == end {
        None
    } else {
        Some(text[start..end].to_string())
    }
}

/// The `N` of `register(tN)` / `register(bN)` when the register class matches.
fn register_index(text: &str, kind: char) -> Option<u32> {
    let open = text.find("register(")?;
    let rest = &text[open + "register(".len()..];
    let mut characters = rest.chars();
    if characters.next()? != kind {
        return None;
    }
    let digits: String = characters.take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Splits `name[4]` into `("name", "[4]")`.
fn split_array(declarator: &str) -> Option<(String, String)> {
    let declarator = declarator.trim();
    match declarator.find('[') {
        Some(open) => {
            let close = declarator[open..].find(']')? + open;
            Some((
                declarator[..open].trim().to_string(),
                declarator[open..=close].to_string(),
            ))
        }
        None => {
            if declarator.is_empty() {
                None
            } else {
                Some((declarator.to_string(), String::new()))
            }
        }
    }
}

/// The `row_major`/`column_major` qualifier written on a declaration line.
///
/// It appears as a bare HLSL keyword and inside a GLSL `layout(...)` group, so
/// the whole line is scanned before any layout prefix is stripped.
fn written_layout(line: &str) -> Option<MatrixLayout> {
    let mut layout = None;
    for token in line.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_')) {
        match token {
            "row_major" => layout = Some(MatrixLayout::RowMajor),
            "column_major" => layout = Some(MatrixLayout::ColumnMajor),
            _ => {}
        }
    }
    layout
}

/// A `logical type name;` member line inside a cbuffer or a uniform block.
fn parse_member(line: &str) -> Option<Member> {
    let written = written_layout(line);
    let line = strip_layout_prefix(line).trim_end_matches(';').trim();
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let mut start = 0;
    while start < tokens.len()
        && matches!(
            tokens[start],
            "column_major" | "row_major" | "static" | "const" | "uniform" | "highp" | "mediump" | "lowp"
        )
    {
        start += 1;
    }
    if tokens.len() < start + 2 {
        return None;
    }
    let (name, array) = split_array(&tokens[start + 1..].join(" "))?;
    Some(Member {
        name,
        ty: canonical_type(&format!("{}{array}", tokens[start])),
        written,
    })
}

/// One field of an HLSL struct.
struct HlslField {
    location: Option<u32>,
    name: String,
    ty: String,
    semantic: String,
}

fn parse_hlsl_field(line: &str) -> Option<HlslField> {
    let mut rest = line;
    let mut location = None;
    while let Some(start) = rest.find("[[") {
        let end = rest[start..].find("]]")? + start + 2;
        let annotation = &rest[start + 2..end - 2];
        if let Some(inner) = annotation.strip_prefix("vk::location(") {
            location = inner.trim_end_matches(')').trim().parse().ok();
        }
        rest = &rest[end..];
    }
    let (declaration, semantic) = rest.split_once(':')?;
    let tokens: Vec<&str> = declaration.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    Some(HlslField {
        location,
        name: tokens[tokens.len() - 1].to_string(),
        ty: canonical_type(tokens[0]),
        semantic: semantic.trim().trim_end_matches(';').trim().to_string(),
    })
}

/// The location a varying semantic occupies after the lowering.
fn semantic_index(semantic: &str) -> u32 {
    semantic
        .strip_prefix("TEXCOORD")
        .and_then(|index| index.parse().ok())
        .unwrap_or(0)
}

/// The location an output semantic occupies, or `None` for builtins.
fn output_location(semantic: &str) -> Option<u32> {
    if semantic == "SV_Target" {
        return Some(0);
    }
    if let Some(index) = semantic.strip_prefix("SV_Target") {
        return index.parse().ok();
    }
    if let Some(index) = semantic.strip_prefix("TEXCOORD") {
        return index.parse().ok();
    }
    None
}

/// The interface of one HLSL stage.
fn parse_hlsl(source: &str) -> Interface {
    enum Block {
        Cbuffer,
        Struct { input: bool },
    }

    let text = strip_line_comments(source);
    let mut interface = Interface::default();
    let mut textures: Vec<(u32, String, String)> = Vec::new();
    let mut sampler_states: Vec<(u32, String)> = Vec::new();
    let mut block: Option<Block> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(current) = block.as_ref() {
            if line.starts_with('}') {
                block = None;
                continue;
            }
            if line.starts_with('{') {
                continue;
            }
            match current {
                Block::Cbuffer => {
                    if let Some(member) = parse_member(line) {
                        interface.uniforms.push(member);
                    }
                }
                Block::Struct { input } => {
                    if let Some(field) = parse_hlsl_field(line) {
                        if let Some(location) = field.location {
                            interface.attributes.push((location, field.name, field.ty));
                        } else if *input && !field.semantic.starts_with("SV_") {
                            // A builtin input (`SV_Position` for gl_FragCoord)
                            // has no varying location and no GLSL declaration.
                            interface
                                .inputs
                                .push((semantic_index(&field.semantic), field.name, field.ty));
                        } else if let Some(location) = output_location(&field.semantic) {
                            interface.outputs.push((location, field.name, field.ty));
                        }
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("cbuffer ") {
            let name = rest.split_whitespace().next().unwrap_or_default().to_string();
            let binding = register_index(rest, 'b').unwrap_or(0);
            interface.blocks.push((name, binding));
            block = Some(Block::Cbuffer);
            continue;
        }
        if let Some(rest) = line.strip_prefix("struct ") {
            let name = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            block = Some(Block::Struct {
                input: name.contains("input"),
            });
            continue;
        }
        if line.starts_with("Texture2D") || line.starts_with("TextureCube") {
            // `Texture2DArray` starts with `Texture2D`: the array check must
            // come first or an array sampler is pinned as a plain 2D one.
            let ty = if line.starts_with("TextureCube") {
                "samplerCube"
            } else if line.starts_with("Texture2DArray") {
                "sampler2DArray"
            } else {
                "sampler2D"
            };
            let declaration = line.split_once(':').map(|(d, _)| d).unwrap_or(line);
            if let (Some(name), Some(slot)) = (last_identifier(declaration), register_index(line, 't'))
            {
                textures.push((slot, name, ty.to_string()));
            }
            continue;
        }
        if line.starts_with("SamplerState") {
            let declaration = line.split_once(':').map(|(d, _)| d).unwrap_or(line);
            if let Some(name) = last_identifier(declaration) {
                if let Some(slot) = register_index(line, 's') {
                    sampler_states.push((slot, name));
                }
            }
            continue;
        }
        // `float4 PSMain(...) : SV_Target` - a scalar return target. A struct
        // return carries its targets on the struct fields instead.
        if let Some((declaration, semantic)) = line.split_once(':') {
            if declaration.contains("PSMain(") {
                let semantic = semantic.trim().trim_end_matches(';').trim();
                if let (Some(ty), Some(location)) = (
                    declaration.split_whitespace().next().map(canonical_type),
                    output_location(semantic),
                ) {
                    // A scalar return target has no variable name; the semantic
                    // is the only identity it has.
                    interface.outputs.push((location, semantic.to_string(), ty));
                }
            }
        }
    }

    for (slot, texture, ty) in textures {
        if let Some((_, sampler)) = sampler_states.iter().find(|(index, _)| *index == slot) {
            let combined = combined_sampler_name(&texture, sampler);
            interface.samplers.push((texture, combined, ty));
        } else {
            // A texture fetched by integer coordinate (`texelFetch`/`Load`)
            // needs no sampler, so the HLSL declares none; spirv-cross still
            // has to build a GLSL combined object and names it after its
            // dummy sampler (shaders/README.md trap 11).
            let combined = combined_sampler_name(&texture, DUMMY_SAMPLER);
            interface.samplers.push((texture, combined, ty));
        }
    }
    interface.attributes.sort_by_key(|(location, _, _)| *location);
    interface.inputs.sort_by_key(|(location, _, _)| *location);
    interface.outputs.sort_by_key(|(location, _, _)| *location);
    interface
}

/// The kind of a GLSL interface declaration.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclKind {
    In,
    Out,
    Attribute,
    Varying,
}

/// One `in`/`out` declaration, before locations are assigned.
struct GlslDecl {
    name: String,
    ty: String,
    location: Option<u32>,
}

/// Merges a declaration into a list keyed by name.
///
/// The Rust constants declare the same attribute twice, once per `#ifdef`
/// branch (`layout(location = 0) in ...` and `in ...`); the located form wins
/// and the type must agree.
fn merge_decl(declarations: &mut Vec<GlslDecl>, declaration: GlslDecl) {
    if let Some(existing) = declarations
        .iter_mut()
        .find(|existing| existing.name == declaration.name)
    {
        assert_eq!(
            existing.ty, declaration.ty,
            "{} is declared with two types",
            declaration.name
        );
        if existing.location.is_none() {
            existing.location = declaration.location;
        }
    } else {
        declarations.push(declaration);
    }
}

/// `spirv-cross`'s stand-in sampler name for a texture fetched by integer
/// coordinate (`texelFetch`/`Load`), which needs no `SamplerState`.
const DUMMY_SAMPLER: &str = "SPIRV_Cross_DummySampler";

/// Textures the HLSL reads without a sampler: `GetDimensions` (`textureSize`)
/// and `Load` (`texelFetch`).
///
/// A samplerless image operation still needs a GLSL combined object, so
/// `spirv-cross` invents one named after its dummy sampler. A texture that is
/// BOTH sampled and queried therefore appears twice in the golden - once with
/// its real sampler and once with the dummy (shaders/README.md traps 11 and
/// 14) - while [`parse_hlsl`] still reports it once, as a texture with one
/// real pair.
fn samplerless_textures(hlsl_source: &str) -> BTreeSet<String> {
    let text = strip_line_comments(hlsl_source);
    let mut textures = BTreeSet::new();
    for operation in [".GetDimensions(", ".Load("] {
        let mut rest = text.as_str();
        while let Some(open) = rest.find(operation) {
            let name: String = rest[..open]
                .chars()
                .rev()
                .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            if !name.is_empty() {
                textures.insert(name);
            }
            rest = &rest[open + operation.len()..];
        }
    }
    textures
}

/// Every combined sampler name a port's golden must declare: the real
/// texture/sampler pair for each HLSL texture, plus the dummy object whenever
/// the texture is also read without a sampler.
fn expected_combined_samplers(hlsl_source: &str, hlsl: &Interface) -> Vec<(String, String)> {
    let queried = samplerless_textures(hlsl_source);
    let mut combined = Vec::new();
    for (texture, real, ty) in &hlsl.samplers {
        // A texture that is declared but never read is eliminated by dxc, so
        // it is not part of the compiled interface: the cascade lighting
        // variant keeps the base's `u_shadow_map` declaration but samples only
        // the array (shaders/README.md trap 11).
        if !texture_is_referenced(hlsl_source, texture) {
            continue;
        }
        combined.push((real.clone(), ty.clone()));
        // An unpaired texture's `real` name IS the dummy one; do not list it twice.
        if queried.contains(texture) && !real.ends_with(DUMMY_SAMPLER) {
            combined.push((combined_sampler_name(texture, DUMMY_SAMPLER), ty.clone()));
        }
    }
    combined
}

/// Whether an HLSL texture is actually read, not merely declared.
///
/// Its declaration is one occurrence of the identifier; every use (a
/// `Sample`, `Load` or `GetDimensions` call) adds one. dxc eliminates a
/// declared-but-unused texture, so it is not part of the compiled interface
/// even though the source declares it.
fn texture_is_referenced(hlsl_source: &str, texture: &str) -> bool {
    let text = strip_line_comments(hlsl_source);
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut occurrences = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            if &text[start..index] == texture {
                occurrences += 1;
            }
        } else {
            index += 1;
        }
    }
    occurrences > 1
}

/// The `N` of `key = N` inside a `layout(...)` qualifier.
fn layout_value(line: &str, key: &str) -> Option<u32> {
    let open = line.find("layout(")?;
    let close = line[open..].find(')')? + open;
    let group = &line[open + "layout(".len()..close];
    for part in group.split(',') {
        if let Some((name, value)) = part.split_once('=') {
            if name.trim() == key {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

/// Drops a leading `layout(...)` qualifier.
fn strip_layout_prefix(line: &str) -> &str {
    let mut rest = line.trim_start();
    while rest.starts_with("layout") {
        match rest.find(')') {
            Some(close) => rest = rest[close + 1..].trim_start(),
            None => return rest,
        }
    }
    rest
}

/// Net `{` minus `}` on one line.
fn brace_delta(line: &str) -> i32 {
    line.chars().fold(0, |depth, character| match character {
        '{' => depth + 1,
        '}' => depth - 1,
        _ => depth,
    })
}

/// The uniform block being scanned: instance name, binding point and members.
type UniformBlockState = (String, Option<u32>, Vec<Member>);

/// The interface of one GLSL text (a golden or a Rust constant).
fn parse_glsl(source: &str, stage: Stage) -> Interface {
    let text = strip_line_comments(source);
    let mut interface = Interface::default();
    let mut block: Option<UniformBlockState> = None;
    let mut declarations: Vec<(DeclKind, GlslDecl)> = Vec::new();
    let mut depth = 0i32;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((instance, binding, members)) = block.as_mut() {
            if line.starts_with('}') {
                let closed = line
                    .trim_start_matches('}')
                    .trim()
                    .trim_end_matches(';')
                    .trim();
                if !closed.is_empty() {
                    *instance = closed.to_string();
                }
                interface.blocks.push((instance.clone(), binding.unwrap_or(0)));
                interface.uniforms.append(members);
                block = None;
            } else if !line.starts_with('{') {
                if let Some(member) = parse_member(line) {
                    members.push(member);
                }
            }
            continue;
        }
        if depth > 0 {
            depth += brace_delta(line);
            continue;
        }
        if line.contains("uniform type_") {
            block = Some((String::new(), layout_value(line, "binding"), Vec::new()));
            continue;
        }
        let location = layout_value(line, "location");
        let written = written_layout(line);
        let declaration = strip_layout_prefix(line);
        if let Some(rest) = declaration.strip_prefix("uniform ") {
            if let Some((ty, declarator)) = rest.trim_end_matches(';').trim().split_once(' ') {
                if let Some((name, array)) = split_array(declarator) {
                    let ty = canonical_type(&format!("{ty}{array}"));
                    if ty.starts_with("sampler") {
                        // In a golden this name is already the combined
                        // `spirv-cross` name; in a Rust constant it is the
                        // texture variable. Both fields carry it so each
                        // comparison reads the one that is meaningful there.
                        interface.samplers.push((name.clone(), name, ty));
                    } else {
                        interface.uniforms.push(Member { name, ty, written });
                    }
                }
            }
        } else if let Some((kind, declaration)) = parse_glsl_declaration(declaration, location) {
            declarations.push((kind, declaration));
        }
        depth += brace_delta(line);
        depth = depth.max(0);
    }

    let mut attributes: Vec<GlslDecl> = Vec::new();
    let mut inputs: Vec<GlslDecl> = Vec::new();
    let mut outputs: Vec<GlslDecl> = Vec::new();
    for (kind, declaration) in declarations {
        match kind {
            DeclKind::Attribute => merge_decl(&mut attributes, declaration),
            DeclKind::In => match stage {
                Stage::Vertex => merge_decl(&mut attributes, declaration),
                _ => merge_decl(&mut inputs, declaration),
            },
            DeclKind::Out => merge_decl(&mut outputs, declaration),
            DeclKind::Varying => match stage {
                Stage::Vertex => merge_decl(&mut outputs, declaration),
                _ => merge_decl(&mut inputs, declaration),
            },
        }
    }

    // Without an explicit location, the declaration order is the contract: the
    // GLSL 130 host links by name, and the HLSL port assigns TEXCOORDn in the
    // same order.
    let located = |declarations: Vec<GlslDecl>| -> Vec<(u32, String, String)> {
        let mut located: Vec<(u32, String, String)> = declarations
            .into_iter()
            .enumerate()
            .map(|(index, declaration)| {
                (
                    declaration.location.unwrap_or(index as u32),
                    declaration.name,
                    declaration.ty,
                )
            })
            .collect();
        located.sort_by_key(|(location, _, _)| *location);
        located
    };
    interface.attributes = {
        let mut attributes: Vec<(u32, String, String)> = attributes
            .into_iter()
            .enumerate()
            .map(|(index, declaration)| {
                (
                    declaration.location.unwrap_or(index as u32),
                    declaration.name,
                    declaration.ty,
                )
            })
            .collect();
        attributes.sort_by_key(|(location, _, _)| *location);
        attributes
    };
    interface.inputs = located(inputs);
    interface.outputs = located(outputs);

    // `#version 130` has no `out` declarations for a multi-target fragment
    // shader: TAA writes gl_FragData[0] and [1], and the attachment index lives
    // only in the write. Recover it so the set is still comparable.
    if stage == Stage::Fragment && interface.outputs.is_empty() {
        let mut indices: Vec<u32> = Vec::new();
        let mut rest = text.as_str();
        while let Some(open) = rest.find("gl_FragData[") {
            let after = &rest[open + "gl_FragData[".len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(index) = digits.parse() {
                indices.push(index);
            }
            rest = after;
        }
        indices.sort_unstable();
        indices.dedup();
        interface.outputs = indices
            .into_iter()
            .map(|index| (index, format!("gl_FragData[{index}]"), "vec4".to_string()))
            .collect();
    }

    interface
}

/// Parses `in vec3 name;` / `out vec4 name;` / `attribute ...` / `varying ...`.
fn parse_glsl_declaration(line: &str, location: Option<u32>) -> Option<(DeclKind, GlslDecl)> {
    let line = line.trim_end_matches(';').trim();
    let (kind, rest) = if let Some(rest) = line.strip_prefix("in ") {
        (DeclKind::In, rest)
    } else if let Some(rest) = line.strip_prefix("attribute ") {
        (DeclKind::Attribute, rest)
    } else if let Some(rest) = line.strip_prefix("out ") {
        (DeclKind::Out, rest)
    } else {
        (DeclKind::Varying, line.strip_prefix("varying ")?)
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let (name, array) = split_array(&tokens[1..].join(" "))?;
    Some((
        kind,
        GlslDecl {
            name,
            ty: canonical_type(&format!("{}{array}", canonical_type(tokens[0]))),
            location,
        },
    ))
}

/// A shipped program the renderer assembles at runtime from a base literal.
///
/// `ow-shader` cannot call `ow-render`, so the pin re-evaluates the generator's
/// `.replace` chain from the `gpu_deferred.rs` source text: the same base
/// literal, the same replacements, in the same order. A generator edit this
/// evaluator cannot resolve fails the pin loudly instead of comparing stale
/// text.
struct AssembledSource {
    /// The expression the renderer uses, as the pin names it.
    expression: &'static str,
    /// The function whose `.replace` chain builds the program.
    generator: &'static str,
    /// The literal the chain starts from.
    base: &'static str,
    /// File that defines `base` when the generator's own file only imports it
    /// (`prologue/src/render.rs` imports `PBR_VERTEX_SHADER` from ow-render);
    /// `None` when `base` is a constant in the generator's file.
    base_file: Option<&'static str>,
}

/// Every assembled program that has an HLSL port.
const ASSEMBLED_SOURCES: &[AssembledSource] = &[
    AssembledSource {
        expression: "geometry_vertex_instanced",
        generator: "geometry_vertex_instanced_from",
        base: "GEOMETRY_VERTEX",
        base_file: None,
    },
    AssembledSource {
        expression: "shadow_vertex_instanced",
        generator: "shadow_vertex_instanced",
        base: "SHADOW_VERTEX",
        base_file: None,
    },
    AssembledSource {
        expression: "cascade_lighting_fragment",
        generator: "cascade_lighting_fragment",
        base: "LIGHTING_FRAGMENT",
        base_file: None,
    },
    AssembledSource {
        expression: "instanced_pbr_vertex_source",
        generator: "instanced_pbr_vertex_source",
        base: "PBR_VERTEX_SHADER",
        base_file: Some("crates/render/src/shader.rs"),
    },
];

/// Reads one shader source out of a Rust file: either a `&str` constant or an
/// assembled expression (see [`ASSEMBLED_SOURCES`]).
fn rust_constant(relative_path: &str, name: &str) -> String {
    let path = repo_root().join(relative_path);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    // The checkout may be CRLF; the shader text is compared with LF goldens,
    // and a `\` line continuation in a Rust literal is `\` + CRLF here.
    shader_constant(&text.replace("\r\n", "\n"), name)
}

/// Reads one shader source out of already-loaded Rust file text: either a
/// `&str` constant or an assembled expression (see [`ASSEMBLED_SOURCES`]).
fn shader_constant(text: &str, name: &str) -> String {
    if let Some(assembled) = ASSEMBLED_SOURCES.iter().find(|source| source.expression == name) {
        return assemble_shader(text, assembled);
    }
    let marker = format!("const {name}: &str = r#\"");
    let start = text
        .find(&marker)
        .unwrap_or_else(|| panic!("{name} is not a raw string literal in the renderer source"))
        + marker.len();
    let end = text[start..]
        .find("\"#;")
        .unwrap_or_else(|| panic!("{name} has no closing raw-string delimiter"))
        + start;
    text[start..end].to_string()
}

/// Rebuilds one assembled program from the renderer source.
fn assemble_shader(source: &str, assembled: &AssembledSource) -> String {
    let generator = function_body(source, assembled.generator);
    if assembled.expression != assembled.generator {
        let wrapper = function_body(source, assembled.expression);
        assert!(
            wrapper.contains(assembled.generator) && wrapper.contains(assembled.base),
            "{} must forward to {}({})",
            assembled.expression,
            assembled.generator,
            assembled.base
        );
    } else if assembled.base_file.is_some() {
        // The generator's file imports the base literal instead of defining
        // it, so the call site is the binding that says which literal the
        // assembly starts from: a generator called with another shader would
        // assemble something else than the pin names.
        assert!(
            source.contains(&format!("{}({})", assembled.generator, assembled.base)),
            "{} must be called with {}",
            assembled.generator,
            assembled.base
        );
    } else {
        assert!(
            generator.contains(assembled.base),
            "{} must start from {}",
            assembled.generator,
            assembled.base
        );
    }
    let locals = local_bindings(generator);
    let mut shader = match assembled.base_file {
        Some(file) => {
            let path = repo_root().join(file);
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
                .replace("\r\n", "\n");
            resolve_expression(assembled.base, &BTreeMap::new(), &text)
        }
        None => resolve_expression(assembled.base, &locals, source),
    };
    let mut rest = generator;
    let mut applied = 0;
    while let Some(offset) = rest.find(".replace(") {
        let call = &rest[offset + ".replace(".len()..];
        let arguments = call_arguments(call);
        let parts = split_arguments(arguments);
        assert_eq!(
            parts.len(),
            2,
            "{}: .replace takes two arguments",
            assembled.expression
        );
        let from = resolve_expression(parts[0], &locals, source);
        let to = resolve_expression(parts[1], &locals, source);
        let matches = shader.matches(&from).count();
        assert_eq!(
            matches, 1,
            "{}: replacement {applied} matched {matches} times instead of once: {from:?}",
            assembled.expression
        );
        shader = shader.replace(&from, &to);
        applied += 1;
        rest = &call[arguments.len() + 1..];
    }
    assert!(
        applied > 0,
        "{}: the generator applies no replacements",
        assembled.expression
    );
    assert!(
        shader.starts_with("#version"),
        "{}: the assembled source is not GLSL",
        assembled.expression
    );
    shader
}

/// Resolves one expression of the assembly to the string it produces: a
/// literal, a `format!` call, or a named binding (local first, then module).
fn resolve_expression(expression: &str, locals: &BTreeMap<String, &str>, source: &str) -> String {
    let stripped = strip_comments(expression);
    let expression = stripped.trim();
    if let Some(rest) = expression.strip_prefix('&') {
        return resolve_expression(rest, locals, source);
    }
    if let Some(rest) = expression
        .strip_prefix("Some(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return resolve_expression(rest, locals, source);
    }
    if expression.starts_with("format!(") {
        return expand_format(expression, locals, source);
    }
    if expression.starts_with('"') || expression.starts_with("r\"") || expression.starts_with("r#")
    {
        let (value, _) = parse_literal(expression);
        return value;
    }
    if let Some(value) = locals.get(expression) {
        return resolve_expression(value, locals, source);
    }
    if let Some((left, right)) = split_top_level(expression, '+') {
        let left = resolve_expression(left, locals, source);
        let right = resolve_expression(right, locals, source);
        let parse = |value: &str| -> u32 {
            value
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("`{value}` is not a number in `{expression}`"))
        };
        return (parse(&left) + parse(&right)).to_string();
    }
    if let Some(value) = constant_expression(source, expression) {
        return resolve_expression(&value, locals, source);
    }
    if let Some(value) = external_constant(expression) {
        return resolve_expression(&value, locals, source);
    }
    if !expression.is_empty()
        && expression
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.' || character == '_')
    {
        // A numeric literal formatted into the shader (`8`, `0.02`).
        return expression.replace('_', "");
    }
    panic!("cannot resolve the shader assembly expression `{expression}`");
}

/// Expands one `format!(...)` call: explicit named arguments plus implicit
/// captures from the surrounding bindings.
fn expand_format(expression: &str, locals: &BTreeMap<String, &str>, source: &str) -> String {
    let inside = &expression["format!(".len()..expression.len() - 1];
    let arguments = split_arguments(inside);
    let (template, _) = parse_literal(arguments[0]);
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    let mut positional: Vec<String> = Vec::new();
    for argument in &arguments[1..] {
        match argument.split_once('=') {
            Some((name, value)) => {
                named.insert(
                    name.trim().to_string(),
                    resolve_expression(value, locals, source),
                );
            }
            None => positional.push(resolve_expression(argument, locals, source)),
        }
    }
    let mut expanded = String::new();
    let mut characters = template.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '{' => {
                if characters.peek() == Some(&'{') {
                    characters.next();
                    expanded.push('{');
                    continue;
                }
                let mut name = String::new();
                for character in characters.by_ref() {
                    if character == '}' {
                        break;
                    }
                    name.push(character);
                }
                let name = name.trim();
                let value = match named.get(name) {
                    Some(value) => value.clone(),
                    None => match name.parse::<usize>() {
                        // A positional argument (`{0}`): `format!` templates
                        // like the instanced PBR declarations number their
                        // arguments instead of naming them.
                        Ok(index) => positional
                            .get(index)
                            .unwrap_or_else(|| {
                                panic!("format argument {{{index}}} is out of range")
                            })
                            .clone(),
                        Err(_) => resolve_expression(name, locals, source),
                    },
                };
                expanded.push_str(&value);
            }
            '}' => {
                if characters.peek() == Some(&'}') {
                    characters.next();
                }
                expanded.push('}');
            }
            other => expanded.push(other),
        }
    }
    expanded
}

/// The `const`/`let` bindings inside one function body, as expression text.
fn local_bindings(body: &str) -> BTreeMap<String, &str> {
    let bytes = body.as_bytes();
    let mut bindings = BTreeMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            index = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else if (bytes[index..].starts_with(b"const ")
            || bytes[index..].starts_with(b"let "))
            && (index == 0 || !is_identifier_byte(bytes[index - 1]))
        {
            let keyword = if bytes[index..].starts_with(b"const ") {
                "const "
            } else {
                "let "
            };
            match parse_binding(&body[index + keyword.len()..]) {
                Some((name, expression, consumed)) => {
                    bindings.insert(name, expression);
                    index += keyword.len() + consumed;
                }
                None => index += 1,
            }
        } else {
            index += 1;
        }
    }
    bindings
}

/// `NAME[: Type] = <expr>;` at the start of a declaration: the name, the
/// expression and the bytes it spans.
fn parse_binding(text: &str) -> Option<(String, &str, usize)> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() && is_identifier_byte(bytes[index]) {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    let name = text[..index].to_string();
    let mut cursor = index;
    while cursor < bytes.len() && bytes[cursor] != b';' && bytes[cursor] != b'=' {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'=') {
        return None;
    }
    let rest = text[cursor + 1..].trim_start();
    let expression = expression_end(rest)?;
    let consumed = (text.len() - rest.len()) + expression.len() + 1;
    Some((name, expression, consumed))
}

/// The expression before the next top-level `;`, bracket- and string-aware.
fn expression_end(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut depth = 0i32;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index = find_bytes(bytes, index, b"\n").unwrap_or(bytes.len());
        } else if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index = find_bytes(bytes, index + 2, b"*/")? + 2;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else {
            match bytes[index] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b';' if depth == 0 => return Some(&text[..index]),
                _ => {}
            }
            index += 1;
        }
    }
    None
}

/// The right-hand side of `const <name>: ... = <expr>;` in a Rust source.
fn constant_expression(source: &str, name: &str) -> Option<String> {
    let marker = format!("const {name}:");
    let start = source.find(&marker)?;
    let bytes = source.as_bytes();
    let mut index = start + marker.len();
    while index < bytes.len() && bytes[index] != b'=' {
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }
    let rest = source[index + 1..].trim_start();
    expression_end(rest).map(str::to_string)
}

/// The body of `fn <name>(...) { ... }`, braces balanced over strings and
/// comments.
fn function_body<'a>(source: &'a str, name: &str) -> &'a str {
    let marker = format!("fn {name}(");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("{name} is not defined in gpu_deferred.rs"));
    braced_body(source, start)
}

/// The `{ ... }` body of the item that starts at `start`.
fn braced_body(source: &str, start: usize) -> &str {
    let bytes = source.as_bytes();
    let open = start + source[start..].find('{').expect("a function body");
    let mut depth = 0i32;
    let mut index = open;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index = find_bytes(bytes, index, b"\n").unwrap_or(bytes.len());
        } else if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index = find_bytes(bytes, index + 2, b"*/").expect("a closed comment") + 2;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else if bytes[index] == b'{' {
            depth += 1;
            index += 1;
        } else if bytes[index] == b'}' {
            depth -= 1;
            if depth == 0 {
                return &source[open + 1..index];
            }
            index += 1;
        } else {
            index += 1;
        }
    }
    panic!("unbalanced braces in the item at byte {start}");
}

/// The text inside a call whose opening parenthesis was just consumed.
fn call_arguments(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut index = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            index = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else {
            match bytes[index] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' if depth == 0 => return &text[..index],
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
            index += 1;
        }
    }
    panic!("unbalanced call in the shader generator");
}

/// Splits a call's argument list at top-level commas.
fn split_arguments(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut arguments = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            index = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else {
            match bytes[index] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    arguments.push(text[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            }
            index += 1;
        }
    }
    arguments.push(text[start..].trim());
    arguments.retain(|argument| !argument.is_empty());
    arguments
}

/// Decodes one literal expression: a normal or raw Rust string.
fn parse_literal(text: &str) -> (String, &str) {
    let text = text.trim_start();
    if text.starts_with('r') && (text[1..].starts_with('"') || text[1..].starts_with('#')) {
        parse_raw_literal(text)
    } else {
        parse_quoted_literal(text)
    }
}

/// Decodes a normal Rust string literal at the start of `text`, returning its
/// value and the remaining text.
fn parse_quoted_literal(text: &str) -> (String, &str) {
    assert!(text.starts_with('"'), "expected a string literal: {text}");
    let mut value = String::new();
    let mut characters = text[1..].char_indices();
    while let Some((offset, character)) = characters.next() {
        match character {
            '"' => return (value, &text[offset + 2..]),
            '\\' => {
                let (_, escaped) = characters.next().expect("an escape has a character");
                match escaped {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'r' => value.push('\r'),
                    '0' => value.push('\0'),
                    '\\' => value.push('\\'),
                    '"' => value.push('"'),
                    '\n' => {
                        // A line continuation drops the newline and the next
                        // line's indentation.
                        while characters
                            .clone()
                            .next()
                            .map(|(_, next)| next.is_whitespace())
                            == Some(true)
                        {
                            characters.next();
                        }
                    }
                    other => panic!("unsupported string escape \\{other}"),
                }
            }
            other => value.push(other),
        }
    }
    panic!("unterminated string literal");
}

/// Decodes a raw Rust string literal at the start of `text`.
fn parse_raw_literal(text: &str) -> (String, &str) {
    let bytes = text.as_bytes();
    let mut index = 1;
    let mut hashes = 0;
    while bytes.get(index) == Some(&b'#') {
        hashes += 1;
        index += 1;
    }
    assert_eq!(bytes.get(index), Some(&b'"'), "expected a raw string: {text}");
    index += 1;
    let start = index;
    while index < bytes.len() {
        if bytes[index] == b'"'
            && (0..hashes).all(|offset| bytes.get(index + 1 + offset) == Some(&b'#'))
        {
            return (text[start..index].to_string(), &text[index + 1 + hashes..]);
        }
        index += 1;
    }
    panic!("unterminated raw string literal");
}

fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `bytes[index]` starts a Rust raw string (`r"` or `r#"`).
fn is_raw_string_start(bytes: &[u8], index: usize) -> bool {
    bytes.get(index) == Some(&b'r')
        && (index == 0 || !is_identifier_byte(bytes[index - 1]))
        && matches!(bytes.get(index + 1), Some(b'"') | Some(b'#'))
}

/// The byte after a quoted string starting at `index` (which holds `"`).
fn skip_quoted(bytes: &[u8], mut index: usize) -> usize {
    index += 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

/// The byte after a raw string starting at `index` (which holds `r`).
fn skip_raw(bytes: &[u8], mut index: usize) -> usize {
    index += 1;
    let mut hashes = 0;
    while bytes.get(index) == Some(&b'#') {
        hashes += 1;
        index += 1;
    }
    if bytes.get(index) != Some(&b'"') {
        return index;
    }
    index += 1;
    while index < bytes.len() {
        if bytes[index] == b'"'
            && (0..hashes).all(|offset| bytes.get(index + 1 + offset) == Some(&b'#'))
        {
            return index + 1 + hashes;
        }
        index += 1;
    }
    bytes.len()
}

/// The first occurrence of `needle` in `bytes` at or after `from`.
fn find_bytes(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > bytes.len() || needle.is_empty() {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

/// The byte after a `//` or `/* */` comment starting at `index`, if one does.
fn skip_comment(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'/') {
        return Some(find_bytes(bytes, index, b"\n").unwrap_or(bytes.len()));
    }
    if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'*') {
        return Some(find_bytes(bytes, index + 2, b"*/").expect("a closed comment") + 2);
    }
    None
}

/// Removes `//` and `/* */` comments, leaving string literals intact.
fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut stripped = String::new();
    let mut index = 0;
    let mut copied = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            stripped.push_str(&source[copied..index]);
            stripped.push(' ');
            index = next;
            copied = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else {
            index += 1;
        }
    }
    stripped.push_str(&source[copied..]);
    stripped
}

/// `true` for an HLSL packing member (`_sky_pad0`, `_downsample_pad0`), which
/// exists to round a cbuffer to a multiple of 16 bytes and has no Rust twin.
fn is_padding(name: &str) -> bool {
    name.starts_with('_') && name.contains("pad")
}

/// Compares two ordered member lists: name, type and matrix layout.
///
/// `transposed` says the left side is the golden, whose `spirv-cross` print is
/// the transpose of the storage layout: `layout(row_major)` in the golden is a
/// `column_major` upload (shaders/README.md trap 2). The HLSL and the Rust
/// constant are both written storage-layout-first, so they compare directly.
fn assert_members_agree(
    port: &str,
    context: &str,
    left: &[Member],
    right: &[Member],
    transposed: bool,
) {
    let names = |members: &[Member]| -> Vec<String> {
        members.iter().map(|member| member.name.clone()).collect()
    };
    assert_eq!(
        left.len(),
        right.len(),
        "{port} ({context}): member count differs: left {:?}, right {:?}",
        names(left),
        names(right)
    );
    for (left, right) in left.iter().zip(right) {
        assert_eq!(left.name, right.name, "{port} ({context}): member order");
        assert_eq!(left.ty, right.ty, "{port} ({context}): {} type", left.name);
        if left.is_matrix() {
            let expected = if transposed {
                right.layout().lowered()
            } else {
                right.layout()
            };
            assert_eq!(
                left.layout(),
                expected,
                "{port} ({context}): {} matrix layout (trap 2)",
                left.name
            );
        } else {
            assert_eq!(
                left.written, None,
                "{port} ({context}): {} is not a matrix but carries a layout qualifier",
                left.name
            );
            assert_eq!(
                right.written, None,
                "{port} ({context}): {} is not a matrix but carries a layout qualifier",
                left.name
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Body agreement
//
// The interface pin above compares declarations. A port can keep every
// declaration and still drop a clamp from the body - the bone-weight miss was
// exactly that - and a golden cannot see it because it is regenerated from the
// same HLSL. These helpers diff the two bodies instead.
// ---------------------------------------------------------------------------

/// Removes interface indices from a shader text: every `layout(...)` group
/// (attribute locations, block bindings) and every `gl_FragData[N]` index.
///
/// Both are locations, and the interface comparison owns them, so the body
/// comparison does not read them as constants (this is the brief's "location
/// 0" exception, generalised to every location).
fn strip_interface_indices(source: &str) -> String {
    source
        .lines()
        .map(|line| {
            let mut line = line.to_string();
            while let Some(open) = line.find("layout(") {
                match line[open..].find(')') {
                    Some(close) => line.replace_range(open..open + close + 1, ""),
                    None => break,
                }
            }
            while let Some(open) = line.find("gl_FragData[") {
                let start = open + "gl_FragData[".len();
                let digits = line[start..]
                    .chars()
                    .take_while(|character| character.is_ascii_digit())
                    .count();
                line.replace_range(open..start + digits + 1, "");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The end of a numeric literal starting at `start`.
fn scan_number(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    if bytes[index] == b'0' && index + 1 < bytes.len() && matches!(bytes[index + 1], b'x' | b'X') {
        index += 2;
        while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
            index += 1;
        }
    } else {
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'.' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
        }
        if index < bytes.len() && matches!(bytes[index], b'e' | b'E') {
            let mut exponent = index + 1;
            if exponent < bytes.len() && matches!(bytes[exponent], b'+' | b'-') {
                exponent += 1;
            }
            if exponent < bytes.len() && bytes[exponent].is_ascii_digit() {
                index = exponent;
                while index < bytes.len() && bytes[index].is_ascii_digit() {
                    index += 1;
                }
            }
        }
    }
    while index < bytes.len() && matches!(bytes[index], b'f' | b'F' | b'u' | b'U' | b'l' | b'L') {
        index += 1;
    }
    index
}

/// A numeric literal's value, as the key two spellings must share.
///
/// `1e-5` and `1.0e-5` are the same literal, and HLSL's `f`/`u` suffixes are
/// dropped; hex integers are compared as integers.
fn canonical_number(raw: &str) -> Option<String> {
    let raw = raw.trim_end_matches(['f', 'F', 'u', 'U', 'l', 'L']);
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        return i128::from_str_radix(hex, 16)
            .ok()
            .map(|value| value.to_string());
    }
    let value: f64 = raw.parse().ok()?;
    if value == 0.0 {
        return Some("0".to_string());
    }
    Some(format!("{value:?}"))
}

/// Every numeric literal in a body, canonicalised by [`canonical_number`].
///
/// Preprocessor lines are skipped: the only literal there is `130` from
/// `#version 130`, the documented exception (the golden is `#version 450` by
/// design).
fn numeric_literals(source: &str) -> BTreeSet<String> {
    let source = strip_interface_indices(source);
    let bytes = source.as_bytes();
    let mut literals = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'#' {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
        } else if byte.is_ascii_digit()
            || (byte == b'.' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_digit())
        {
            let end = scan_number(bytes, index);
            if let Some(value) = canonical_number(&source[index..end]) {
                literals.insert(value);
            }
            index = end;
        } else {
            index += 1;
        }
    }
    literals
}

/// Every identifier token in a body.
fn identifier_tokens(source: &str) -> BTreeSet<String> {
    let bytes = source.as_bytes();
    let mut identifiers = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            identifiers.insert(source[start..index].to_string());
        } else {
            index += 1;
        }
    }
    identifiers
}

/// Function names defined in a comment-free body.
///
/// A definition is `<return type> <name>(`: a call, a cast, a constructor or a
/// control statement has no type token before the name. Entry points are
/// renamed by a port (`main` -> `VSMain`/`PSMain`), so `main` is skipped by the
/// caller.
fn defined_functions(source: &str) -> BTreeSet<String> {
    fn is_type_word(word: &str) -> bool {
        ["vec", "mat", "float", "int", "uint", "bool", "void"]
            .iter()
            .any(|prefix| word.starts_with(prefix))
            || word
                .chars()
                .next()
                .map(|character| character.is_ascii_uppercase())
                .unwrap_or(false)
    }

    let mut functions = BTreeSet::new();
    for line in source.lines() {
        let line = line.trim();
        let Some(open) = line.find('(') else {
            continue;
        };
        let tokens: Vec<&str> = line[..open].split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        let name = tokens[tokens.len() - 1];
        let return_type = tokens[tokens.len() - 2];
        if !is_type_word(return_type) || matches!(name, "if" | "for" | "while" | "switch" | "return")
        {
            continue;
        }
        functions.insert(name.to_string());
    }
    functions
}

/// Names called like a function (an identifier immediately followed by `(`).
fn called_functions(source: &str) -> BTreeSet<String> {
    let bytes = source.as_bytes();
    let mut calls = BTreeSet::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            if index < bytes.len() && bytes[index] == b'(' {
                calls.insert(source[start..index].to_string());
            }
        } else {
            index += 1;
        }
    }
    calls
}

/// The body-agreement pin: the HLSL must be the Rust constant's body, not just
/// its interface.
///
/// A golden is regenerated from the HLSL, so it cannot see a faithful-looking
/// port that dropped a clamp or renamed a uniform. This is the automated form
/// of the manual diff that caught the bone-weight miss:
///
/// * every `u_*` identifier the Rust constant names is named by the HLSL, and
///   the HLSL names nothing beyond it except its separate `*_sampler` objects
///   and the declarations the renderer injects;
/// * every numeric literal survives by value, with `#version` and
///   `layout(location = N)` as the documented exceptions;
/// * every helper the Rust constant defines and calls is defined and called by
///   the HLSL;
/// * the Rust samplers are exactly the HLSL textures, one-to-one.
fn assert_body_agreement(
    port: &str,
    hlsl_source: &str,
    rust_source: &str,
    injected: &[&str],
    hlsl: &Interface,
    rust: &Interface,
) {
    // The sources have no block comments (the existing parser relies on that
    // too), so stripping `//` comments is enough to keep names and numbers
    // that only appear in prose out of the comparison.
    let hlsl_body = strip_line_comments(hlsl_source);
    let rust_body = strip_line_comments(rust_source);

    let hlsl_identifiers = identifier_tokens(&hlsl_body);
    let rust_identifiers = identifier_tokens(&rust_body);
    let unnamed_in_hlsl: Vec<&str> = rust_identifiers
        .iter()
        .filter(|identifier| identifier.starts_with("u_") && !hlsl_identifiers.contains(*identifier))
        .map(String::as_str)
        .collect();
    assert!(
        unnamed_in_hlsl.is_empty(),
        "{port}: the Rust constant names {unnamed_in_hlsl:?} but the HLSL never declares or uses them"
    );
    let extra_in_hlsl: Vec<&str> = hlsl_identifiers
        .iter()
        .filter(|identifier| {
            identifier.starts_with("u_")
                && !rust_identifiers.contains(*identifier)
                // GLSL folds the separate sampler object into the combined
                // sampler, so the HLSL's `u_x_sampler` has no GLSL twin.
                && !identifier.ends_with("_sampler")
                && !injected.contains(&identifier.as_str())
        })
        .map(String::as_str)
        .collect();
    assert!(
        extra_in_hlsl.is_empty(),
        "{port}: the HLSL declares {extra_in_hlsl:?} but the Rust constant never names them"
    );

    let hlsl_literals = numeric_literals(&hlsl_body);
    let rust_literals = numeric_literals(&rust_body);
    let missing_literals: Vec<&str> = rust_literals
        .difference(&hlsl_literals)
        .map(String::as_str)
        .collect();
    assert!(
        missing_literals.is_empty(),
        "{port}: the Rust constant contains the literals {missing_literals:?} but the HLSL has none of them"
    );

    let hlsl_functions = defined_functions(&hlsl_body);
    let rust_functions = defined_functions(&rust_body);
    let missing_functions: Vec<&str> = rust_functions
        .iter()
        .filter(|name| name.as_str() != "main" && !hlsl_functions.contains(*name))
        .map(String::as_str)
        .collect();
    assert!(
        missing_functions.is_empty(),
        "{port}: the Rust constant defines {missing_functions:?} but the HLSL does not"
    );
    // A kept definition with a dropped call is still a lost clamp, so every
    // helper the Rust body calls must also be called by the HLSL.
    let hlsl_calls = called_functions(&hlsl_body);
    let rust_calls = called_functions(&rust_body);
    let uncalled: Vec<&str> = rust_calls
        .iter()
        .filter(|name| {
            rust_functions.contains(*name) && name.as_str() != "main" && !hlsl_calls.contains(*name)
        })
        .map(String::as_str)
        .collect();
    assert!(
        uncalled.is_empty(),
        "{port}: the Rust constant calls {uncalled:?} but the HLSL never calls them"
    );

    // Samplers, one-to-one. The combined-name reconstruction is only sound if
    // each Rust sampler corresponds to exactly one HLSL texture of the same
    // type; a duplicate would collapse in the maps, so the lengths are checked
    // first.
    let hlsl_textures: BTreeMap<&str, &str> = hlsl
        .samplers
        .iter()
        .filter(|(texture, _, _)| !injected.contains(&texture.as_str()))
        .map(|(texture, _, ty)| (texture.as_str(), ty.as_str()))
        .collect();
    assert_eq!(
        hlsl_textures.len(),
        hlsl.samplers
            .iter()
            .filter(|(texture, _, _)| !injected.contains(&texture.as_str()))
            .count(),
        "{port}: a texture is declared twice, so the 1:1 mapping is ambiguous"
    );
    let rust_samplers: BTreeMap<&str, &str> = rust
        .samplers
        .iter()
        .map(|(texture, _, ty)| (texture.as_str(), ty.as_str()))
        .collect();
    assert_eq!(
        rust_samplers.len(),
        rust.samplers.len(),
        "{port}: a sampler is declared twice, so the 1:1 mapping is ambiguous"
    );
    assert_eq!(
        hlsl_textures, rust_samplers,
        "{port}: the Rust sampler set must map one-to-one onto the HLSL textures"
    );
}

/// Compares the three texts of one port.
///
/// `injected` names the uniforms the renderer adds to the Rust literal before
/// compiling it (see [`INJECTED_UNIFORMS`]); they are compared on the golden
/// and HLSL side and filtered out of the literal comparison.
///
/// `attribute_bindings` is the renderer's by-name attribute table when it
/// differs from the Rust constant's declaration order (see
/// [`ATTRIBUTE_BINDINGS`]).
fn assert_port_interface(
    port: &str,
    stage: Stage,
    hlsl_source: &str,
    golden_source: &str,
    rust_source: &str,
    injected: &[&str],
    attribute_bindings: Option<&[(u32, &str)]>,
) {
    let hlsl = parse_hlsl(hlsl_source);
    let golden = parse_glsl(golden_source, stage);
    let rust = parse_glsl(rust_source, stage);

    // Vertex attributes: the HLSL and the Rust constant use the engine's
    // names, the golden's are derived from semantics.
    //
    // The Rust constant declares attributes in source order, which is not the
    // binding order once an assembled variant joins in (the instance columns
    // sit before the bone streams in the source but after them in the VAO), so
    // a port with an explicit table is compared in bound-location order.
    let rust_attribute_locations: Vec<(u32, &str, String)> = match attribute_bindings {
        Some(bindings) => {
            assert_eq!(
                bindings.len(),
                rust.attributes.len(),
                "{port}: the binding table must cover every declared attribute"
            );
            let mut bound: Vec<(u32, &str, String)> = rust
                .attributes
                .iter()
                .map(|(_, name, ty)| {
                    let location = bindings
                        .iter()
                        .find(|(_, bound)| bound == name)
                        .unwrap_or_else(|| {
                            panic!("{port}: {name} has no bound attribute location")
                        })
                        .0;
                    (location, name.as_str(), ty.clone())
                })
                .collect();
            bound.sort_by_key(|(location, _, _)| *location);
            bound
        }
        None => rust
            .attributes
            .iter()
            .map(|(location, name, ty)| (*location, name.as_str(), ty.clone()))
            .collect(),
    };
    let hlsl_attributes: Vec<(u32, String)> = hlsl
        .attributes
        .iter()
        .map(|(location, _, ty)| (*location, ty.clone()))
        .collect();
    let rust_attributes: Vec<(u32, String)> = rust_attribute_locations
        .iter()
        .map(|(location, _, ty)| (*location, ty.clone()))
        .collect();
    assert_eq!(
        hlsl_attributes, rust_attributes,
        "{port}: the HLSL attribute locations/types must be the Rust constant's"
    );
    let hlsl_attribute_names: Vec<&str> = hlsl
        .attributes
        .iter()
        .map(|(_, name, _)| name.as_str())
        .collect();
    let rust_attribute_names: Vec<&str> = rust_attribute_locations
        .iter()
        .map(|(_, name, _)| *name)
        .collect();
    assert_eq!(
        hlsl_attribute_names, rust_attribute_names,
        "{port}: a renamed attribute breaks the VBO binding"
    );
    // dxc drops an input the HLSL never reads outside its declaration, so the
    // golden is the HLSL set minus exactly those.
    let stripped = strip_line_comments(hlsl_source);
    let used_attributes: Vec<(u32, String)> = hlsl
        .attributes
        .iter()
        .filter(|(_, name, _)| stripped.matches(name.as_str()).count() > 1)
        .map(|(location, _, ty)| (*location, ty.clone()))
        .collect();
    let golden_attributes: Vec<(u32, String)> = golden
        .attributes
        .iter()
        .map(|(location, _, ty)| (*location, ty.clone()))
        .collect();
    assert_eq!(
        golden_attributes, used_attributes,
        "{port}: the golden must carry every attribute the HLSL uses, at its location"
    );

    // Varyings in. The lowering renames every varying to `in_var_<SEMANTIC>`,
    // so the golden can only be compared by location and type; the HLSL and
    // the Rust constant keep the engine's names, and those are compared
    // exactly - that is what makes a same-typed swap (`v_normal`/`v_tangent`)
    // fail instead of cancelling out.
    assert_eq!(
        hlsl.inputs, rust.inputs,
        "{port}: the HLSL varying names/types must be the Rust constant's, by location"
    );
    let by_location = |entries: &[(u32, String, String)]| -> Vec<(u32, String)> {
        entries
            .iter()
            .map(|(location, _, ty)| (*location, ty.clone()))
            .collect()
    };
    assert_eq!(
        by_location(&hlsl.inputs),
        by_location(&golden.inputs),
        "{port}: the HLSL input semantics must lower to the golden's locations/types"
    );
    assert_eq!(
        by_location(&golden.inputs),
        by_location(&rust.inputs),
        "{port}: the Rust constant's input declaration order is the location contract"
    );

    // Outputs: varyings out for a vertex stage, render targets for a fragment.
    assert_eq!(
        by_location(&hlsl.outputs),
        by_location(&golden.outputs),
        "{port}: the HLSL output semantics must lower to the golden's locations/types"
    );
    assert_eq!(
        by_location(&golden.outputs),
        by_location(&rust.outputs),
        "{port}: the Rust constant's output set must match the golden"
    );
    match stage {
        Stage::Vertex => {
            // Varying names survive into the Rust constant, so this is the
            // same exact name comparison as for inputs.
            assert_eq!(
                hlsl.outputs, rust.outputs,
                "{port}: the HLSL varying names/types must be the Rust constant's, by location"
            );
        }
        _ => {
            // Fragment output names do not survive: the golden renames every
            // attachment `out_var_<SEMANTIC>` and the `#version 130` constant
            // writes `gl_FragData[N]` or one `FragColor`. A struct-returning
            // port's field names are pinned by HLSL_FRAGMENT_OUTPUT_NAMES (a
            // same-typed swap of two fields is otherwise invisible); a scalar
            // return has a single unnamed SV_Target.
            match HLSL_FRAGMENT_OUTPUT_NAMES
                .iter()
                .find(|(name, _)| *name == port)
            {
                Some((_, expected)) => {
                    let actual: Vec<(u32, String)> = hlsl
                        .outputs
                        .iter()
                        .map(|(location, name, _)| (*location, name.clone()))
                        .collect();
                    let expected: Vec<(u32, String)> = expected
                        .iter()
                        .map(|(location, name)| (*location, name.to_string()))
                        .collect();
                    assert_eq!(
                        actual, expected,
                        "{port}: the HLSL output field at each attachment location is the contract"
                    );
                }
                None => {
                    if DEPTH_ONLY_FRAGMENTS.contains(&port) {
                        // The depth-only shadow fragment writes no colour: the
                        // depth attachment is not part of the interface. The
                        // by-location comparisons above already proved the
                        // golden and the Rust constant are empty too.
                        assert!(
                            hlsl.outputs.is_empty(),
                            "{port}: a depth-only fragment declares no render target"
                        );
                    } else {
                        assert_eq!(
                            hlsl.outputs.len(),
                            1,
                            "{port}: a scalar fragment return has exactly one target"
                        );
                        assert_eq!(
                            hlsl.outputs[0],
                            (0, "SV_Target".to_string(), "vec4".to_string()),
                            "{port}: the scalar return is the unnamed SV_Target"
                        );
                    }
                }
            }
        }
    }

    // Uniforms: names survive the lowering, so they are compared exactly, in
    // declaration order (the order is the std140 byte layout; every port has at
    // most one cbuffer per stage, so flattening the block members keeps each
    // block's declaration order). The written matrix layout is compared too:
    // spirv-cross prints the transpose of the
    // storage layout because it also moves the vector to the left of the
    // product (shaders/README.md trap 2), for the Rust constant exactly as for
    // the HLSL.
    //
    // The injected names exist in the HLSL and the golden but not in the base
    // literal, so only the literal comparisons drop them. A name that the HLSL
    // does not declare means the injection list is stale, not that the port is
    // missing something.
    for name in injected {
        assert!(
            hlsl.uniforms.iter().any(|member| member.name == *name)
                || hlsl.samplers.iter().any(|(texture, _, _)| texture == name),
            "{port}: injected uniform {name} is not declared by the HLSL"
        );
    }
    let hlsl_mirroring_the_literal: Vec<Member> = hlsl
        .uniforms
        .iter()
        .filter(|member| {
            !injected.contains(&member.name.as_str()) && !is_padding(&member.name)
        })
        .cloned()
        .collect();
    // The HLSL and the Rust constant both upload column-major bytes, so their
    // layouts agree directly; the golden is the transposed print.
    assert_members_agree(
        port,
        "HLSL vs Rust",
        &hlsl_mirroring_the_literal,
        &rust.uniforms,
        false,
    );
    assert_members_agree(port, "golden vs HLSL", &golden.uniforms, &hlsl.uniforms, true);

    // Padding members are HLSL-only by design (see PADDING_MEMBERS): the
    // `#version 130` constant declares loose uniforms, not a padded std140
    // block, so the block rounding is the renderer's layout, not a shader
    // member. The excluded class is asserted to be exactly the documented one,
    // and empty for every port without a pad.
    let expected_padding: &[&str] = PADDING_MEMBERS
        .iter()
        .find(|(name, _)| *name == port)
        .map(|(_, members)| *members)
        .unwrap_or(&[]);
    let padding_of = |members: &[Member]| -> Vec<String> {
        members
            .iter()
            .filter(|member| is_padding(&member.name))
            .map(|member| member.name.clone())
            .collect()
    };
    let expected_padding: Vec<String> = expected_padding
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(
        padding_of(&hlsl.uniforms),
        expected_padding,
        "{port}: the HLSL packing members are not the documented ones"
    );
    assert_eq!(
        padding_of(&golden.uniforms),
        expected_padding,
        "{port}: the golden packing members are not the documented ones"
    );
    assert!(
        padding_of(&rust.uniforms).is_empty(),
        "{port}: the Rust constant declares loose uniforms, not a padded block"
    );
    let golden_mirroring_the_literal: Vec<Member> = golden
        .uniforms
        .iter()
        .filter(|member| !is_padding(&member.name) && !injected.contains(&member.name.as_str()))
        .cloned()
        .collect();
    assert_members_agree(
        port,
        "golden vs Rust (padding and injected declarations excluded)",
        &golden_mirroring_the_literal,
        &rust.uniforms,
        true,
    );

    // Samplers: the HLSL texture/sampler pair is renamed by spirv-cross, so
    // the golden must carry exactly the combined names the pairs produce -
    // plus a dummy object for a texture also read without a sampler.
    // (The Rust sampler set maps one-to-one onto the HLSL textures in
    // `assert_body_agreement`.)
    let mut hlsl_combined: Vec<(String, String)> =
        expected_combined_samplers(hlsl_source, &hlsl);
    let mut golden_samplers: Vec<(String, String)> = golden
        .samplers
        .iter()
        .map(|(_, combined, ty)| (combined.clone(), ty.clone()))
        .collect();
    hlsl_combined.sort();
    golden_samplers.sort();
    assert_eq!(
        hlsl_combined, golden_samplers,
        "{port}: the golden's combined samplers must be exactly the HLSL pairs"
    );

    // Binding points: `register(bN)` must survive as `layout(binding = N)`,
    // the program-global point the upload binds.
    let mut hlsl_blocks = hlsl.blocks.clone();
    let mut golden_blocks = golden.blocks.clone();
    hlsl_blocks.sort();
    golden_blocks.sort();
    assert_eq!(
        hlsl_blocks, golden_blocks,
        "{port}: a cbuffer register must lower to the same block binding"
    );

    assert_body_agreement(port, hlsl_source, rust_source, injected, &hlsl, &rust);
}

#[test]
fn every_port_declares_the_interface_of_the_rust_constant_it_mirrors() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    for pin in PORT_INTERFACE_PINS {
        let job = set
            .job(pin.name)
            .unwrap_or_else(|| panic!("{} is a port with a golden", pin.name));
        let hlsl_source = read_source(job);
        let golden = set
            .read_golden(job)
            .expect("read golden")
            .unwrap_or_else(|| panic!("{} has no checked-in golden", pin.name));
        let rust = rust_constant(pin.rust_file, pin.rust_constant);
        let injected: &[&str] = INJECTED_UNIFORMS
            .iter()
            .find(|(name, _)| *name == pin.name)
            .map(|(_, names)| *names)
            .unwrap_or(&[]);
        let bindings = ATTRIBUTE_BINDINGS
            .iter()
            .find(|(name, _)| *name == pin.name)
            .map(|(_, bindings)| *bindings);
        assert_port_interface(
            pin.name,
            job.stage,
            &hlsl_source,
            &golden,
            &rust,
            injected,
            bindings,
        );
    }
}

/// The injection list must be what the renderer actually injects.
///
/// `geometry_fragment()` is a plain `.replace(anchor, injected)` over the base
/// literal, so every `uniform` declaration in its body except the anchor is an
/// injected name. If the renderer adds, drops or renames one, this fails
/// instead of the interface pin silently comparing stale text.
#[test]
fn geometry_injection_matches_the_render_assembly() {
    let source = std::fs::read_to_string(repo_root().join("crates/render/src/gpu_deferred.rs"))
        .expect("read gpu_deferred.rs");
    let start = source
        .find("fn geometry_fragment()")
        .expect("gpu_deferred.rs declares geometry_fragment()");
    let rest = &source[start..];
    let end = rest.find("\n}").expect("geometry_fragment() ends");
    let body = &rest[..end];
    let mut declared: Vec<&str> = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find("uniform ") {
        let after = &rest[open + "uniform ".len()..];
        let end = after.find(';').expect("a uniform declaration ends");
        if let Some(name) = after[..end].split_whitespace().nth(1) {
            declared.push(name);
        }
        rest = &after[end..];
    }
    // The anchor is the base literal's declaration; the rest is the injection.
    declared.retain(|name| *name != "u_surface_map");
    let pinned: &[&str] = INJECTED_UNIFORMS
        .iter()
        .find(|(port, _)| *port == "GeometryFragment")
        .map(|(_, names)| *names)
        .expect("GeometryFragment is pinned");
    declared.sort_unstable();
    let mut pinned = pinned.to_vec();
    pinned.sort_unstable();
    assert_eq!(
        declared, pinned,
        "INJECTED_UNIFORMS must be exactly what geometry_fragment() inserts"
    );
}

// ---------------------------------------------------------------------------
// Renderer attribute-binding pin
//
// `GlProgram::from_source_with_attribs` binds attributes by name before
// linking, so the real slot -> attribute table exists only in
// `gpu_deferred.rs`; `parse_glsl` sees declaration order. ATTRIBUTE_BINDINGS is
// the hand copy the interface pins use, and this pin ties it back to the
// renderer source: every call's table is resolved, any port whose table differs
// from declaration order must be pinned, and each pinned entry must match the
// renderer's table exactly.
// ---------------------------------------------------------------------------

/// One `GlProgram::from_source_with_attribs` call: the port whose vertex source
/// it compiles and the by-name attribute table it binds.
#[derive(Debug)]
struct RendererAttributeTable {
    /// Port name (`GeometryVertex`), derived from the vertex source expression.
    port: String,
    /// The Rust expression that yields the vertex source (`GEOMETRY_VERTEX`, or
    /// an assembled generator such as `geometry_vertex_instanced`).
    expression: String,
    /// The `(slot, attribute)` table, sorted by slot.
    entries: Vec<(u32, String)>,
}

/// The body of `GpuDeferred::new`, where the pipeline's programs are built.
fn gpu_deferred_new_body(source: &str) -> &str {
    let marker = "fn new(width: u32, height: u32)";
    let start = source
        .find(marker)
        .unwrap_or_else(|| panic!("gpu_deferred.rs no longer declares `{marker}`"));
    braced_body(source, start)
}

/// Every `from_source_with_attribs` call in `source`, with its table resolved.
///
/// Calls inside `GpuDeferred::new` must name their vertex source. Calls
/// elsewhere (the lazily compiled cascade program, the downsample pass) may
/// compile a source this pin cannot name, but then they are only allowed the
/// quad's single `(0, in_position)` binding - a richer table there needs a
/// resolvable source and a pin.
fn renderer_attribute_tables(source: &str) -> Vec<RendererAttributeTable> {
    const MARKER: &str = "GlProgram::from_source_with_attribs(";
    let new_body = gpu_deferred_new_body(source);
    let new_start = source
        .find(new_body)
        .expect("the GpuDeferred::new body is a slice of its source");
    let new_end = new_start + new_body.len();
    let locals = nested_bindings(new_body);
    let mut tables: Vec<RendererAttributeTable> = Vec::new();
    for position in code_occurrences(source, MARKER) {
        let arguments_text = call_arguments(&source[position + MARKER.len()..]);
        let arguments = split_arguments(arguments_text);
        assert!(
            arguments.len() >= 3,
            "from_source_with_attribs at byte {position} must pass a vertex source, \
             a fragment source and an attribute table"
        );
        let mut entries = resolve_attribute_table(arguments[2], source, &locals);
        entries.sort_by_key(|(slot, _)| *slot);
        let inside_new = (new_start..new_end).contains(&position);
        match attribute_source_expression(source, position, arguments[0], inside_new) {
            Some((port, expression)) => match tables.iter_mut().find(|table| table.port == port) {
                Some(existing) => assert_eq!(
                    existing.entries, entries,
                    "{port}: two from_source_with_attribs calls bind the same port differently"
                ),
                None => tables.push(RendererAttributeTable {
                    port,
                    expression,
                    entries,
                }),
            },
            None => assert_eq!(
                entries,
                vec![(0, "in_position".to_string())],
                "the attribute table at byte {position} belongs to a vertex source the pin \
                 cannot name; only the quad's single (0, in_position) binding may go unpinned"
            ),
        }
    }
    tables
}

/// The port a call compiles and the Rust expression naming its vertex source.
///
/// A shader constant (`GEOMETRY_VERTEX`) names itself; a closure's `&source` is
/// named by the `..._instanced()` generator that feeds it.
fn attribute_source_expression(
    source: &str,
    call_start: usize,
    vertex: &str,
    inside_new: bool,
) -> Option<(String, String)> {
    let vertex = vertex.trim();
    let vertex = vertex.strip_prefix('&').map(str::trim).unwrap_or(vertex);
    if vertex.is_empty()
        || !vertex
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return None;
    }
    if source.contains(&format!("const {vertex}: &str = r#\"")) {
        return Some((upper_camel(vertex), vertex.to_string()));
    }
    if !inside_new {
        return None;
    }
    let prefix = &source[..call_start];
    let marker = "().and_then(|source|";
    let generator_end = prefix.rfind(marker)?;
    let generator_start = prefix[..generator_end]
        .rfind(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .map(|index| index + 1)
        .unwrap_or(0);
    let generator = &prefix[generator_start..generator_end];
    assert!(
        !generator.is_empty(),
        "a `&source` call must be fed by a named generator"
    );
    Some((upper_camel(generator), generator.to_string()))
}

/// `GEOMETRY_VERTEX` / `geometry_vertex_instanced` -> `GeometryVertex` /
/// `GeometryVertexInstanced`.
fn upper_camel(identifier: &str) -> String {
    identifier
        .split('_')
        .map(|part| {
            let mut characters = part.chars();
            match characters.next() {
                Some(first) => {
                    first.to_ascii_uppercase().to_string()
                        + &characters.as_str().to_ascii_lowercase()
                }
                None => String::new(),
            }
        })
        .collect()
}

/// Every occurrence of `needle` in code, not in a comment or a string literal.
fn code_occurrences(source: &str, needle: &str) -> Vec<usize> {
    let bytes = source.as_bytes();
    let mut positions = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            index = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else if bytes[index..].starts_with(needle.as_bytes()) {
            positions.push(index);
            index += needle.len();
        } else {
            index += 1;
        }
    }
    positions
}

/// Every `let`/`const` binding in `text`, including ones nested inside
/// closures (unlike [`local_bindings`], which stops at the end of each
/// initializer).
fn nested_bindings(text: &str) -> BTreeMap<String, &str> {
    let bytes = text.as_bytes();
    let mut bindings = BTreeMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if let Some(next) = skip_comment(bytes, index) {
            index = next;
        } else if bytes[index] == b'"' {
            index = skip_quoted(bytes, index);
        } else if is_raw_string_start(bytes, index) {
            index = skip_raw(bytes, index);
        } else if (bytes[index..].starts_with(b"const ")
            || bytes[index..].starts_with(b"let "))
            && (index == 0 || !is_identifier_byte(bytes[index - 1]))
        {
            let keyword = if bytes[index..].starts_with(b"const ") {
                "const "
            } else {
                "let "
            };
            match parse_binding(&text[index + keyword.len()..]) {
                Some((name, expression, _)) => {
                    bindings.insert(name, expression);
                    // Keep scanning inside the initializer: a nested closure
                    // declares its own bindings there.
                    index += keyword.len();
                }
                None => index += 1,
            }
        } else {
            index += 1;
        }
    }
    bindings
}

/// Resolves one attribute-table expression to its `(slot, attribute)` entries.
///
/// The renderer writes array literals of tuples, local array bindings, entries
/// of constant arrays (`INSTANCE_ATTRIB_NAMES[0]`) and locations built from
/// constants (`crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE + 1`); all of them are
/// expanded here so the pin compares numbers and names, not source text.
fn resolve_attribute_table(
    expression: &str,
    source: &str,
    locals: &BTreeMap<String, &str>,
) -> Vec<(u32, String)> {
    resolve_table_items(expression, source, locals)
        .iter()
        .flat_map(|item| resolve_table_entry(item, source, locals))
        .collect()
}

/// Expands a table expression to its top-level comma-separated items.
fn resolve_table_items(
    expression: &str,
    source: &str,
    locals: &BTreeMap<String, &str>,
) -> Vec<String> {
    let expression = expression.trim();
    let expression = expression
        .strip_prefix('&')
        .map(str::trim)
        .unwrap_or(expression);
    if let Some(inner) = expression
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return split_arguments(inner)
            .into_iter()
            .map(str::to_string)
            .collect();
    }
    if let Some((name, index)) = array_index(expression) {
        let items = resolve_table_items(name, source, locals);
        return vec![items[index].clone()];
    }
    if let Some(value) = locals.get(expression) {
        return resolve_table_items(value, source, locals);
    }
    if let Some(value) = constant_expression(source, expression) {
        return resolve_table_items(&value, source, locals);
    }
    if let Some(value) = external_constant(expression) {
        return resolve_table_items(&value, source, locals);
    }
    vec![expression.to_string()]
}

/// Resolves one item of a table: a `(slot, name)` tuple, or another table
/// reference such as `INSTANCE_ATTRIB_NAMES[0]`.
fn resolve_table_entry(
    item: &str,
    source: &str,
    locals: &BTreeMap<String, &str>,
) -> Vec<(u32, String)> {
    let item = item.trim();
    if let Some(inner) = item
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let fields = split_arguments(inner);
        assert_eq!(
            fields.len(),
            2,
            "an attribute binding is (slot, name): {item}"
        );
        let slot = resolve_table_location(fields[0], source, locals);
        let name = resolve_shader_name(fields[1]);
        return vec![(slot, name)];
    }
    let items = resolve_table_items(item, source, locals);
    assert!(
        items.len() != 1 || items[0].trim() != item,
        "cannot resolve attribute table entry `{item}`"
    );
    items
        .iter()
        .flat_map(|item| resolve_table_entry(item, source, locals))
        .collect()
}

/// The string value of an attribute name expression (`"in_position"`).
fn resolve_shader_name(expression: &str) -> String {
    let (value, rest) = parse_literal(expression.trim());
    assert!(
        rest.trim().is_empty(),
        "an attribute name must be a string literal: {expression}"
    );
    value
}

/// Resolves a slot expression to its number.
fn resolve_table_location(
    expression: &str,
    source: &str,
    locals: &BTreeMap<String, &str>,
) -> u32 {
    let expression = strip_outer_parens(expression);
    if let Some((left, right)) = split_top_level(expression, '+') {
        return resolve_table_location(left, source, locals)
            + resolve_table_location(right, source, locals);
    }
    if let Ok(value) = expression.parse::<u32>() {
        return value;
    }
    if let Some((base, field)) = trailing_field(expression) {
        let items = resolve_table_items(base, source, locals);
        assert_eq!(
            items.len(),
            1,
            "a field access needs one value: {expression}"
        );
        let fields =
            tuple_fields(&items[0]).unwrap_or_else(|| panic!("`{}` is not a tuple", items[0]));
        let index: usize = field
            .parse()
            .unwrap_or_else(|_| panic!("field `.{field}` is not a tuple index"));
        return resolve_table_location(fields[index], source, locals);
    }
    let items = resolve_table_items(expression, source, locals);
    assert_eq!(
        items.len(),
        1,
        "a slot expression resolves to one value: {expression}"
    );
    assert!(
        items[0].trim() != expression,
        "cannot resolve the attribute slot expression `{expression}`"
    );
    resolve_table_location(&items[0], source, locals)
}

/// `NAME[index]` -> `(NAME, index)`.
fn array_index(expression: &str) -> Option<(&str, usize)> {
    let open = expression.find('[')?;
    let close = expression[open..].find(']')? + open;
    if !expression[close + 1..].trim().is_empty() {
        return None;
    }
    let index = expression[open + 1..close].trim().parse().ok()?;
    Some((expression[..open].trim(), index))
}

/// `base.field` at the end of an expression, when the field is a number.
fn trailing_field(expression: &str) -> Option<(&str, &str)> {
    let dot = expression.rfind('.')?;
    let field = &expression[dot + 1..];
    if field.is_empty() || !field.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    Some((&expression[..dot], field))
}

/// The comma-separated fields of a tuple expression `(a, b, c)`.
fn tuple_fields(expression: &str) -> Option<Vec<&str>> {
    let inner = expression.trim().strip_prefix('(')?.strip_suffix(')')?;
    Some(split_arguments(inner))
}

/// Splits at the first `separator` outside brackets and parentheses.
fn split_top_level(expression: &str, separator: char) -> Option<(&str, &str)> {
    let bytes = expression.as_bytes();
    let mut depth = 0i32;
    for (index, byte) in bytes.iter().enumerate() {
        match *byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && *byte == separator as u8 => {
                return Some((&expression[..index], &expression[index + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// Drops one pair of parentheses wrapping the whole expression.
fn strip_outer_parens(expression: &str) -> &str {
    let expression = expression.trim();
    let Some(inner) = expression
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return expression;
    };
    let mut depth = 0i32;
    for byte in inner.bytes() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth -= 1;
                if depth < 0 {
                    return expression;
                }
            }
            _ => {}
        }
    }
    if depth == 0 {
        inner.trim()
    } else {
        expression
    }
}

/// A constant behind a module path (`crate::gpu_mesh::INSTANCE_ATTRIBUTE_BASE`).
fn external_constant(expression: &str) -> Option<String> {
    let (path, name) = expression.rsplit_once("::")?;
    let relative = match path {
        // The renderer spells the same constant `crate::gpu_mesh` inside the
        // crate and `ow_render::gpu_mesh` from the prologue binary.
        "crate::gpu_mesh" | "ow_render::gpu_mesh" => "crates/render/src/gpu_mesh.rs",
        _ => return None,
    };
    let text = std::fs::read_to_string(repo_root().join(relative)).ok()?;
    constant_expression(&text.replace("\r\n", "\n"), name)
}

/// The attribute table `parse_glsl` infers from declaration order alone.
fn declared_attributes(source: &str, table: &RendererAttributeTable) -> Vec<(u32, String)> {
    let shader = shader_constant(source, &table.expression);
    parse_glsl(&shader, Stage::Vertex)
        .attributes
        .into_iter()
        .map(|(slot, name, _)| (slot, name))
        .collect()
}

/// Fails when a program binds attributes out of declaration order and has no
/// [`ATTRIBUTE_BINDINGS`] entry.
fn assert_every_reordered_table_is_pinned(
    source: &str,
    tables: &[RendererAttributeTable],
) {
    for table in tables {
        let declared = declared_attributes(source, table);
        if declared == table.entries {
            continue;
        }
        assert!(
            ATTRIBUTE_BINDINGS
                .iter()
                .any(|(port, _)| *port == table.port),
            "{}: gpu_deferred.rs binds {:?}, but the shader declares {:?}; \
             add the table to ATTRIBUTE_BINDINGS",
            table.port,
            table.entries,
            declared
        );
    }
}

/// Compares one hand-copied table with the renderer's, entry for entry.
fn assert_pinned_table_matches(port: &str, pinned: &[(u32, &str)], actual: &[(u32, String)]) {
    for &(slot, name) in pinned {
        match actual.iter().find(|entry| entry.0 == slot) {
            Some((_, bound)) => {
                if bound.as_str() != name {
                    panic!(
                        "{port}: attribute slot {slot} is bound to {bound:?} in gpu_deferred.rs, \
                         but ATTRIBUTE_BINDINGS pins {name:?}"
                    );
                }
            }
            None => panic!(
                "{port}: ATTRIBUTE_BINDINGS pins slot {slot} -> {name:?}, \
                 but gpu_deferred.rs binds nothing there"
            ),
        }
    }
    for (slot, name) in actual {
        assert!(
            pinned
                .iter()
                .any(|(pinned_slot, _)| *pinned_slot == *slot),
            "{port}: gpu_deferred.rs binds slot {slot} -> {name:?}, \
             but ATTRIBUTE_BINDINGS has no entry for it"
        );
    }
}

/// The renderer source as the pins read it: LF line endings.
fn renderer_source() -> String {
    std::fs::read_to_string(repo_root().join("crates/render/src/gpu_deferred.rs"))
        .expect("read gpu_deferred.rs")
        .replace("\r\n", "\n")
}

/// Runs `operation`, which must panic, and returns its message.
fn panic_message(operation: impl FnOnce()) -> String {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(()) => panic!("the check accepted drifted input"),
        Err(payload) => match payload.downcast::<String>() {
            Ok(message) => *message,
            Err(payload) => match payload.downcast::<&str>() {
                Ok(message) => message.to_string(),
                Err(_) => panic!("the check panicked with a non-text payload"),
            },
        },
    }
}

#[test]
fn attribute_binding_tables_match_the_renderer() {
    let source = renderer_source();
    let tables = renderer_attribute_tables(&source);
    assert_every_reordered_table_is_pinned(&source, &tables);
    for (port, pinned) in ATTRIBUTE_BINDINGS {
        let table = tables
            .iter()
            .find(|table| table.port == *port)
            .unwrap_or_else(|| {
                panic!(
                    "{port}: ATTRIBUTE_BINDINGS pins a table, but GpuDeferred::new never \
                     calls from_source_with_attribs with its vertex source"
                )
            });
        assert_pinned_table_matches(port, pinned, &table.entries);
    }
}

#[test]
fn attribute_binding_pin_rejects_a_swapped_bone_slot() {
    let source = renderer_source();
    // A copy of the renderer with the geometry program's bone streams swapped,
    // exactly as a careless edit would leave them.
    let weights = "(7, \"in_bone_weights\")";
    let indices = "(8, \"in_bone_indices\")";
    assert!(
        source.contains(weights) && source.contains(indices),
        "the geometry table binds the bone streams at 7 and 8"
    );
    let swapped = source
        .replacen(weights, "(7, \"in_bone_indices\")", 1)
        .replacen(indices, "(8, \"in_bone_weights\")", 1);
    let tables = renderer_attribute_tables(&swapped);
    let geometry = tables
        .iter()
        .find(|table| table.port == "GeometryVertex")
        .expect("the geometry program is bound");
    assert_eq!(
        geometry
            .entries
            .iter()
            .find(|(slot, _)| *slot == 7)
            .map(|(_, name)| name.as_str()),
        Some("in_bone_indices"),
        "the mutated copy really swapped slot 7"
    );
    let pinned = ATTRIBUTE_BINDINGS
        .iter()
        .find(|(port, _)| *port == "GeometryVertex")
        .map(|(_, table)| *table)
        .expect("GeometryVertex is pinned");
    let message =
        panic_message(|| assert_pinned_table_matches("GeometryVertex", pinned, &geometry.entries));
    for expected in [
        "GeometryVertex",
        "slot 7",
        "in_bone_weights",
        "in_bone_indices",
    ] {
        assert!(
            message.contains(expected),
            "the pin failure must name {expected:?}: {message}"
        );
    }
}

#[test]
fn an_unpinned_reordered_attribute_table_fails() {
    let source = r##"fn new(width: u32, height: u32) {
    let program = GlProgram::from_source_with_attribs(
        MYSTERY_VERTEX,
        MYSTERY_FRAGMENT,
        &[(1, "in_position"), (0, "in_uv")],
    );
}
const MYSTERY_VERTEX: &str = r#"#version 130
in vec3 in_position;
in vec2 in_uv;
void main() { gl_Position = vec4(in_position, 1.0); }
"#;
"##;
    let tables = renderer_attribute_tables(source);
    let message = panic_message(|| assert_every_reordered_table_is_pinned(source, &tables));
    assert!(
        message.contains("MysteryVertex"),
        "the failure must name the port: {message}"
    );
}

/// The assembled pins compare against the real variants, not their base
/// literals.
///
/// The assembly evaluator is a source-text re-implementation of three
/// renderer generators, so a resolver bug that silently returned the base
/// would leave those pins green against the wrong program. These are the
/// assembled facts each variant adds on top of its base, plus the cascade
/// uniform order the assembler fixes (std140 layout).
#[test]
fn assembled_sources_resolve_to_the_variants_not_their_base_literals() {
    let source = "crates/render/src/gpu_deferred.rs";
    let geometry = rust_constant(source, "geometry_vertex_instanced");
    assert!(geometry.contains("in vec4 in_instance_col0;"));
    assert!(geometry.contains("in vec4 in_previous_instance_col0;"));
    assert!(geometry.contains("uniform int u_has_previous_instance;"));
    assert!(geometry.contains(
        "mat3 normal_matrix = mat3(u_normal_matrix) * instance_normal_matrix(instance_model);"
    ));
    assert!(
        !geometry.contains("vec4 world = u_model * local;"),
        "the base world transform is replaced, not kept beside the instance one"
    );

    let shadow = rust_constant(source, "shadow_vertex_instanced");
    assert!(shadow.contains("in vec4 in_instance_col0;"));
    assert!(
        !shadow.contains("gl_Position = u_light_mvp * u_model * vec4(in_position, 1.0);"),
        "the base clip position is replaced by the instanced one"
    );

    let cascade = rust_constant(source, "cascade_lighting_fragment");
    assert!(cascade.contains("uniform sampler2DArray u_cascade_shadow_map;"));
    assert!(
        !cascade.contains("float shadow_factor(vec3 world) {"),
        "the single-map shadow function is replaced"
    );
    let interface = parse_glsl(&cascade, Stage::Fragment);
    let leading: Vec<&str> = interface
        .uniforms
        .iter()
        .take(6)
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(
        leading,
        [
            "u_cascade_light_vp",
            "u_cascade_splits",
            "u_cascade_bias",
            "u_cascade_texel",
            "u_cascade_count",
            "u_cascade_view",
        ],
        "the assembler's declaration order is the std140 layout"
    );
    assert!(
        interface
            .samplers
            .iter()
            .any(|(texture, _, ty)| texture == "u_cascade_shadow_map" && ty == "sampler2DArray"),
        "the cascade map stays a sampler2DArray"
    );

    // The forward-PBR instanced variant is assembled in the prologue binary,
    // from a base literal that lives in ow-render: the evaluator must follow
    // both files and apply the three anchor replacements.
    let pbr = rust_constant("prologue/src/render.rs", "instanced_pbr_vertex_source");
    assert!(pbr.contains("layout(location = 9) in vec4 in_instance_col0;"));
    assert!(pbr.contains("layout(location = 12) in vec4 in_instance_col3;"));
    assert!(pbr.contains(
        "mat4 instance_model = mat4(in_instance_col0, in_instance_col1, in_instance_col2, in_instance_col3);"
    ));
    assert!(pbr.contains("vec4 world_pos = u_model * instance_model * vec4(in_position, 1.0);"));
    assert!(pbr.contains("mat3 normal_matrix = mat3(u_model * instance_model);"));
    assert!(
        !pbr.contains("vec4 world_pos = u_model * vec4(in_position, 1.0);"),
        "the base world transform is replaced, not kept beside the instance one"
    );
    assert!(
        !pbr.contains("mat3 normal_matrix = mat3(u_model);"),
        "the base normal matrix is replaced"
    );
}

/// W22-HLSL-1: the bone weights are clamped like the bone indices.
///
/// The Rust PBR vertex shader clamps each weight to `[0, 1]` in float space
/// (NaN -> 0, +inf -> 1) before it reaches the skin matrix; the HLSL port was
/// written before that clamp landed and multiplied the raw attribute. A golden
/// cannot catch this on its own - it is regenerated from the HLSL, right or
/// wrong - so the clamp is pinned in both sources, and every weight use in the
/// HLSL must go through the helper.
#[test]
fn pbr_vertex_clamps_bone_weights_like_the_rust_source() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let job = set.job("PbrVertex").expect("PbrVertex is a port");
    let hlsl = read_source(job);
    let rust = rust_constant("crates/render/src/pbr_pipeline.rs", "MODERN_PBR_VERTEX_SHADER");
    let clamp = "return (x > 0.0) ? min(x, 1.0) : 0.0;";
    for (name, source) in [("HLSL", &hlsl), ("Rust", &rust)] {
        assert!(
            source.contains("float bone_weight(float x)"),
            "{name} must declare the weight clamp"
        );
        assert!(
            source.contains(clamp),
            "{name} must clamp in float space before the int/float use"
        );
    }
    for axis in ["x", "y", "z", "w"] {
        assert!(
            hlsl.contains(&format!("bone_weight(input.in_bone_weights.{axis})")),
            "HLSL bone weight {axis} is not sanitised"
        );
        assert!(
            !hlsl.contains(&format!("in_bone_weights.{axis} *")),
            "HLSL raw bone weight {axis} reaches the skin matrix"
        );
    }
}

/// The compiled interface of one checked-in golden.
fn golden_interface(set: &GoldenSet, name: &str, stage: Stage) -> Interface {
    let job = set.job(name).unwrap_or_else(|| panic!("{name} is a port"));
    let golden = set
        .read_golden(job)
        .expect("read golden")
        .unwrap_or_else(|| panic!("{name} has a checked-in golden"));
    parse_glsl(&golden, stage)
}

/// The modern PBR pair must actually LINK: every PbrVertex output is a
/// ModernPbrFragment input at the same location with the same type.
///
/// The per-port pins only compare each stage against its own Rust constant, so
/// a ported vertex and a ported fragment can both be "correct" and still not
/// compose - a renamed or reordered TEXCOORD on one side is exactly that
/// failure. This compares the two goldens by location and type (the names are
/// discarded by the lowering, trap 7); it is a text-level check, not a GL link.
#[test]
fn modern_pbr_stages_link_by_location_and_type() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let vertex = golden_interface(&set, "PbrVertex", Stage::Vertex);
    let fragment = golden_interface(&set, "ModernPbrFragment", Stage::Fragment);
    let by_location = |entries: &[(u32, String, String)]| -> Vec<(u32, String)> {
        entries
            .iter()
            .map(|(location, _, ty)| (*location, ty.clone()))
            .collect()
    };
    assert_eq!(
        by_location(&vertex.outputs),
        by_location(&fragment.inputs),
        "PbrVertex's outputs must be ModernPbrFragment's inputs, by location and type"
    );
    assert_eq!(
        vertex.outputs.len(),
        8,
        "the modern PBR pair carries eight varyings"
    );
}

/// The simple forward PBR pair must actually LINK: every PbrSimpleVertex output
/// is a PbrFragment input at the same location with the same type.
///
/// Same reasoning as the modern pair above: each stage can match its own Rust
/// constant while the two ports disagree with each other, and the names are
/// discarded by the lowering, so only location and type can be compared.
#[test]
fn simple_pbr_stages_link_by_location_and_type() {
    let set = GoldenSet::discover(shader_root()).expect("discover shader sources");
    let vertex = golden_interface(&set, "PbrSimpleVertex", Stage::Vertex);
    let fragment = golden_interface(&set, "PbrFragment", Stage::Fragment);
    let by_location = |entries: &[(u32, String, String)]| -> Vec<(u32, String)> {
        entries
            .iter()
            .map(|(location, _, ty)| (*location, ty.clone()))
            .collect()
    };
    assert_eq!(
        by_location(&vertex.outputs),
        by_location(&fragment.inputs),
        "PbrSimpleVertex's outputs must be PbrFragment's inputs, by location and type"
    );
    assert_eq!(
        vertex.outputs.len(),
        7,
        "the simple PBR pair carries seven varyings"
    );
}
