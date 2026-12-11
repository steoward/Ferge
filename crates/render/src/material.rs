use ow_math::{Vec3, Vec4};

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

#[derive(Debug, Clone)]
pub struct Material {
    pub name: String,
    pub shader: Option<crate::shader::ShaderProgram>,
    pub properties: std::collections::HashMap<String, MaterialProperty>,
    pub base_color: Vec4,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: Vec3,
    pub alpha: f32,
    pub double_sided: bool,
    pub wireframe: bool,
}

impl Material {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            shader: None,
            properties: std::collections::HashMap::new(),
            base_color: Vec4::new(1.0, 1.0, 1.0, 1.0),
            metallic: 0.0,
            roughness: 0.5,
            emissive: Vec3::ZERO,
            alpha: 1.0,
            double_sided: false,
            wireframe: false,
        }
    }

    pub fn with_base_color(mut self, color: Vec4) -> Self {
        self.base_color = color;
        self
    }

    pub fn with_metallic(mut self, metallic: f32) -> Self {
        self.metallic = metallic.clamp(0.0, 1.0);
        self
    }

    pub fn with_roughness(mut self, roughness: f32) -> Self {
        self.roughness = roughness.clamp(0.0, 1.0);
        self
    }

    pub fn with_emissive(mut self, emissive: Vec3) -> Self {
        self.emissive = emissive;
        self
    }

    pub fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha.clamp(0.0, 1.0);
        self
    }

    pub fn with_double_sided(mut self, double_sided: bool) -> Self {
        self.double_sided = double_sided;
        self
    }

    pub fn with_wireframe(mut self, wireframe: bool) -> Self {
        self.wireframe = wireframe;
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
}
