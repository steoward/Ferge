use ow_math::{Vec3, Vec4};

/// Clamps to `[0, 1]`, mapping NaN to 0 and `+inf` to 1.
///
/// The comparison form is deliberate: `f32::clamp` propagates NaN, so
/// `NaN.clamp(0.0, 1.0)` is still NaN and would reach the lighting uniforms as
/// a NaN PBR factor (the same trap [`crate::light`] documents in `bounded`).
fn bounded_unit(value: f32) -> f32 {
    if value > 0.0 {
        value.min(1.0)
    } else {
        0.0
    }
}

/// `value` when every component is finite, else `fallback`.
fn finite_vec4_or(value: Vec4, fallback: Vec4) -> Vec4 {
    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() && value.w.is_finite() {
        value
    } else {
        fallback
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaterialProperty {
    Float(f32),
    Vec2(ow_math::Vec2),
    Vec3(Vec3),
    Vec4(Vec4),
    Int(i32),
    Bool(bool),
    Texture(u32),
}

/// Surface appearance for one draw, as the lighting paths consume it.
///
/// The fields mirror exactly what the software (`DeferredFrame`) and GPU
/// (`GpuDeferred`) shading paths read: base colour, metallic, roughness and the
/// authored `properties` map. Presentation flags that no path reads (custom
/// shader, emissive, alpha, double-sided, wireframe) have no place here: a
/// silently ignored authoring knob is worse than a missing one.
#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub properties: std::collections::HashMap<String, MaterialProperty>,
    pub base_color: Vec4,
    pub metallic: f32,
    pub roughness: f32,
}

impl Material {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            properties: std::collections::HashMap::new(),
            base_color: Vec4::new(1.0, 1.0, 1.0, 1.0),
            metallic: 0.0,
            roughness: 0.5,
        }
    }

    /// Sets the albedo; a non-finite colour keeps the default opaque white
    /// instead of poisoning the albedo uniform.
    pub fn with_base_color(mut self, color: Vec4) -> Self {
        self.base_color = finite_vec4_or(color, Vec4::ONE);
        self
    }

    pub fn with_metallic(mut self, metallic: f32) -> Self {
        self.metallic = bounded_unit(metallic);
        self
    }

    pub fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = bounded_unit(roughness);
        self
    }

    pub fn set_property(&mut self, name: impl Into<String>, property: MaterialProperty) {
        self.properties.insert(name.into(), property);
    }

    pub fn get_property(&self, name: &str) -> Option<&MaterialProperty> {
        self.properties.get(name)
    }
}

#[derive(Debug, Clone)]
pub struct Texture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub data: Vec<u8>,
    pub mip_levels: u32,
    pub is_cubemap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    R8,
    RG8,
    RGB8,
    RGBA8,
    R16F,
    RG16F,
    RGB16F,
    RGBA16F,
    R32F,
    RG32F,
    RGB32F,
    RGBA32F,
    Depth16,
    Depth24,
    Depth32F,
    Depth24Stencil8,
    BC1,
    BC3,
    BC5,
    BC7,
}

impl Texture {
    pub fn new(name: impl Into<String>, width: u32, height: u32, format: TextureFormat) -> Self {
        Self {
            name: name.into(),
            width,
            height,
            format,
            data: Vec::new(),
            mip_levels: 1,
            is_cubemap: false,
        }
    }

    pub fn with_data(mut self, data: Vec<u8>) -> Self {
        self.data = data;
        self
    }

    pub fn with_mip_levels(mut self, mip_levels: u32) -> Self {
        self.mip_levels = mip_levels;
        self
    }

    pub fn with_cubemap(mut self, is_cubemap: bool) -> Self {
        self.is_cubemap = is_cubemap;
        self
    }

    /// Approximate payload size for one mip level of this texture.
    ///
    /// Dimensions are multiplied in `usize` and saturate instead of
    /// overflowing `u32` (the fields are public and may be huge).
    pub fn size_in_bytes(&self) -> usize {
        let bpp = match self.format {
            TextureFormat::R8 => 1,
            TextureFormat::RG8 => 2,
            TextureFormat::RGB8 => 3,
            TextureFormat::RGBA8 => 4,
            TextureFormat::R16F => 2,
            TextureFormat::RG16F => 4,
            TextureFormat::RGB16F => 6,
            TextureFormat::RGBA16F => 8,
            TextureFormat::R32F => 4,
            TextureFormat::RG32F => 8,
            TextureFormat::RGB32F => 12,
            TextureFormat::RGBA32F => 16,
            TextureFormat::Depth16 => 2,
            TextureFormat::Depth24 => 3,
            TextureFormat::Depth32F => 4,
            TextureFormat::Depth24Stencil8 => 4,
            TextureFormat::BC1 => 1,
            TextureFormat::BC3 => 1,
            TextureFormat::BC5 => 1,
            TextureFormat::BC7 => 1,
        };
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(bpp)
    }

    /// Fetches a pixel as Vec4 (r, g, b, a in [0.0, 1.0]).
    ///
    /// Indexing is done in `usize` with checked arithmetic by the per-format
    /// texel readers, so huge public dimensions cannot overflow or panic.
    pub fn get_pixel_vec4(&self, x: u32, y: u32) -> Vec4 {
        if self.width == 0 || self.height == 0 || self.data.is_empty() {
            return Vec4::ONE;
        }
        let clamped_x = x.min(self.width - 1);
        let clamped_y = y.min(self.height - 1);

        match self.format {
            TextureFormat::RGBA8 => rgba8_texel(&self.data, self.width, clamped_x, clamped_y),
            TextureFormat::RGB8 => rgb8_texel(&self.data, self.width, clamped_x, clamped_y),
            TextureFormat::R8 => r8_texel(&self.data, self.width, clamped_x, clamped_y),
            _ => Vec4::ONE,
        }
    }

    /// Samples texture at normalized UV coordinates using nearest-neighbor filtering.
    pub fn sample_nearest(&self, u: f32, v: f32) -> Vec4 {
        if self.width == 0 || self.height == 0 || self.data.is_empty() {
            return Vec4::ONE;
        }
        let u_wrapped = u.rem_euclid(1.0);
        let v_wrapped = v.rem_euclid(1.0);
        let x = ((u_wrapped * self.width as f32).floor() as u32).min(self.width - 1);
        let y = ((v_wrapped * self.height as f32).floor() as u32).min(self.height - 1);
        self.get_pixel_vec4(x, y)
    }

    /// Samples texture at normalized UV coordinates using bilinear filtering with repeat wrapping.
    ///
    /// The texture format is dispatched once per call; the four texel fetches
    /// then run through a decoder specialized for that layout instead of
    /// re-matching the format for every fetch.
    ///
    /// Non-finite coordinates (NaN or infinities) are treated as `0.0`:
    /// `rem_euclid` would otherwise propagate NaN into the interpolation
    /// weights and every channel of the result.
    pub fn sample_bilinear(&self, u: f32, v: f32) -> Vec4 {
        if self.width == 0 || self.height == 0 || self.data.is_empty() {
            return Vec4::ONE;
        }

        let u = if u.is_finite() { u } else { 0.0 };
        let v = if v.is_finite() { v } else { 0.0 };

        let u_wrapped = u.rem_euclid(1.0);
        let v_wrapped = v.rem_euclid(1.0);

        let fx = u_wrapped * (self.width as f32) - 0.5;
        let fy = v_wrapped * (self.height as f32) - 0.5;

        let x0 = (fx.floor() as i64).rem_euclid(self.width as i64) as u32;
        let y0 = (fy.floor() as i64).rem_euclid(self.height as i64) as u32;
        let x1 = (x0 + 1) % self.width;
        let y1 = (y0 + 1) % self.height;

        let frac_x = fx - fx.floor();
        let frac_y = fy - fy.floor();

        match self.format {
            TextureFormat::RGBA8 => bilinear_mix(
                rgba8_texel(&self.data, self.width, x0, y0),
                rgba8_texel(&self.data, self.width, x1, y0),
                rgba8_texel(&self.data, self.width, x0, y1),
                rgba8_texel(&self.data, self.width, x1, y1),
                frac_x,
                frac_y,
            ),
            TextureFormat::RGB8 => bilinear_mix(
                rgb8_texel(&self.data, self.width, x0, y0),
                rgb8_texel(&self.data, self.width, x1, y0),
                rgb8_texel(&self.data, self.width, x0, y1),
                rgb8_texel(&self.data, self.width, x1, y1),
                frac_x,
                frac_y,
            ),
            TextureFormat::R8 => bilinear_mix(
                r8_texel(&self.data, self.width, x0, y0),
                r8_texel(&self.data, self.width, x1, y0),
                r8_texel(&self.data, self.width, x0, y1),
                r8_texel(&self.data, self.width, x1, y1),
                frac_x,
                frac_y,
            ),
            // `get_pixel_vec4` returns opaque white for every other format;
            // bilinear interpolation of a constant is that same constant.
            _ => Vec4::ONE,
        }
    }
}

/// Row-major texel index, computed in `u64` and narrowed to `usize`.
///
/// `width`, `x` and `y` are all `u32`, so `y * width + x` can exceed a 32-bit
/// `usize` even though each input is a valid field value. `None` means the
/// index cannot address memory on this target.
#[inline]
fn texel_index(width: u32, x: u32, y: u32) -> Option<usize> {
    usize::try_from((y as u64) * (width as u64) + (x as u64)).ok()
}

/// Reads one RGBA8 texel, falling back to opaque white when it lies outside
/// `data` (the same contract as [`Texture::get_pixel_vec4`]).
#[inline]
fn rgba8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    // `texel_index` does the row-major math in u64 and rejects indices that
    // do not fit `usize`; the byte offset is checked as well.
    let Some(index) = texel_index(width, x, y) else {
        return Vec4::ONE;
    };
    let Some(texel) = index
        .checked_mul(4)
        .and_then(|offset| data.get(offset..))
        .and_then(|tail| tail.get(..4))
    else {
        return Vec4::ONE;
    };
    Vec4::new(
        texel[0] as f32 / 255.0,
        texel[1] as f32 / 255.0,
        texel[2] as f32 / 255.0,
        texel[3] as f32 / 255.0,
    )
}

/// Reads one RGB8 texel, falling back to opaque white when it lies outside
/// `data` (the same contract as [`Texture::get_pixel_vec4`]).
#[inline]
fn rgb8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    let Some(index) = texel_index(width, x, y) else {
        return Vec4::ONE;
    };
    let Some(texel) = index
        .checked_mul(3)
        .and_then(|offset| data.get(offset..))
        .and_then(|tail| tail.get(..3))
    else {
        return Vec4::ONE;
    };
    Vec4::new(
        texel[0] as f32 / 255.0,
        texel[1] as f32 / 255.0,
        texel[2] as f32 / 255.0,
        1.0,
    )
}

/// Reads one R8 texel, falling back to opaque white when it lies outside
/// `data` (the same contract as [`Texture::get_pixel_vec4`]).
#[inline]
fn r8_texel(data: &[u8], width: u32, x: u32, y: u32) -> Vec4 {
    let Some(index) = texel_index(width, x, y) else {
        return Vec4::ONE;
    };
    let Some(&value) = data.get(index) else {
        return Vec4::ONE;
    };
    let value = value as f32 / 255.0;
    Vec4::new(value, value, value, 1.0)
}

/// Bilinear blend of four texels: `c00`/`c10` on the top row, `c01`/`c11` on
/// the bottom row.
#[inline]
fn bilinear_mix(c00: Vec4, c10: Vec4, c01: Vec4, c11: Vec4, frac_x: f32, frac_y: f32) -> Vec4 {
    let top = lerp_vec4(c00, c10, frac_x);
    let bottom = lerp_vec4(c01, c11, frac_x);
    lerp_vec4(top, bottom, frac_y)
}

#[inline]
fn lerp_vec4(a: Vec4, b: Vec4, t: f32) -> Vec4 {
    Vec4::new(
        a.x + (b.x - a.x) * t,
        a.y + (b.y - a.y) * t,
        a.z + (b.z - a.z) * t,
        a.w + (b.w - a.w) * t,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_FORMATS: [TextureFormat; 20] = [
        TextureFormat::R8,
        TextureFormat::RG8,
        TextureFormat::RGB8,
        TextureFormat::RGBA8,
        TextureFormat::R16F,
        TextureFormat::RG16F,
        TextureFormat::RGB16F,
        TextureFormat::RGBA16F,
        TextureFormat::R32F,
        TextureFormat::RG32F,
        TextureFormat::RGB32F,
        TextureFormat::RGBA32F,
        TextureFormat::Depth16,
        TextureFormat::Depth24,
        TextureFormat::Depth32F,
        TextureFormat::Depth24Stencil8,
        TextureFormat::BC1,
        TextureFormat::BC3,
        TextureFormat::BC5,
        TextureFormat::BC7,
    ];

    fn test_data(len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i * 37 + 11) % 256) as u8).collect()
    }

    /// The pre-specialization implementation, kept verbatim as the oracle.
    fn legacy_sample_bilinear(texture: &Texture, u: f32, v: f32) -> Vec4 {
        if texture.width == 0 || texture.height == 0 || texture.data.is_empty() {
            return Vec4::ONE;
        }

        let u_wrapped = u.rem_euclid(1.0);
        let v_wrapped = v.rem_euclid(1.0);

        let fx = u_wrapped * (texture.width as f32) - 0.5;
        let fy = v_wrapped * (texture.height as f32) - 0.5;

        let x0 = (fx.floor() as i64).rem_euclid(texture.width as i64) as u32;
        let y0 = (fy.floor() as i64).rem_euclid(texture.height as i64) as u32;
        let x1 = (x0 + 1) % texture.width;
        let y1 = (y0 + 1) % texture.height;

        let frac_x = fx - fx.floor();
        let frac_y = fy - fy.floor();

        let c00 = texture.get_pixel_vec4(x0, y0);
        let c10 = texture.get_pixel_vec4(x1, y0);
        let c01 = texture.get_pixel_vec4(x0, y1);
        let c11 = texture.get_pixel_vec4(x1, y1);

        let top = lerp_vec4(c00, c10, frac_x);
        let bottom = lerp_vec4(c01, c11, frac_x);

        lerp_vec4(top, bottom, frac_y)
    }

    /// UVs covering repeat wrapping in both directions, texel edges and
    /// centres, and pathological finite magnitudes.
    fn coordinate_grid(width: u32, height: u32) -> Vec<f32> {
        let mut coords = vec![
            -1.0e30, -2.75, -1.0, -0.5, -1.0e-6, 0.0, 1.0e-6, 0.25, 0.5, 0.75,
            1.0 - 1.0e-6, 0.999, 1.0, 1.0 + 1.0e-6, 1.5, 2.5, 1.0e30,
        ];
        for edge in 0..=width {
            coords.push(edge as f32 / width as f32);
        }
        for edge in 0..=height {
            coords.push(edge as f32 / height as f32);
        }
        coords
    }

    fn data_len(format: TextureFormat, width: u32, height: u32) -> usize {
        let texels = (width * height) as usize;
        match format {
            TextureFormat::R8 => texels,
            TextureFormat::RGB8 => texels * 3,
            _ => texels * 4,
        }
    }

    #[test]
    fn test_sample_bilinear_matches_legacy_for_all_formats() {
        let dimensions = [(1u32, 1u32), (3, 2), (4, 3), (7, 5)];
        for format in ALL_FORMATS {
            for (width, height) in dimensions {
                let texture = Texture::new("test", width, height, format)
                    .with_data(test_data(data_len(format, width, height)));
                let u_coords = coordinate_grid(width, height);
                let v_coords = coordinate_grid(height, width);
                for &u in &u_coords {
                    for &v in &v_coords {
                        assert_eq!(
                            texture.sample_bilinear(u, v),
                            legacy_sample_bilinear(&texture, u, v),
                            "format {format:?} {width}x{height} at ({u}, {v})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_sample_bilinear_repeat_wrapping_and_edges() {
        let texture = Texture::new("wrap", 5, 3, TextureFormat::RGBA8)
            .with_data(test_data(5 * 3 * 4));
        // Binary fractions keep the +/-1 period shift exactly representable.
        let coords = [-2.0f32, -1.0, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0, 1.25, 2.0];
        for u in coords {
            for v in coords {
                let base = texture.sample_bilinear(u, v);
                assert_eq!(texture.sample_bilinear(u + 1.0, v), base, "u period ({u}, {v})");
                assert_eq!(texture.sample_bilinear(u - 1.0, v), base, "u period ({u}, {v})");
                assert_eq!(texture.sample_bilinear(u, v + 1.0), base, "v period ({u}, {v})");
                assert_eq!(texture.sample_bilinear(u, v - 1.0), base, "v period ({u}, {v})");
                assert_eq!(
                    base,
                    legacy_sample_bilinear(&texture, u, v),
                    "legacy match ({u}, {v})"
                );
            }
        }
    }

    #[test]
    fn test_sample_bilinear_non_finite_coordinates() {
        let texture = Texture::new("nan", 4, 3, TextureFormat::RGBA8)
            .with_data(test_data(4 * 3 * 4));
        let origin = texture.sample_bilinear(0.0, 0.0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for (u, v) in [(bad, 0.25), (0.25, bad), (bad, bad)] {
                let sampled = texture.sample_bilinear(u, v);
                for channel in [sampled.x, sampled.y, sampled.z, sampled.w] {
                    assert!(channel.is_finite(), "non-finite channel at ({u}, {v})");
                }
                let finite_u = if u.is_finite() { u } else { 0.0 };
                let finite_v = if v.is_finite() { v } else { 0.0 };
                assert_eq!(
                    sampled,
                    texture.sample_bilinear(finite_u, finite_v),
                    "non-finite coordinate should sample as 0.0 at ({u}, {v})"
                );
            }
        }
        assert_eq!(texture.sample_bilinear(f32::NAN, f32::INFINITY), origin);
    }

    #[test]
    fn test_sample_bilinear_bounds_checks() {
        // Data shorter than width * height * bpp: out-of-range texels fall
        // back to opaque white instead of panicking.
        for format in [
            TextureFormat::R8,
            TextureFormat::RGB8,
            TextureFormat::RGBA8,
        ] {
            let texture =
                Texture::new("short", 4, 3, format).with_data(test_data(5));
            for u in coordinate_grid(4, 3) {
                for v in coordinate_grid(3, 4) {
                    assert_eq!(
                        texture.sample_bilinear(u, v),
                        legacy_sample_bilinear(&texture, u, v),
                        "truncated {format:?} at ({u}, {v})"
                    );
                }
            }
        }

        // Empty payload and zero dimensions short-circuit to opaque white.
        let empty = Texture::new("empty", 4, 4, TextureFormat::RGBA8);
        assert_eq!(empty.sample_bilinear(0.3, 0.7), Vec4::ONE);
        let zero_width =
            Texture::new("zero-w", 0, 4, TextureFormat::RGBA8).with_data(vec![1, 2, 3, 4]);
        assert_eq!(zero_width.sample_bilinear(0.3, 0.7), Vec4::ONE);
        let zero_height =
            Texture::new("zero-h", 4, 0, TextureFormat::R8).with_data(vec![1, 2, 3, 4]);
        assert_eq!(zero_height.sample_bilinear(0.3, 0.7), Vec4::ONE);

        // A one-texel texture samples that texel everywhere.
        let one = Texture::new("one", 1, 1, TextureFormat::RGBA8)
            .with_data(vec![10, 20, 30, 40]);
        let expected = one.get_pixel_vec4(0, 0);
        for u in [-3.5, 0.0, 0.25, 0.5, 1.0, 7.25] {
            assert_eq!(one.sample_bilinear(u, u), expected);
        }
    }

    #[test]
    fn test_huge_public_dimensions_do_not_overflow() {
        // `width`/`height` are public fields: a pathological texture must not
        // panic on u32 index multiplication or usize byte-offset overflow.
        for format in [TextureFormat::R8, TextureFormat::RGB8, TextureFormat::RGBA8] {
            let texture = Texture::new("huge", u32::MAX, u32::MAX, format)
                .with_data(test_data(64));
            for (x, y) in [(0, 2), (1, u32::MAX), (u32::MAX, u32::MAX)] {
                let sampled = texture.get_pixel_vec4(x, y);
                for channel in [sampled.x, sampled.y, sampled.z, sampled.w] {
                    assert!(channel.is_finite(), "{format:?} at ({x}, {y})");
                }
            }
            assert!(texture.size_in_bytes() > 0);
        }

        // RGBA8 at u32::MAX x u32::MAX cannot be represented: it saturates
        // rather than wrapping or overflowing.
        let huge = Texture::new("huge", u32::MAX, u32::MAX, TextureFormat::RGBA8);
        assert_eq!(huge.size_in_bytes(), usize::MAX);
    }

    #[test]
    fn test_samplers_at_huge_public_dimensions_do_not_overflow() {
        // `sample_nearest`/`sample_bilinear` multiply the public width by a
        // texel coordinate. At u32::MAX dimensions that product does not fit a
        // 32-bit usize, so the readers must reject it instead of panicking.
        for format in [TextureFormat::R8, TextureFormat::RGB8, TextureFormat::RGBA8] {
            for (width, height) in [
                (u32::MAX, u32::MAX),
                (u32::MAX, 1),
                (1, u32::MAX),
            ] {
                let texture =
                    Texture::new("huge", width, height, format).with_data(test_data(64));
                for (u, v) in [
                    (0.0, 0.0),
                    (0.25, 0.75),
                    (0.5, 0.5),
                    (0.999, 0.001),
                    (f32::NAN, f32::INFINITY),
                ] {
                    for sampled in [
                        texture.sample_nearest(u, v),
                        texture.sample_bilinear(u, v),
                    ] {
                        for channel in [sampled.x, sampled.y, sampled.z, sampled.w] {
                            assert!(
                                channel.is_finite(),
                                "{format:?} {width}x{height} at ({u}, {v})"
                            );
                        }
                    }
                }
            }
        }

        // The index helper is the checked arithmetic the readers rely on: the
        // largest u32 texel index fits a 64-bit usize but not a 32-bit one.
        let largest = texel_index(u32::MAX, u32::MAX, u32::MAX);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(largest, Some((u32::MAX as usize) * (u32::MAX as usize) + u32::MAX as usize));
        #[cfg(target_pointer_width = "32")]
        assert_eq!(largest, None);
    }

    /// `sample_nearest` wraps by one period in both axes, clamps to the last
    /// texel, and agrees with `get_pixel_vec4` at the texel it selects.
    ///
    /// Non-finite coordinates are part of the hostile-input contract: the
    /// saturating float→int cast must never panic or index past the data, and
    /// every returned channel stays finite.
    #[test]
    fn sample_nearest_wraps_clamps_and_survives_non_finite_coordinates() {
        let texture = Texture::new("nearest", 4, 3, TextureFormat::RGBA8)
            .with_data(test_data(4 * 3 * 4));
        let coords = [-2.0f32, -1.0, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0, 1.25, 2.0];
        for u in coords {
            for v in coords {
                let base = texture.sample_nearest(u, v);
                assert_eq!(texture.sample_nearest(u + 1.0, v), base, "u period ({u}, {v})");
                assert_eq!(texture.sample_nearest(u, v + 1.0), base, "v period ({u}, {v})");
                let expected = texture.get_pixel_vec4(
                    ((u.rem_euclid(1.0) * 4.0).floor() as u32).min(3),
                    ((v.rem_euclid(1.0) * 3.0).floor() as u32).min(2),
                );
                assert_eq!(base, expected, "texel selection ({u}, {v})");
            }
        }

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let sampled = texture.sample_nearest(bad, bad);
            for channel in [sampled.x, sampled.y, sampled.z, sampled.w] {
                assert!(channel.is_finite(), "non-finite channel for {bad}");
            }
        }

        // Out-of-range pixel coordinates clamp to the edge texel instead of
        // reading past the payload.
        assert_eq!(texture.get_pixel_vec4(u32::MAX, u32::MAX), texture.get_pixel_vec4(3, 2));

        // Zero-sized and empty textures short-circuit to opaque white.
        for empty in [
            Texture::new("zero-w", 0, 3, TextureFormat::RGBA8).with_data(vec![1, 2, 3, 4]),
            Texture::new("zero-h", 3, 0, TextureFormat::RGBA8).with_data(vec![1, 2, 3, 4]),
            Texture::new("no-data", 3, 3, TextureFormat::RGBA8),
        ] {
            assert_eq!(empty.sample_nearest(0.5, 0.5), Vec4::ONE);
        }
    }

    /// Property lookups return exactly the stored variant: no default and no
    /// type coercion live in `Material`, so a missing name is `None` and a
    /// name re-written with another type returns the new variant. Consumers
    /// own their defaults for missing/mistyped properties.
    #[test]
    fn properties_round_trip_exactly_with_no_type_coercion() {
        let mut material = Material::new("props");
        assert_eq!(material.get_property("missing"), None);

        let entries = [
            ("float", MaterialProperty::Float(0.25)),
            ("vec2", MaterialProperty::Vec2(ow_math::Vec2::new(1.0, 2.0))),
            ("vec3", MaterialProperty::Vec3(Vec3::new(1.0, 2.0, 3.0))),
            ("vec4", MaterialProperty::Vec4(Vec4::new(1.0, 2.0, 3.0, 4.0))),
            ("int", MaterialProperty::Int(-7)),
            ("bool", MaterialProperty::Bool(true)),
            ("texture", MaterialProperty::Texture(42)),
        ];
        for (name, property) in entries {
            material.set_property(name, property);
            assert_eq!(material.get_property(name), Some(&property), "{name}");
        }

        // Overwriting a name replaces the old type; a lookup never coerces it
        // to what an earlier reader expected.
        material.set_property("float", MaterialProperty::Int(7));
        assert_eq!(material.get_property("float"), Some(&MaterialProperty::Int(7)));
        assert!(matches!(material.get_property("float"), Some(MaterialProperty::Int(_))));
    }

    /// The scalar material setters map every non-finite value onto a legal
    /// member of `[0, 1]` (qa-render sweep: setter → shader uniform).
    ///
    /// `f32::clamp` is not enough on its own: it propagates NaN, so a NaN
    /// metallic/roughness used to land in the PBR uniforms unchanged. Both
    /// lighting paths sanitise again when they derive their shading inputs, so
    /// this pins the *state* half of the guard, which nothing else covers.
    #[test]
    fn material_scalar_setters_map_non_finite_to_a_legal_factor() {
        assert!(f32::NAN.clamp(0.0, 1.0).is_nan(), "clamp alone lets NaN through");
        // NaN and -inf collapse to 0, +inf saturates to 1: every input yields a
        // legal factor instead of a NaN uniform.
        for (set, expected) in [
            (f32::NAN, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::INFINITY, 1.0),
        ] {
            let material = Material::new("poisoned").with_metallic(set).with_roughness(set);
            assert_eq!(material.metallic, expected, "metallic from {set}");
            assert_eq!(material.roughness, expected, "roughness from {set}");
        }
        // Finite inputs are still clamped into range, not merely passed on.
        let material = Material::new("range").with_metallic(-3.0).with_roughness(9.0);
        assert_eq!((material.metallic, material.roughness), (0.0, 1.0));
        let material = Material::new("inside").with_metallic(0.25).with_roughness(0.75);
        assert_eq!((material.metallic, material.roughness), (0.25, 0.75));
    }

    /// A non-finite albedo falls back to opaque white instead of reaching the
    /// albedo uniform as NaN.
    #[test]
    fn material_base_color_setter_rejects_non_finite_components() {
        let poisoned = [
            Vec4::new(f32::NAN, 0.0, 0.0, 1.0),
            Vec4::new(0.0, f32::INFINITY, 0.0, 1.0),
            Vec4::new(0.0, 0.0, f32::NEG_INFINITY, 1.0),
            Vec4::new(0.0, 0.0, 0.0, f32::NAN),
        ];
        for color in poisoned {
            let material = Material::new("poisoned").with_base_color(color);
            assert_eq!(material.base_color, Vec4::ONE, "albedo from {color:?}");
        }
        let kept = Vec4::new(0.25, 0.5, 0.75, 0.5);
        assert_eq!(
            Material::new("kept").with_base_color(kept).base_color,
            kept,
            "a finite albedo is kept exactly, alpha included"
        );
    }
}
