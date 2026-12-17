//! CodeWalker XML to Ferge Binary & GLB Converter.
//! Converts extracted GTA 5 .ydr XML dumps into high-performance .bin and .glb 3D models.
//!
//! The XML is treated as untrusted input: the read is size-bounded, every
//! numeric field is checked for finiteness before it can reach a serialized
//! vertex, indices are range-checked against the vertex buffer they belong to,
//! output names cannot escape the output directory, and both output files are
//! staged before either is published.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ow_asset::gta::{GtaVehicleModel, GtaVertex};
use ow_math::{Vec2, Vec3, Vec4};

/// Upper bound for one input XML dump. A vehicle/prop dump is a few MiB; the
/// cap keeps a hostile or accidental multi-gigabyte file from exhausting memory.
const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
/// Upper bound for parsed vertices (about 192 MiB of `GtaVertex`).
const MAX_VERTICES: usize = 4_000_000;
/// Upper bound for parsed indices (64 MiB of `u32`).
const MAX_INDICES: usize = 16_000_000;

const VERTEX_BUFFER_TAG: &str = "<VertexBuffer>";
const VERTEX_BUFFER_END_TAG: &str = "</VertexBuffer>";
const INDEX_BUFFER_TAG: &str = "<IndexBuffer>";
const INDEX_BUFFER_END_TAG: &str = "</IndexBuffer>";
const DATA_START_TAG: &str = "<Data>";
const DATA_END_TAG: &str = "</Data>";

/// Escapes control characters so attacker-controlled text (paths, names) cannot
/// inject lines or terminal escapes into log output.
fn escape_for_message(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() {
            out.extend(character.escape_default());
        } else {
            out.push(character);
        }
    }
    out
}

fn describe_path(path: &Path) -> String {
    escape_for_message(&path.display().to_string())
}

/// Reads a UTF-8 text file without ever buffering more than `limit` bytes.
fn read_text_bounded(path: &Path, limit: u64) -> Result<String, String> {
    let file = fs::File::open(path)
        .map_err(|error| format!("Failed to open {}: {}", describe_path(path), error))?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Failed to read {}: {}", describe_path(path), error))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "{} exceeds the {} byte input limit",
            describe_path(path),
            limit
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", describe_path(path)))
}

/// Parses a float token, rejecting non-finite values (`inf`, `NaN`, overflow).
fn finite_f32(token: &str) -> Option<f32> {
    token.parse::<f32>().ok().filter(|value| value.is_finite())
}

fn finite_token(parts: &[&str], index: usize) -> Option<f32> {
    parts.get(index).and_then(|token| finite_f32(token))
}

fn vec3_from(parts: &[&str], base: usize, fallback: Vec3) -> Vec3 {
    match (
        finite_token(parts, base),
        finite_token(parts, base + 1),
        finite_token(parts, base + 2),
    ) {
        (Some(x), Some(y), Some(z)) => Vec3::new(x, y, z),
        _ => fallback,
    }
}

/// Reads a normal, falling back when it is missing, non-finite or zero-length
/// (a zero-length normal carries no direction and would be a degenerate value).
fn normal_from(parts: &[&str], base: usize) -> Vec3 {
    let normal = vec3_from(parts, base, Vec3::UP);
    if normal.length_squared() == 0.0 {
        Vec3::UP
    } else {
        normal
    }
}

fn vec2_from(parts: &[&str], base: usize, fallback: Vec2) -> Vec2 {
    match (finite_token(parts, base), finite_token(parts, base + 1)) {
        (Some(x), Some(y)) => Vec2::new(x, y),
        _ => fallback,
    }
}

/// Reads a 0..=255 colour channel and clamps it into `0..=1`.
fn color_from(parts: &[&str], base: usize) -> Vec4 {
    let channel = |index: usize| {
        finite_token(parts, index).map_or(1.0, |raw| (raw / 255.0).clamp(0.0, 1.0))
    };
    Vec4::new(
        channel(base),
        channel(base + 1),
        channel(base + 2),
        channel(base + 3),
    )
}

fn check_limit(count: usize, limit: usize, what: &str, xml_path: &Path) -> Result<(), String> {
    if count >= limit {
        Err(format!(
            "{} exceeds the {limit} {what} limit",
            describe_path(xml_path)
        ))
    } else {
        Ok(())
    }
}

fn parse_cw_xml(xml_path: &Path, model_name: &str) -> Result<GtaVehicleModel, String> {
    let content = read_text_bounded(xml_path, MAX_INPUT_BYTES)?;

    let mut vertices: Vec<GtaVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    let mut pos = 0;
    while let Some(vb_start) = content[pos..].find(VERTEX_BUFFER_TAG) {
        let buffer_start = pos + vb_start;
        let after_tag = buffer_start + VERTEX_BUFFER_TAG.len();

        // Only look inside this <VertexBuffer> element: a buffer without
        // <Data> must not consume a later buffer's payload. A missing closing
        // tag falls back to the next opening tag (or EOF) so truncated files
        // still terminate the scan.
        let buffer_end = content[after_tag..]
            .find(VERTEX_BUFFER_END_TAG)
            .map(|offset| after_tag + offset)
            .or_else(|| {
                content[after_tag..]
                    .find(VERTEX_BUFFER_TAG)
                    .map(|offset| after_tag + offset)
            })
            .unwrap_or(content.len());

        let Some(data_offset) = content[after_tag..buffer_end].find(DATA_START_TAG) else {
            pos = buffer_end;
            continue;
        };
        let data_begin = after_tag + data_offset + DATA_START_TAG.len();
        let Some(data_end_offset) = content[data_begin..buffer_end].find(DATA_END_TAG) else {
            return Err(format!("Unterminated <Data> in {}", describe_path(xml_path)));
        };
        let data_end = data_begin + data_end_offset;
        let data = &content[data_begin..data_end];

        let vertex_base = u32::try_from(vertices.len())
            .map_err(|_| format!("Too many vertices in {}", describe_path(xml_path)))?;

        // Parse vertex lines.
        for (line_offset, line) in data.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() < 3 {
                let line_number = content[..data_begin].matches('\n').count() + 1 + line_offset;
                return Err(format!(
                    "Vertex line with fewer than 3 values at line {line_number} of {}",
                    describe_path(xml_path)
                ));
            }

            let position = match (
                finite_token(&parts, 0),
                finite_token(&parts, 1),
                finite_token(&parts, 2),
            ) {
                (Some(x), Some(y), Some(z)) => Vec3::new(x, y, z),
                _ => {
                    let line_number =
                        content[..data_begin].matches('\n').count() + 1 + line_offset;
                    return Err(format!(
                        "Invalid vertex position (expected finite numbers) at line \
                         {line_number} of {}",
                        describe_path(xml_path)
                    ));
                }
            };

            // Typical GTAV1 line:
            // px py pz (0..3) bw0..3 (3..7) bi0..3 (7..11) nx ny nz (11..14)
            // r g b a (14..18) u v (18..20)
            let (normal, uv, color) = if parts.len() >= 20 {
                (
                    normal_from(&parts, 11),
                    vec2_from(&parts, 18, Vec2::ZERO),
                    color_from(&parts, 14),
                )
            } else if parts.len() >= 8 {
                // Simpler layout: pos (0..3), norm (3..6), uv (6..8)
                (
                    normal_from(&parts, 3),
                    vec2_from(&parts, 6, Vec2::ZERO),
                    Vec4::ONE,
                )
            } else {
                (Vec3::UP, Vec2::ZERO, Vec4::ONE)
            };

            check_limit(vertices.len(), MAX_VERTICES, "vertex", xml_path)?;
            vertices.push(GtaVertex::new(position, normal, uv, color));
        }

        // The index buffer belongs to this vertex buffer: never scan past the
        // next <VertexBuffer>.
        let after_data = data_end + DATA_END_TAG.len();
        let index_region_end = content[after_data..]
            .find(VERTEX_BUFFER_TAG)
            .map_or(content.len(), |offset| after_data + offset);

        let mut consumed = after_data;
        if let Some(index_offset) = content[after_data..index_region_end].find(INDEX_BUFFER_TAG) {
            let index_start = after_data + index_offset;
            // Bound the search to this element: a <Data> from a later
            // <IndexBuffer> must not be attributed to an empty one.
            let index_end = content[index_start..index_region_end]
                .find(INDEX_BUFFER_END_TAG)
                .map_or(index_region_end, |offset| index_start + offset);
            let Some(ids_offset) = content[index_start..index_end].find(DATA_START_TAG) else {
                return Err(format!(
                    "<IndexBuffer> without <Data> in {}",
                    describe_path(xml_path)
                ));
            };
            let ids = index_start + ids_offset + DATA_START_TAG.len();
            let Some(ide_offset) = content[ids..index_end].find(DATA_END_TAG) else {
                return Err(format!(
                    "Unterminated <IndexBuffer> <Data> in {}",
                    describe_path(xml_path)
                ));
            };
            let index_data = &content[ids..ids + ide_offset];
            let block_vertices = vertices.len() as u64 - u64::from(vertex_base);

            for token in index_data.split_whitespace() {
                let index = token.parse::<u32>().map_err(|_| {
                    format!(
                        "Invalid index token in <IndexBuffer> <Data> of {}",
                        describe_path(xml_path)
                    )
                })?;
                if u64::from(index) >= block_vertices {
                    return Err(format!(
                        "Index {index} out of range for {block_vertices} vertices in {}",
                        describe_path(xml_path)
                    ));
                }
                check_limit(indices.len(), MAX_INDICES, "index", xml_path)?;
                let global = vertex_base.checked_add(index).ok_or_else(|| {
                    format!(
                        "Index {index} overflows the vertex table in {}",
                        describe_path(xml_path)
                    )
                })?;
                indices.push(global);
            }
            consumed = ids + ide_offset + DATA_END_TAG.len();
        }
        pos = consumed;
    }

    if vertices.is_empty() {
        return Err(format!("No vertices found in {}", describe_path(xml_path)));
    }

    // `triangle_count` truncates, so a partial triangle would be dropped
    // silently by every consumer; reject it here instead.
    if !indices.len().is_multiple_of(3) {
        return Err(format!(
            "Index count {} is not a multiple of 3 in {}",
            indices.len(),
            describe_path(xml_path)
        ));
    }

    let mut bmin = Vec3::new(f32::MAX, f32::MAX, f32::MAX);
    let mut bmax = Vec3::new(f32::MIN, f32::MIN, f32::MIN);
    for v in &vertices {
        bmin = Vec3::new(
            bmin.x.min(v.position.x),
            bmin.y.min(v.position.y),
            bmin.z.min(v.position.z),
        );
        bmax = Vec3::new(
            bmax.x.max(v.position.x),
            bmax.y.max(v.position.y),
            bmax.z.max(v.position.z),
        );
    }

    Ok(GtaVehicleModel {
        name: model_name.to_string(),
        vertices,
        indices,
        bounding_box_min: bmin,
        bounding_box_max: bmax,
        raw_yft_size: 0,
        decompressed_size: 0,
        source_path: xml_path.display().to_string(),
    })
}

/// Rejects names that are not a single, portable file-name component.
///
/// The name is used to build output paths, so separators, drive prefixes,
/// control characters, Windows-invalid characters and reserved device names
/// are all refused.
fn validate_output_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Output name is empty".to_string());
    }
    if name == "." || name == ".." {
        return Err(format!(
            "Output name {} is not a file name",
            escape_for_message(name)
        ));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        // Windows silently strips trailing dots and spaces.
        return Err(format!(
            "Output name {} ends with a dot or space",
            escape_for_message(name)
        ));
    }
    if let Some(character) = name
        .chars()
        .find(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(format!(
            "Output name {} contains the invalid character {:?}",
            escape_for_message(name),
            character
        ));
    }
    const RESERVED_NAMES: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if RESERVED_NAMES.contains(&stem.as_str()) {
        return Err(format!(
            "Output name {} is a reserved device name",
            escape_for_message(name)
        ));
    }
    Ok(())
}

fn output_paths(out_dir: &Path, name: &str) -> Result<(PathBuf, PathBuf), String> {
    validate_output_name(name)?;
    let bin_path = out_dir.join(format!("{name}.bin"));
    let glb_path = out_dir.join(format!("{name}.glb"));
    if bin_path.parent() != Some(out_dir) || glb_path.parent() != Some(out_dir) {
        return Err(format!(
            "Output name {} escapes {}",
            escape_for_message(name),
            describe_path(out_dir)
        ));
    }
    Ok((bin_path, glb_path))
}

/// A collision-free sibling path used for staging and backups.
fn unique_sibling(path: &Path, tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{file_name}.{tag}-{}-{counter}", std::process::id()))
}

fn stage_file(target: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    loop {
        let staged = unique_sibling(target, "tmp");
        match write_new_file(&staged, bytes) {
            Ok(()) => return Ok(staged),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                let _ = fs::remove_file(&staged);
                return Err(format!("Failed to write {}: {}", describe_path(&staged), error));
            }
        }
    }
}

/// Creates `path` exclusively (an existing file or symlink at that path is an
/// `AlreadyExists` error, never followed or replaced) and writes `bytes`.
fn write_new_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)
}

fn rollback(published: &[(PathBuf, Option<PathBuf>)]) {
    for (target, backup) in published.iter().rev() {
        let _ = fs::remove_file(target);
        if let Some(backup) = backup {
            let _ = fs::rename(backup, target);
        }
    }
}

/// Publishes every staged file or none of them: existing outputs are moved
/// aside first and restored if any rename fails.
fn publish(staged: Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
    for (_, target) in &staged {
        if let Ok(metadata) = fs::symlink_metadata(target) {
            if !metadata.is_file() {
                for (staged_path, _) in &staged {
                    let _ = fs::remove_file(staged_path);
                }
                return Err(format!(
                    "Output path {} exists and is not a regular file",
                    describe_path(target)
                ));
            }
        }
    }

    let mut published: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for (index, (staged_path, target)) in staged.iter().enumerate() {
        let backup = if target.exists() {
            let backup = unique_sibling(target, "bak");
            if let Err(error) = fs::rename(target, &backup) {
                rollback(&published);
                for (leftover, _) in &staged[index..] {
                    let _ = fs::remove_file(leftover);
                }
                return Err(format!("Failed to replace {}: {}", describe_path(target), error));
            }
            Some(backup)
        } else {
            None
        };
        if let Err(error) = fs::rename(staged_path, target) {
            if let Some(backup) = backup {
                let _ = fs::rename(&backup, target);
            }
            rollback(&published);
            for (leftover, _) in &staged[index..] {
                let _ = fs::remove_file(leftover);
            }
            return Err(format!("Failed to publish {}: {}", describe_path(target), error));
        }
        published.push((target.clone(), backup));
    }

    for (_, backup) in &published {
        if let Some(backup) = backup {
            let _ = fs::remove_file(backup);
        }
    }
    Ok(())
}

fn write_model_files(
    out_dir: &Path,
    name: &str,
    bin: &[u8],
    glb: &[u8],
) -> Result<(PathBuf, PathBuf), String> {
    let (bin_path, glb_path) = output_paths(out_dir, name)?;
    fs::create_dir_all(out_dir).map_err(|error| {
        format!(
            "Failed to create {}: {}",
            describe_path(out_dir),
            error
        )
    })?;

    let bin_staged = stage_file(&bin_path, bin)?;
    let glb_staged = match stage_file(&glb_path, glb) {
        Ok(path) => path,
        Err(error) => {
            let _ = fs::remove_file(&bin_staged);
            return Err(error);
        }
    };
    publish(vec![(bin_staged, bin_path), (glb_staged, glb_path)])?;
    output_paths(out_dir, name)
}

fn convert_file(xml_path: &Path, out_dir: &Path, name: &str) -> Result<(), String> {
    validate_output_name(name)?;
    let model = parse_cw_xml(xml_path, name)?;
    println!(
        "[CONVERTED] {} -> {} vertices, {} triangles (bounds: {:?} to {:?})",
        escape_for_message(name),
        model.vertex_count(),
        model.triangle_count(),
        model.bounding_box_min,
        model.bounding_box_max
    );

    let bin_bytes = model.to_binary();
    let glb_bytes = model.to_glb();
    let (bin_path, glb_path) = write_model_files(out_dir, name, &bin_bytes, &glb_bytes)?;
    println!(
        "  -> Wrote: {} ({} bytes)",
        describe_path(&bin_path),
        bin_bytes.len()
    );
    println!(
        "  -> Wrote: {} ({} bytes)",
        describe_path(&glb_path),
        glb_bytes.len()
    );
    Ok(())
}

const CONVERSIONS: [(&str, &str); 5] = [
    ("game/assets/extracted/weapons_loose/carbine.xml", "carbine_rifle"),
    ("game/assets/extracted/weapons_loose/pistol.xml", "combat_pistol"),
    ("game/assets/extracted/props_loose/vault_door.xml", "bank_vault_door"),
    ("game/assets/extracted/cash_loose/cash_pile.xml", "cash_pile"),
    (
        "game/assets/extracted/prologue_building_loose/prologue_depot.xml",
        "prologue_bank_building",
    ),
];

fn main() {
    println!("================================================================================");
    println!("     FERGE ENGINE - AUTHENTIC GTA 5 3D MODEL PIPELINE CONVERTER                ");
    println!("================================================================================");

    let out_dir = Path::new("game/assets/models");
    let mut failures = 0usize;
    for (xml_path, name) in CONVERSIONS {
        if let Err(error) = convert_file(Path::new(xml_path), out_dir, name) {
            eprintln!("[ERROR] {name}: {error}");
            failures += 1;
        }
    }

    if failures == 0 {
        println!("================================================================================");
        println!("[OK] All authentic GTA 5 3D models converted successfully to game/assets/models/!");
    } else {
        eprintln!(
            "[FAILED] {} of {} models were not converted",
            failures,
            CONVERSIONS.len()
        );
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "ferge-convert-gta-xml-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.path.join(name);
            fs::write(&path, contents).expect("write temp file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    /// A 20-token GTAV1 vertex line: position, weights, bones, normal, colour, uv.
    fn vertex_line(px: f32, py: f32, pz: f32) -> String {
        format!("{px} {py} {pz} 0 0 0 0 0 0 0 0 0 0 1 0 255 255 255 255 0.5 0.25")
    }

    fn xml_with(lines: &[String]) -> String {
        format!(
            "<Drawable><VertexBuffer><Data>\n{}\n</Data></VertexBuffer></Drawable>",
            lines.join("\n")
        )
    }

    fn parse(xml: &str) -> Result<GtaVehicleModel, String> {
        let dir = TempDir::new();
        let path = dir.write("model.xml", xml);
        parse_cw_xml(&path, "test")
    }

    #[test]
    fn parses_vertex_and_index_buffers() {
        let xml = "<VertexBuffer><Data>\n\
                   1 2 3 0 0 0 0 0 0 0 0 0 1 0 255 0 0 255 0.5 0.25\n\
                   </Data></VertexBuffer>\
                   <IndexBuffer><Data>0 0 0</Data></IndexBuffer>";
        let model = parse(xml).expect("parse");
        assert_eq!(model.vertices.len(), 1);
        let vertex = model.vertices[0];
        assert_eq!(vertex.position, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(vertex.normal, Vec3::UP);
        assert_eq!(vertex.uv, Vec2::new(0.5, 0.25));
        assert_eq!(vertex.color, Vec4::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(model.indices, vec![0, 0, 0]);
    }

    #[test]
    fn index_base_accumulates_across_vertex_buffers() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n{}\n</Data></VertexBuffer>\
             <VertexBuffer><Data>\n{}\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>0 1 1</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0),
            vertex_line(1.0, 0.0, 0.0),
            vertex_line(2.0, 0.0, 0.0),
            vertex_line(3.0, 0.0, 0.0)
        );
        let model = parse(&xml).expect("parse");
        assert_eq!(model.vertices.len(), 4);
        assert_eq!(model.indices, vec![2, 3, 3]);
    }

    #[test]
    fn index_buffer_is_not_taken_from_the_next_vertex_buffer() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>0 0 0</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0),
            vertex_line(1.0, 0.0, 0.0)
        );
        let model = parse(&xml).expect("parse");
        assert_eq!(model.indices, vec![1, 1, 1]);
    }

    #[test]
    fn vertex_buffer_without_data_does_not_consume_index_data() {
        let xml = "<VertexBuffer></VertexBuffer><IndexBuffer><Data>1 2 3</Data></IndexBuffer>";
        let error = parse(xml).expect_err("index data must not become vertices");
        assert!(error.contains("No vertices"), "{error}");
    }

    #[test]
    fn out_of_range_index_is_rejected() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>1</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("index 1 does not exist");
        assert!(error.contains("out of range"), "{error}");
    }

    #[test]
    fn index_overflow_is_rejected_instead_of_panicking() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>4294967295</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0),
            vertex_line(1.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("index overflows the vertex table");
        assert!(error.contains("out of range"), "{error}");
    }

    #[test]
    fn index_token_that_overflows_u32_is_rejected() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>4294967296</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("index does not fit in u32");
        assert!(error.contains("Invalid index token"), "{error}");
    }

    #[test]
    fn non_finite_position_is_rejected() {
        for token in ["inf", "-inf", "nan", "1e999", "not-a-number"] {
            let xml = format!("<VertexBuffer><Data>{token} 0 0\n</Data></VertexBuffer>");
            let error = parse(&xml).expect_err("non-finite position must fail");
            assert!(error.contains("vertex position"), "{token}: {error}");
        }
    }

    #[test]
    fn non_finite_optional_attributes_fall_back_to_defaults() {
        let xml = "<VertexBuffer><Data>\
                   0 0 0 0 0 0 0 0 0 0 0 inf nan -inf inf inf inf nan nan 0\n\
                   </Data></VertexBuffer>";
        let model = parse(xml).expect("parse");
        let vertex = model.vertices[0];
        assert_eq!(vertex.normal, Vec3::UP);
        assert_eq!(vertex.uv, Vec2::ZERO);
        assert_eq!(vertex.color, Vec4::ONE);
        assert!(model.bounding_box_min.x.is_finite());
        assert!(model.bounding_box_max.z.is_finite());
    }

    #[test]
    fn colour_channels_are_clamped() {
        let xml = "<VertexBuffer><Data>\
                   0 0 0 0 0 0 0 0 0 0 0 0 1 0 510 -30 255 0 0 0\n\
                   </Data></VertexBuffer>";
        let model = parse(xml).expect("parse");
        let colour = model.vertices[0].color;
        assert_eq!(colour.x, 1.0);
        assert_eq!(colour.y, 0.0);
        assert_eq!(colour.z, 1.0);
        assert_eq!(colour.w, 0.0);
    }

    #[test]
    fn short_vertex_line_is_rejected_instead_of_dropped() {
        let error = parse("<VertexBuffer><Data>\n5 5\n</Data></VertexBuffer>")
            .expect_err("a two-token vertex line must not be dropped silently");
        assert!(error.contains("fewer than 3"), "{error}");
    }

    #[test]
    fn zero_length_normal_falls_back_to_up() {
        // GTAV1 layout: the normal is tokens 11..14.
        let line = "0 0 0 0 0 0 0 0 0 0 0 0 0 0 255 255 255 255 0.5 0.25".to_string();
        let model = parse(&xml_with(&[line])).expect("parse");
        assert_eq!(model.vertices[0].normal, Vec3::UP);

        // Simple layout: pos 0..3, normal 3..6.
        let model = parse(&xml_with(&["0 0 0 0 0 0 0.5 0.25".to_string()])).expect("parse");
        assert_eq!(model.vertices[0].normal, Vec3::UP);
    }

    #[test]
    fn index_buffer_without_data_is_rejected() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer><IndexBuffer></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("an IndexBuffer without Data is malformed");
        assert!(error.contains("without <Data>"), "{error}");
    }

    #[test]
    fn empty_index_data_is_allowed() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data></Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0)
        );
        let model = parse(&xml).expect("an explicitly empty index buffer is legal");
        assert!(model.indices.is_empty());
    }

    #[test]
    fn index_count_not_a_multiple_of_three_is_rejected() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n{}\n</Data></VertexBuffer>\
             <IndexBuffer><Data>0 1</Data></IndexBuffer>",
            vertex_line(0.0, 0.0, 0.0),
            vertex_line(1.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("a partial triangle must not be truncated");
        assert!(error.contains("multiple of 3"), "{error}");
    }

    #[test]
    fn unterminated_data_block_is_an_error() {
        let error = parse("<VertexBuffer><Data>1 2 3").expect_err("truncated XML");
        assert!(error.contains("Unterminated"), "{error}");
    }

    #[test]
    fn unterminated_index_data_is_an_error() {
        let xml = format!(
            "<VertexBuffer><Data>\n{}\n</Data></VertexBuffer><IndexBuffer><Data>0",
            vertex_line(0.0, 0.0, 0.0)
        );
        let error = parse(&xml).expect_err("truncated index buffer");
        assert!(error.contains("Unterminated"), "{error}");
    }

    #[test]
    fn empty_document_reports_no_vertices() {
        let error = parse("<Drawable></Drawable>").expect_err("no geometry");
        assert!(error.contains("No vertices"), "{error}");
    }

    #[test]
    fn oversized_input_is_rejected() {
        let dir = TempDir::new();
        let path = dir.write("big.xml", "0123456789");
        let error = read_text_bounded(&path, 8).expect_err("over the limit");
        assert!(error.contains("input limit"), "{error}");
        // Exactly at the limit is still accepted.
        assert_eq!(read_text_bounded(&path, 10).expect("at limit"), "0123456789");
    }

    #[test]
    fn invalid_utf8_input_is_rejected() {
        let dir = TempDir::new();
        let path = dir.path().join("bad.xml");
        fs::write(&path, [0x3c, 0xff, 0x3e]).expect("write bytes");
        let error = read_text_bounded(&path, 1024).expect_err("invalid UTF-8");
        assert!(error.contains("UTF-8"), "{error}");
    }

    #[test]
    fn count_limits_are_enforced() {
        let path = Path::new("model.xml");
        assert!(check_limit(0, 1, "vertex", path).is_ok());
        assert!(check_limit(1, 1, "vertex", path).is_err());
    }

    #[test]
    fn messages_escape_control_characters() {
        let escaped = escape_for_message("evil\nname\t\u{1b}[31m");
        assert!(escaped.contains("evil"));
        assert!(!escaped.contains('\n'));
        assert!(!escaped.contains('\t'));
        assert!(!escaped.contains('\u{1b}'));
        assert!(escaped.contains("\\n"));
    }

    #[test]
    fn output_name_traversal_is_rejected() {
        let dir = TempDir::new();
        let out = dir.path().join("out");
        for name in [
            "", ".", "..", "../escape", "..\\escape", "a/b", "a\\b", "C:\\escape", "/abs",
            "con", "NUL.txt", "bad\nname", "name.", "name ", "bad?name",
        ] {
            assert!(
                output_paths(&out, name).is_err(),
                "name {name:?} must be rejected"
            );
        }
        let (bin, glb) = output_paths(&out, "ok.name").expect("valid name");
        assert_eq!(bin, out.join("ok.name.bin"));
        assert_eq!(glb, out.join("ok.name.glb"));
    }

    #[test]
    fn convert_file_never_writes_outside_the_output_directory() {
        let dir = TempDir::new();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).expect("create output dir");
        let xml = dir.write("model.xml", &xml_with(&[vertex_line(0.0, 0.0, 0.0)]));
        convert_file(&xml, &out, "../escape").expect_err("traversal must fail");
        assert!(!dir.path().join("escape.bin").exists());
        assert!(!dir.path().join("escape.glb").exists());
        assert_eq!(fs::read_dir(&out).expect("read dir").count(), 0);
    }

    #[test]
    fn convert_file_writes_and_replaces_both_outputs() {
        let dir = TempDir::new();
        let out = dir.path().join("out");
        let xml = dir.write(
            "model.xml",
            &xml_with(&[
                vertex_line(0.0, 0.0, 0.0),
                vertex_line(1.0, 0.0, 0.0),
            ]),
        );
        convert_file(&xml, &out, "model").expect("convert");

        let (bin_path, glb_path) = output_paths(&out, "model").expect("paths");
        let bin = fs::read(&bin_path).expect("read bin");
        let glb = fs::read(&glb_path).expect("read glb");
        assert_eq!(&bin[..8], b"FERGEMSH");
        assert_eq!(&glb[..4], b"glTF");
        assert_eq!(
            u32::from_le_bytes(bin[12..16].try_into().expect("vertex count")),
            2
        );

        // Re-running replaces both files and leaves no staging files behind.
        let xml = dir.write("model2.xml", &xml_with(&[vertex_line(0.0, 0.0, 0.0)]));
        convert_file(&xml, &out, "model").expect("reconvert");
        let bin = fs::read(&bin_path).expect("read bin");
        assert_eq!(
            u32::from_le_bytes(bin[12..16].try_into().expect("vertex count")),
            1
        );
        let mut entries: Vec<String> = fs::read_dir(&out)
            .expect("read dir")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["model.bin".to_string(), "model.glb".to_string()]);
    }

    #[test]
    fn failed_publish_leaves_no_partial_outputs() {
        let dir = TempDir::new();
        let out = dir.path().join("out");
        fs::create_dir_all(out.join("model.glb")).expect("blocking directory");
        let xml = dir.write("model.xml", &xml_with(&[vertex_line(0.0, 0.0, 0.0)]));
        let error = convert_file(&xml, &out, "model").expect_err("glb target is a directory");
        assert!(error.contains("not a regular file"), "{error}");
        assert!(!out.join("model.bin").exists());
        assert!(out.join("model.glb").is_dir());
        let leftovers: Vec<String> = fs::read_dir(&out)
            .expect("read dir")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|name| name != "model.glb")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn staging_never_follows_or_replaces_an_existing_path() {
        let dir = TempDir::new();
        let planted = dir.path().join("planted.tmp");
        fs::write(&planted, b"keep").expect("plant");

        let error = write_new_file(&planted, b"converted").expect_err("must not overwrite");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&planted).expect("read planted"), b"keep");

        let fresh = dir.path().join("fresh.tmp");
        write_new_file(&fresh, b"converted").expect("create fresh");
        assert_eq!(fs::read(&fresh).expect("read fresh"), b"converted");
    }

    #[cfg(unix)]
    #[test]
    fn staging_does_not_follow_a_planted_symlink() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"keep").expect("write outside");
        let planted = dir.path().join("planted.tmp");
        symlink(&outside, &planted).expect("plant symlink");

        let error = write_new_file(&planted, b"converted").expect_err("must not follow");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&outside).expect("read outside"), b"keep");
    }
}
