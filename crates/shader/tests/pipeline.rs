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
            "CopyFragment",
            "DownsampleFragment",
            "FxaaFragment",
            "GeometryFragment",
            "GeometryVertex",
            "GroundShadowFragment",
            "GroundShadowVertex",
            "LightingFragment",
            "ModernPbrFragment",
            "PbrFragment",
            "PbrSimpleVertex",
            "PbrVertex",
            "PostFragment",
            "QuadVertex",
            "ShadowVertex",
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
        "PbrSimpleVertex",
        "normalize(u_cam_pos - world_pos.xyz)",
        "normalize(u_cam_pos - world_pos.xyz * 0.5)",
    ),
    ("PbrVertex", "min(x, 127.0) : 0.0);", "min(x, 126.0) : 0.0);"),
    (
        "PostFragment",
        "color / (color + float3(1.0, 1.0, 1.0))",
        "color / (color + float3(1.1, 1.0, 1.0))",
    ),
    ("QuadVertex", "input.in_position * 0.5 + 0.5", "input.in_position * 0.6 + 0.5"),
    (
        "ShadowVertex",
        "float4(input.in_position, 1.0)",
        "float4(input.in_position, 1.5)",
    ),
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
const ATTRIBUTE_BINDINGS: &[(&str, &[(u32, &str)])] = &[(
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
)];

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
        // The base literal; `shadow_vertex_instanced()` assembles the
        // instanced variant on top by string replacement.
        name: "ShadowVertex",
        rust_file: "crates/render/src/gpu_deferred.rs",
        rust_constant: "SHADOW_VERTEX",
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
        combined.push((real.clone(), ty.clone()));
        // An unpaired texture's `real` name IS the dummy one; do not list it twice.
        if queried.contains(texture) && !real.ends_with(DUMMY_SAMPLER) {
            combined.push((combined_sampler_name(texture, DUMMY_SAMPLER), ty.clone()));
        }
    }
    combined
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

/// Reads one `&str` constant out of a Rust source file.
fn rust_constant(relative_path: &str, name: &str) -> String {
    let path = repo_root().join(relative_path);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let marker = format!("const {name}: &str = r#\"");
    let start = text
        .find(&marker)
        .unwrap_or_else(|| panic!("{name} is not a raw string literal in {}", path.display()))
        + marker.len();
    let end = text[start..]
        .find("\"#;")
        .unwrap_or_else(|| panic!("{name} has no closing raw-string delimiter"))
        + start;
    text[start..end].to_string()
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
    let hlsl_attributes: Vec<(u32, String)> = hlsl
        .attributes
        .iter()
        .map(|(location, _, ty)| (*location, ty.clone()))
        .collect();
    let rust_attributes: Vec<(u32, String)> = match attribute_bindings {
        Some(bindings) => {
            assert_eq!(
                bindings.len(),
                rust.attributes.len(),
                "{port}: the binding table must cover every declared attribute"
            );
            let mut bound: Vec<(u32, String)> = rust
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
                    (location, ty.clone())
                })
                .collect();
            bound.sort_by_key(|(location, _)| *location);
            bound
        }
        None => rust
            .attributes
            .iter()
            .map(|(location, _, ty)| (*location, ty.clone()))
            .collect(),
    };
    assert_eq!(
        hlsl_attributes, rust_attributes,
        "{port}: the HLSL attribute locations/types must be the Rust constant's"
    );
    let hlsl_attribute_names: Vec<&str> = hlsl
        .attributes
        .iter()
        .map(|(_, name, _)| name.as_str())
        .collect();
    let rust_attribute_names: Vec<&str> = rust
        .attributes
        .iter()
        .map(|(_, name, _)| name.as_str())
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
