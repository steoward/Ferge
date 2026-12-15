//! Naming rules `spirv-cross` applies when lowering SPIR-V to GLSL.
//!
//! HLSL keeps a texture and its sampler separate (`Texture2D` + `SamplerState`);
//! GLSL has one combined sampler object, so the lowering has to invent a name.
//! The engine binds samplers by name, which makes the invented name an
//! interface fact rather than a cosmetic detail.

/// Prefix `spirv-cross` puts in front of a combined sampler it had to build.
pub const COMBINED_SAMPLER_PREFIX: &str = "SPIRV_Cross_Combined";

/// The GLSL name of the combined sampler built from one HLSL texture/sampler
/// pair: `SPIRV_Cross_Combined<texture><sampler>`.
///
/// There is no separator between the two source names, so the concatenation
/// order is part of the contract and is pinned by a test.
pub fn combined_sampler_name(texture: &str, sampler: &str) -> String {
    format!("{COMBINED_SAMPLER_PREFIX}{texture}{sampler}")
}

/// True when `name` is a `spirv-cross` combined sampler.
pub fn is_combined_sampler(name: &str) -> bool {
    name.starts_with(COMBINED_SAMPLER_PREFIX)
}

/// The `(texture, sampler)` variable pairs declared in an HLSL source, matched
/// by register index: `Texture2D x : register(tN)` with `SamplerState y :
/// register(sN)`.
pub fn hlsl_texture_sampler_pairs(hlsl: &str) -> Vec<(String, String)> {
    let mut textures: Vec<(u32, String)> = Vec::new();
    let mut samplers: Vec<(u32, String)> = Vec::new();
    for line in hlsl.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let (declaration, register) = match trimmed.split_once(':') {
            Some(parts) => parts,
            None => continue,
        };
        let Some((kind, index)) = register_slot(register) else {
            continue;
        };
        let Some(name) = last_identifier(declaration) else {
            continue;
        };
        match kind {
            't' => textures.push((index, name)),
            's' => samplers.push((index, name)),
            _ => {}
        }
    }
    let mut pairs = Vec::new();
    for (index, texture) in textures {
        if let Some((_, sampler)) = samplers.iter().find(|(slot, _)| *slot == index) {
            pairs.push((texture, sampler.clone()));
        }
    }
    pairs
}

/// Parses `register(t0)` / `register(s0)` into `('t', 0)`.
fn register_slot(register: &str) -> Option<(char, u32)> {
    let open = register.find("register(")?;
    let rest = &register[open + "register(".len()..];
    let mut characters = rest.chars();
    let kind = characters.next()?;
    if kind != 't' && kind != 's' && kind != 'b' && kind != 'u' {
        return None;
    }
    let digits: String = characters.take_while(|character| character.is_ascii_digit()).collect();
    Some((kind, digits.parse().ok()?))
}

/// The last identifier in a declaration (`Texture2D<float4> u_source` ->
/// `u_source`).
fn last_identifier(declaration: &str) -> Option<String> {
    let mut end = declaration.len();
    let bytes: Vec<char> = declaration.chars().collect();
    while end > 0 && !is_identifier_char(bytes[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_identifier_char(bytes[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    Some(bytes[start..end].iter().collect())
}

fn is_identifier_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_sampler_name_is_the_texture_then_the_sampler() {
        assert_eq!(
            combined_sampler_name("u_source", "u_source_sampler"),
            "SPIRV_Cross_Combinedu_sourceu_source_sampler"
        );
        assert!(is_combined_sampler(&combined_sampler_name("a", "b")));
        assert!(!is_combined_sampler("u_source"));
    }

    #[test]
    fn h_register_pairs_are_matched_by_slot() {
        let hlsl = "Texture2D<float4>    u_source         : register(t0);\n\
                    SamplerState         u_source_sampler : register(s0);\n\
                    Texture2D<float4>    u_bloom          : register(t1);\n\
                    SamplerState         u_other_sampler  : register(s1);\n";
        assert_eq!(
            hlsl_texture_sampler_pairs(hlsl),
            vec![
                ("u_source".to_string(), "u_source_sampler".to_string()),
                ("u_bloom".to_string(), "u_other_sampler".to_string()),
            ]
        );
    }

    #[test]
    fn commented_declarations_are_ignored() {
        let hlsl = "// Texture2D<float4> u_old : register(t0);\n\
                    Texture2D<float4> u_source : register(t0);\n\
                    SamplerState u_source_sampler : register(s0);\n";
        assert_eq!(
            hlsl_texture_sampler_pairs(hlsl),
            vec![("u_source".to_string(), "u_source_sampler".to_string())]
        );
    }
}
