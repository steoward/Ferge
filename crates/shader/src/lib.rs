//! HLSL -> SPIR-V -> GLSL translation for Ferge.
//!
//! Shells out to the Vulkan SDK tools (`dxc`, `spirv-val`, `spirv-cross`,
//! `glslangValidator`); links nothing and pulls in no external crates. A
//! machine without the toolchain is a typed, testable state
//! ([`TranslateError::ToolchainAbsent`]), never a panic and never an empty
//! shader string.
//!
//! Contract: `docs/design/hlsl-shader-path.md`.

#[cfg(test)]
mod fake_tools;

pub mod golden;
pub mod interface;
pub mod sha256;
pub mod shipped;
pub mod toolchain;
pub mod translate;

pub use golden::{GoldenError, GoldenSet, ShaderJob, VerifyOutcome};
pub use interface::{combined_sampler_name, hlsl_texture_sampler_pairs, is_combined_sampler};
pub use toolchain::{MissingToolchain, ToolVersions, Toolchain};
pub use translate::{
    cache_key_material, Stage, TranslateError, Translation, TranslationRequest, Translator,
    DXC_FLAGS, GLSL_VERSION, SPIRV_MAGIC,
};
