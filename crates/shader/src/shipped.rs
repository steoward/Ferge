//! The checked-in goldens, embedded at compile time.
//!
//! Embedding is what makes the HLSL-derived GLSL selectable at runtime on a
//! machine with no shader toolchain: the bytes travel in the binary, and the
//! Rust constants stay the default. Paths are relative to this file, so they
//! point outside the crate into `shaders/` — deliberate, because the goldens
//! are reviewed next to the HLSL that generates them.
//!
//! The files are LF-normalised in the tree (`shaders/README.md`): the tool
//! writes CRLF on Windows and LF on Unix, and `include_str!` must not make the
//! embedded bytes depend on the checkout platform.

use crate::translate::Stage;

/// HLSL-derived GLSL for `GROUND_SHADOW_VERTEX_SHADER`.
pub const GROUND_SHADOW_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/GroundShadowVertex.glsl");
/// HLSL-derived GLSL for `GROUND_SHADOW_FRAGMENT_SHADER`.
pub const GROUND_SHADOW_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/GroundShadowFragment.glsl");
/// HLSL-derived GLSL for the lighting pass (ambient occlusion included).
pub const LIGHTING_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/LightingFragment.glsl");
/// HLSL-derived GLSL for the lighting pass with the cascade shadow array.
pub const CASCADE_LIGHTING_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/CascadeLightingFragment.glsl");
/// HLSL-derived GLSL for the modern PBR fragment stage (six samplers), the
/// pair of [`PBR_VERTEX_GLSL`].
pub const MODERN_PBR_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/ModernPbrFragment.glsl");
/// HLSL-derived GLSL for the forward PBR fragment stage (five samplers).
pub const PBR_FRAGMENT_GLSL: &str = include_str!("../../../shaders/generated/PbrFragment.glsl");
/// HLSL-derived GLSL for the instanced forward PBR vertex stage (the assembled
/// `PBR_VERTEX_SHADER` variant with the per-instance model columns).
pub const PBR_INSTANCED_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/PbrInstancedVertex.glsl");
/// HLSL-derived GLSL for the simple forward PBR vertex stage, the pair of
/// [`PBR_FRAGMENT_GLSL`].
pub const PBR_SIMPLE_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/PbrSimpleVertex.glsl");
/// HLSL-derived GLSL for the skinned PBR vertex stage (bone palette).
pub const PBR_VERTEX_GLSL: &str = include_str!("../../../shaders/generated/PbrVertex.glsl");
/// HLSL-derived GLSL for the sky-dome vertex stage.
pub const SKY_DOME_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/SkyDomeVertex.glsl");
/// HLSL-derived GLSL for the sky-dome fragment stage.
pub const SKY_DOME_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/SkyDomeFragment.glsl");
/// HLSL-derived GLSL for the shared fullscreen-quad vertex stage.
pub const QUAD_VERTEX_GLSL: &str = include_str!("../../../shaders/generated/QuadVertex.glsl");
/// HLSL-derived GLSL for the bloom downsample stage (a combined sampler).
pub const DOWNSAMPLE_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/DownsampleFragment.glsl");
/// HLSL-derived GLSL for the FXAA stage (five taps, one combined sampler).
pub const FXAA_FRAGMENT_GLSL: &str = include_str!("../../../shaders/generated/FxaaFragment.glsl");
/// HLSL-derived GLSL for the G-buffer geometry vertex stage (bone palette).
pub const GEOMETRY_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/GeometryVertex.glsl");
/// HLSL-derived GLSL for the instanced G-buffer geometry vertex stage.
pub const GEOMETRY_VERTEX_INSTANCED_GLSL: &str =
    include_str!("../../../shaders/generated/GeometryVertexInstanced.glsl");
/// HLSL-derived GLSL for the G-buffer geometry fragment stage (four targets).
pub const GEOMETRY_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/GeometryFragment.glsl");
/// HLSL-derived GLSL for the TAA resolve stage (three render targets, five
/// samplers, one of them a `sampler2DArray`).
pub const TAA_FRAGMENT_GLSL: &str = include_str!("../../../shaders/generated/TaaFragment.glsl");
/// HLSL-derived GLSL for the post composite (three samplers, Reinhard + gamma).
pub const POST_FRAGMENT_GLSL: &str = include_str!("../../../shaders/generated/PostFragment.glsl");
/// HLSL-derived GLSL for the bloom bright-pass (one combined sampler).
pub const BRIGHT_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/BrightFragment.glsl");
/// HLSL-derived GLSL for the copy/blit pass (one combined sampler).
pub const COPY_FRAGMENT_GLSL: &str = include_str!("../../../shaders/generated/CopyFragment.glsl");
/// HLSL-derived GLSL for the depth-only shadow vertex stage.
pub const SHADOW_VERTEX_GLSL: &str =
    include_str!("../../../shaders/generated/ShadowVertex.glsl");
/// HLSL-derived GLSL for the instanced depth-only shadow vertex stage.
pub const SHADOW_VERTEX_INSTANCED_GLSL: &str =
    include_str!("../../../shaders/generated/ShadowVertexInstanced.glsl");
/// HLSL-derived GLSL for the depth-only shadow fragment stage.
pub const SHADOW_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/ShadowFragment.glsl");
/// HLSL-derived GLSL for the point (cube) shadow fragment stage.
pub const POINT_SHADOW_FRAGMENT_GLSL: &str =
    include_str!("../../../shaders/generated/PointShadowFragment.glsl");

/// SHA-256 of [`GROUND_SHADOW_VERTEX_GLSL`].
pub const GROUND_SHADOW_VERTEX_GLSL_SHA256: &str =
    "f1b7d6b441ff8a7687ac2d4f492cc21d27fc80c7af599d6a064b6c0ad088a4b5";
/// SHA-256 of [`GROUND_SHADOW_FRAGMENT_GLSL`].
pub const GROUND_SHADOW_FRAGMENT_GLSL_SHA256: &str =
    "a17efad730db0196b24dfeb435fdd2ce59842b4a8d009fd821d8121311525e97";
/// SHA-256 of [`LIGHTING_FRAGMENT_GLSL`].
pub const LIGHTING_FRAGMENT_GLSL_SHA256: &str =
    "9a9195d12ce88562ba05ac09c673992db0b9526db34c2ce97905bde2ccc75cb5";
/// SHA-256 of [`CASCADE_LIGHTING_FRAGMENT_GLSL`].
pub const CASCADE_LIGHTING_FRAGMENT_GLSL_SHA256: &str =
    "efc4d4d939a6f2cd6e36c466b19ba4563e14d959a48c5212d66ba80a42b3b0ef";
/// SHA-256 of [`MODERN_PBR_FRAGMENT_GLSL`].
pub const MODERN_PBR_FRAGMENT_GLSL_SHA256: &str =
    "af4f61e7c615318e2244014fdb34bef10a9d8600ff9e181eb38bdf1f6bcee92e";
/// SHA-256 of [`PBR_FRAGMENT_GLSL`].
pub const PBR_FRAGMENT_GLSL_SHA256: &str =
    "eb43639e817886e42af69986523fa6b28f3d66c73c15916603fdcbdb702a260d";
/// SHA-256 of [`PBR_INSTANCED_VERTEX_GLSL`].
pub const PBR_INSTANCED_VERTEX_GLSL_SHA256: &str =
    "1fd3ebb2ad7b35b97838e5aaba559812a24d2145223daa4eb4a6b36aa519723f";
/// SHA-256 of [`PBR_SIMPLE_VERTEX_GLSL`].
pub const PBR_SIMPLE_VERTEX_GLSL_SHA256: &str =
    "903e71f4b845f24c956efb3aee508b747d4a51d0cf29d304700355970a2ed451";
/// SHA-256 of [`PBR_VERTEX_GLSL`].
pub const PBR_VERTEX_GLSL_SHA256: &str =
    "0ec0bae362e7635668a9ff29b272677652549b1cd19047e4d337cc699c9c007f";
/// SHA-256 of [`SKY_DOME_VERTEX_GLSL`].
pub const SKY_DOME_VERTEX_GLSL_SHA256: &str =
    "6bd106a8c36e4c3991966be5dbc0b2872dbddc73bc5e698db7e8286e457e34a4";
/// SHA-256 of [`SKY_DOME_FRAGMENT_GLSL`].
pub const SKY_DOME_FRAGMENT_GLSL_SHA256: &str =
    "bd2704c25b30aa619814b7983a8e74f757046525b15312fc4d5f3ffd34ed2087";
/// SHA-256 of [`QUAD_VERTEX_GLSL`].
pub const QUAD_VERTEX_GLSL_SHA256: &str =
    "93071b17cd0eedee83f2d6899e5e962203c00453904357550408455063443ce8";
/// SHA-256 of [`DOWNSAMPLE_FRAGMENT_GLSL`].
pub const DOWNSAMPLE_FRAGMENT_GLSL_SHA256: &str =
    "fe84fc38942318b74b8f0ab8b61123c60e63d463995880e13be7f13a8d25d58e";
/// SHA-256 of [`FXAA_FRAGMENT_GLSL`].
pub const FXAA_FRAGMENT_GLSL_SHA256: &str =
    "9de40ba495e1092b495cf345f20adf9ed4bb1451bd2039672fd90c701676fcaf";
/// SHA-256 of [`GEOMETRY_VERTEX_GLSL`].
pub const GEOMETRY_VERTEX_GLSL_SHA256: &str =
    "91a5b8b912295fedaeacfc505782f71cbac781e0105f40bea213b6779353e3c1";
/// SHA-256 of [`GEOMETRY_VERTEX_INSTANCED_GLSL`].
pub const GEOMETRY_VERTEX_INSTANCED_GLSL_SHA256: &str =
    "bc0671a32341ebf8011965a53793b449bea39496245581a8be51ef137b7bd743";
/// SHA-256 of [`GEOMETRY_FRAGMENT_GLSL`].
pub const GEOMETRY_FRAGMENT_GLSL_SHA256: &str =
    "af47e39825ee8ac8a817297ac877a7fe08706a4c6d9d7aa1c482a1f7c87dfe36";
/// SHA-256 of [`TAA_FRAGMENT_GLSL`].
pub const TAA_FRAGMENT_GLSL_SHA256: &str =
    "831b5c35977b91f3b93a929822969778883217c374895586cbfe2af62bef686f";
/// SHA-256 of [`POST_FRAGMENT_GLSL`].
pub const POST_FRAGMENT_GLSL_SHA256: &str =
    "43ff2561d7aca280e90f3a0ac5e7bc31d44dd22d20127cc1405f71143b7d8301";
/// SHA-256 of [`BRIGHT_FRAGMENT_GLSL`].
pub const BRIGHT_FRAGMENT_GLSL_SHA256: &str =
    "4da75df47f287aee98a02480ef985074010c0fa3368aba5669c415af54f04c5c";
/// SHA-256 of [`COPY_FRAGMENT_GLSL`].
pub const COPY_FRAGMENT_GLSL_SHA256: &str =
    "a211e84a72b73415a1afd310eb637bb34db759b5c6d41f327c1db9134df7a57f";
/// SHA-256 of [`SHADOW_VERTEX_GLSL`].
pub const SHADOW_VERTEX_GLSL_SHA256: &str =
    "62f5c5f544bd019299c944a5acdc63016be010285a72bead8a3033e9a0c77e4f";
/// SHA-256 of [`SHADOW_VERTEX_INSTANCED_GLSL`].
pub const SHADOW_VERTEX_INSTANCED_GLSL_SHA256: &str =
    "79ec0c00661ac81d9bd4a3981df7db80cf1a4e8c89d04ff42f63236883da3540";
/// SHA-256 of [`SHADOW_FRAGMENT_GLSL`].
pub const SHADOW_FRAGMENT_GLSL_SHA256: &str =
    "606dc2b80c95759007ce12a42a0ab19b58aa94cada628dd865b628c979044315";
/// SHA-256 of [`POINT_SHADOW_FRAGMENT_GLSL`].
pub const POINT_SHADOW_FRAGMENT_GLSL_SHA256: &str =
    "8067b96769059a584dffe0ae2dbc12690fc84a3d7de2d90a729a697e71ad91f0";

/// One embedded golden, with the stage it has to be compiled as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShippedGolden {
    /// File stem under `shaders/generated/`.
    pub name: &'static str,
    /// Stage the golden must be compiled as.
    pub stage: Stage,
    /// The GLSL text.
    pub glsl: &'static str,
    /// Its SHA-256, hex.
    pub sha256: &'static str,
}

/// Every golden checked into `shaders/generated/`, in tree order.
pub const SHIPPED_GOLDENS: &[ShippedGolden] = &[
    ShippedGolden {
        name: "BrightFragment",
        stage: Stage::Fragment,
        glsl: BRIGHT_FRAGMENT_GLSL,
        sha256: BRIGHT_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "CascadeLightingFragment",
        stage: Stage::Fragment,
        glsl: CASCADE_LIGHTING_FRAGMENT_GLSL,
        sha256: CASCADE_LIGHTING_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "CopyFragment",
        stage: Stage::Fragment,
        glsl: COPY_FRAGMENT_GLSL,
        sha256: COPY_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "DownsampleFragment",
        stage: Stage::Fragment,
        glsl: DOWNSAMPLE_FRAGMENT_GLSL,
        sha256: DOWNSAMPLE_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "FxaaFragment",
        stage: Stage::Fragment,
        glsl: FXAA_FRAGMENT_GLSL,
        sha256: FXAA_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "GeometryFragment",
        stage: Stage::Fragment,
        glsl: GEOMETRY_FRAGMENT_GLSL,
        sha256: GEOMETRY_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "GeometryVertex",
        stage: Stage::Vertex,
        glsl: GEOMETRY_VERTEX_GLSL,
        sha256: GEOMETRY_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "GeometryVertexInstanced",
        stage: Stage::Vertex,
        glsl: GEOMETRY_VERTEX_INSTANCED_GLSL,
        sha256: GEOMETRY_VERTEX_INSTANCED_GLSL_SHA256,
    },
    ShippedGolden {
        name: "GroundShadowFragment",
        stage: Stage::Fragment,
        glsl: GROUND_SHADOW_FRAGMENT_GLSL,
        sha256: GROUND_SHADOW_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "GroundShadowVertex",
        stage: Stage::Vertex,
        glsl: GROUND_SHADOW_VERTEX_GLSL,
        sha256: GROUND_SHADOW_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "LightingFragment",
        stage: Stage::Fragment,
        glsl: LIGHTING_FRAGMENT_GLSL,
        sha256: LIGHTING_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "ModernPbrFragment",
        stage: Stage::Fragment,
        glsl: MODERN_PBR_FRAGMENT_GLSL,
        sha256: MODERN_PBR_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PbrFragment",
        stage: Stage::Fragment,
        glsl: PBR_FRAGMENT_GLSL,
        sha256: PBR_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PbrInstancedVertex",
        stage: Stage::Vertex,
        glsl: PBR_INSTANCED_VERTEX_GLSL,
        sha256: PBR_INSTANCED_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PbrSimpleVertex",
        stage: Stage::Vertex,
        glsl: PBR_SIMPLE_VERTEX_GLSL,
        sha256: PBR_SIMPLE_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PbrVertex",
        stage: Stage::Vertex,
        glsl: PBR_VERTEX_GLSL,
        sha256: PBR_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PointShadowFragment",
        stage: Stage::Fragment,
        glsl: POINT_SHADOW_FRAGMENT_GLSL,
        sha256: POINT_SHADOW_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "PostFragment",
        stage: Stage::Fragment,
        glsl: POST_FRAGMENT_GLSL,
        sha256: POST_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "QuadVertex",
        stage: Stage::Vertex,
        glsl: QUAD_VERTEX_GLSL,
        sha256: QUAD_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "ShadowFragment",
        stage: Stage::Fragment,
        glsl: SHADOW_FRAGMENT_GLSL,
        sha256: SHADOW_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "ShadowVertex",
        stage: Stage::Vertex,
        glsl: SHADOW_VERTEX_GLSL,
        sha256: SHADOW_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "ShadowVertexInstanced",
        stage: Stage::Vertex,
        glsl: SHADOW_VERTEX_INSTANCED_GLSL,
        sha256: SHADOW_VERTEX_INSTANCED_GLSL_SHA256,
    },
    ShippedGolden {
        name: "SkyDomeFragment",
        stage: Stage::Fragment,
        glsl: SKY_DOME_FRAGMENT_GLSL,
        sha256: SKY_DOME_FRAGMENT_GLSL_SHA256,
    },
    ShippedGolden {
        name: "SkyDomeVertex",
        stage: Stage::Vertex,
        glsl: SKY_DOME_VERTEX_GLSL,
        sha256: SKY_DOME_VERTEX_GLSL_SHA256,
    },
    ShippedGolden {
        name: "TaaFragment",
        stage: Stage::Fragment,
        glsl: TAA_FRAGMENT_GLSL,
        sha256: TAA_FRAGMENT_GLSL_SHA256,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256;

    #[test]
    fn embedded_goldens_match_their_pinned_digests() {
        for golden in SHIPPED_GOLDENS {
            assert_eq!(
                sha256::hex(golden.glsl.as_bytes()),
                golden.sha256,
                "{} digest moved",
                golden.name
            );
        }
    }

    /// The list is hand-maintained, so a new port can land under
    /// `shaders/generated/` without being pinned. The directory is the source
    /// of truth: every checked-in golden must be embedded here, in tree order.
    #[test]
    fn every_checked_in_golden_is_registered() {
        let generated =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/generated");
        let mut on_disk: Vec<String> = std::fs::read_dir(&generated)
            .expect("read shaders/generated")
            .map(|entry| entry.expect("read entry").path())
            .filter(|path| {
                path.extension().and_then(|extension| extension.to_str()) == Some("glsl")
            })
            .map(|path| {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .expect("golden file name is UTF-8")
                    .to_string()
            })
            .collect();
        on_disk.sort();
        let registered: Vec<String> = SHIPPED_GOLDENS
            .iter()
            .map(|golden| golden.name.to_string())
            .collect();
        assert_eq!(
            registered, on_disk,
            "SHIPPED_GOLDENS must embed every checked-in golden, in tree order"
        );
    }

    #[test]
    fn embedded_goldens_start_at_glsl_450() {
        for golden in SHIPPED_GOLDENS {
            assert!(
                golden.glsl.starts_with("#version 450"),
                "{} must be raw spirv-cross --version 450 output",
                golden.name
            );
            assert!(!golden.glsl.trim().is_empty(), "{} is empty", golden.name);
        }
    }

    /// Every `layout(binding = N, ...)` point a GLSL text declares.
    fn block_bindings(glsl: &str) -> Vec<u32> {
        let mut bindings = Vec::new();
        for line in glsl.lines() {
            let Some(rest) = line.split("binding = ").nth(1) else {
                continue;
            };
            let digits: String = rest
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect();
            if let Ok(binding) = digits.parse::<u32>() {
                bindings.push(binding);
            }
        }
        bindings
    }

    #[test]
    fn ground_shadow_stages_do_not_share_a_uniform_block_binding() {
        // HLSL registers are per stage; a GL uniform block's binding point is
        // program-global. Both stages are linked into one program, so the two
        // `cbuffer`s must not claim the same point: with `register(b0)` in both
        // they did, and the driver either aliases the two buffers or fails the
        // link and `Renderer::new` returns "shadow shader: ...".
        let vertex = block_bindings(GROUND_SHADOW_VERTEX_GLSL);
        let fragment = block_bindings(GROUND_SHADOW_FRAGMENT_GLSL);
        assert_eq!(vertex, vec![0], "GroundShadowFrame keeps binding point 0");
        assert_eq!(
            fragment,
            vec![1],
            "GroundShadowParams must sit on its own binding point"
        );
        for binding in &vertex {
            assert!(
                !fragment.contains(binding),
                "both ground-shadow stages declare binding = {binding}: the blocks \
                 would alias or the program would fail to link"
            );
        }
        // Only stages of the *same program* may not share a point: the quad
        // and downsample programs link their own pairs, and each starts at
        // binding 0, which is legal because binding points are per program.
        // The sky-dome pair is checked by
        // `sky_dome_stages_do_not_share_a_uniform_block_binding`.
    }

    #[test]
    fn sky_dome_stages_do_not_share_a_uniform_block_binding() {
        // The same program-global binding-point rule as ground shadow: the sky
        // vertex and fragment stages are linked into one program, so
        // `register(b0)` in both would make the two blocks alias one point (or
        // fail the link). SkyFrame is binding 0, SkyParams is binding 1.
        let vertex = block_bindings(SKY_DOME_VERTEX_GLSL);
        let fragment = block_bindings(SKY_DOME_FRAGMENT_GLSL);
        assert_eq!(vertex, vec![0], "SkyFrame keeps binding point 0");
        assert_eq!(
            fragment,
            vec![1],
            "SkyParams must sit on its own binding point"
        );
        for binding in &vertex {
            assert!(
                !fragment.contains(binding),
                "both sky-dome stages declare binding = {binding}: the blocks \
                 would alias or the program would fail to link"
            );
        }
    }

    #[test]
    fn modern_pbr_stages_do_not_share_a_uniform_block_binding() {
        // The modern PBR vertex and fragment stages are linked into one
        // program, and both declare a cbuffer: `PbrVertexParams` is binding 0,
        // so `ModernPbrFragmentParams` must sit on its own point or the two
        // blocks alias (or the link fails), exactly like ground shadow and sky
        // dome above.
        let vertex = block_bindings(PBR_VERTEX_GLSL);
        let fragment = block_bindings(MODERN_PBR_FRAGMENT_GLSL);
        assert_eq!(vertex, vec![0], "PbrVertexParams keeps binding point 0");
        assert_eq!(
            fragment,
            vec![1],
            "ModernPbrFragmentParams must sit on its own binding point"
        );
        for binding in &vertex {
            assert!(
                !fragment.contains(binding),
                "both modern PBR stages declare binding = {binding}: the blocks \
                 would alias or the program would fail to link"
            );
        }
    }

    #[test]
    fn pbr_simple_stages_do_not_share_a_uniform_block_binding() {
        // The simple forward PBR vertex and fragment stages are linked into one
        // program, and both declare a cbuffer. The fragment half was ported
        // first and owns binding point 0, so the vertex cbuffer sits on 1:
        // with both at 0 the driver either aliases the two buffers or fails the
        // link, exactly like ground shadow, sky dome and modern PBR above.
        let vertex = block_bindings(PBR_SIMPLE_VERTEX_GLSL);
        let fragment = block_bindings(PBR_FRAGMENT_GLSL);
        assert_eq!(
            vertex,
            vec![1],
            "PbrSimpleVertexParams sits on its own point"
        );
        assert_eq!(fragment, vec![0], "PbrFragmentParams keeps binding point 0");
        for binding in &vertex {
            assert!(
                !fragment.contains(binding),
                "both simple PBR stages declare binding = {binding}: the blocks \
                 would alias or the program would fail to link"
            );
        }
    }

    #[test]
    fn embedded_goldens_carry_no_carriage_returns() {
        // The tree keeps the goldens LF-normalised so the embedded bytes are the
        // same on every platform; the tool itself emits CRLF on Windows.
        for golden in SHIPPED_GOLDENS {
            assert!(
                !golden.glsl.contains('\r'),
                "{} is not LF-normalised",
                golden.name
            );
        }
    }
}
