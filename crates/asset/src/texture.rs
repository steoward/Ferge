//! High-Definition GTA 5 Texture & Material Generation and Serialization Pipeline.
//!
//! Provides production-grade procedural texture generation and standard BMP
//! serialization/deserialization for:
//! 1. Authentic 2048x2048 California / GTA 5 Highway Asphalt Suite (aggregate stone chips,
//!    bitumen binder, thermoplastic yellow double-lines, dashed white lane dividers,
//!    solid white shoulder lines, rubber skid marks, tire wear tracks, and oil stains).
//! 2. Concrete Jersey Barrier Texture (poured concrete, horizontal mold seams, road grime
//!    splash gradient, mold weathering, and retroreflective amber hazard markers).
//! 3. Authentic GTA 5 Truffade Adder 2048x2048 Texture Atlas (pearlescent metallic body paint,
//!    2x2 twill carbon fiber weave, tinted canopy glass with ceramic frit border, Michelin
//!    treaded tires, diamond-cut alloy wheels, cross-drilled ceramic brake discs, red Brembo
//!    calipers, quad LED projector headlights, and ruby red light-pipe taillights).
//! 4. Authentic LSPD Police Cruiser 2048x2048 Texture Atlas (LAPD/LSPD black & white livery,
//!    gold/blue LSPD star badge, "LOS SANTOS POLICE", "OBEY & SURVIVE", "911", unit #04,
//!    rooftop aerial tracking #04, heavy steel pushbar with ribbed rubber pads, Whelen Edge
//!    Vector red/blue LED lightbars, and steel pursuit wheels with chrome dog-dish hubcaps).
//! 5. Downtown Los Santos 2048x2048 Skyscraper Facade Suite (reflective curtain-wall glass,
//!    aluminum spandrel beams, interior office blinds, concrete balconies, and rooftop helipads).
//! 6. Overhead Highway Directional Gantry Signs (Caltrans green retroreflective sheeting,
//!    "DOWNTOWN LOS SANTOS / VESPUCCI BLVD" and "PORT OF SOUTH LS / CARGO TERMINAL").

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

/// High-Definition 32-bit RGBA Texture Buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct TextureRgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// RGBA byte length of a `width` x `height` texture, or `None` on overflow.
fn rgba_len(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Byte offset of pixel `(x, y)` in a `width`-wide RGBA buffer.
///
/// The arithmetic is done in `usize`: a texture with more than `u32::MAX / 4`
/// pixels is representable, and the equivalent `u32` expression wraps.
#[inline]
fn rgba_offset(width: u32, x: u32, y: u32) -> usize {
    (y as usize * width as usize + x as usize) * 4
}

impl TextureRgba {
    /// Creates a black transparent texture of width x height.
    ///
    /// Dimensions whose RGBA buffer does not fit in `usize` yield an empty
    /// 0x0 texture instead of overflowing.
    pub fn new(width: u32, height: u32) -> Self {
        match rgba_len(width, height) {
            Some(len) => Self {
                width,
                height,
                data: vec![0u8; len],
            },
            None => Self {
                width: 0,
                height: 0,
                data: Vec::new(),
            },
        }
    }

    /// Creates a texture filled with a constant RGBA color.
    pub fn from_color(width: u32, height: u32, color: [u8; 4]) -> Self {
        let mut tex = Self::new(width, height);
        for pixel in tex.data.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&color);
        }
        tex
    }

    /// Byte index of pixel `(x, y)`, or `None` when the coordinates are out of
    /// range or the (public) dimensions disagree with the buffer length.
    #[inline]
    fn pixel_index(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        (idx.checked_add(4)? <= self.data.len()).then_some(idx)
    }

    /// Sets a pixel at (x, y) with clamping.
    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if let Some(idx) = self.pixel_index(x, y) {
            self.data[idx..idx + 4].copy_from_slice(&color);
        }
    }

    /// Gets pixel at (x, y).
    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        match self.pixel_index(x, y) {
            Some(idx) => [
                self.data[idx],
                self.data[idx + 1],
                self.data[idx + 2],
                self.data[idx + 3],
            ],
            None => [0, 0, 0, 0],
        }
    }

    /// Blends an RGBA pixel over the destination at (x, y) using alpha (0.0 to 1.0).
    #[inline]
    pub fn blend_pixel(&mut self, x: u32, y: u32, color: [u8; 4], alpha: f32) {
        if let Some(idx) = self.pixel_index(x, y) {
            let a = (color[3] as f32 / 255.0) * alpha.clamp(0.0, 1.0);
            let inv_a = 1.0 - a;

            let r = (self.data[idx] as f32 * inv_a + color[0] as f32 * a).round() as u8;
            let g = (self.data[idx + 1] as f32 * inv_a + color[1] as f32 * a).round() as u8;
            let b = (self.data[idx + 2] as f32 * inv_a + color[2] as f32 * a).round() as u8;
            let dest_a = (self.data[idx + 3] as f32 * inv_a + color[3] as f32 * a).round() as u8;

            self.data[idx] = r;
            self.data[idx + 1] = g;
            self.data[idx + 2] = b;
            self.data[idx + 3] = dest_a.max(self.data[idx + 3]);
        }
    }

    /// Fills a solid rectangle with color.
    ///
    /// The rectangle is clipped to the texture; coordinates are added with
    /// saturation so `u32::MAX`-sized arguments cannot overflow.
    pub fn fill_rect(&mut self, x0: u32, y0: u32, w: u32, h: u32, color: [u8; 4]) {
        let x_end = x0.saturating_add(w).min(self.width);
        let y_end = y0.saturating_add(h).min(self.height);
        for y in y0..y_end {
            for x in x0..x_end {
                self.set_pixel(x, y, color);
            }
        }
    }

    /// Blends a rectangle with alpha transparency.
    pub fn blend_rect(&mut self, x0: u32, y0: u32, w: u32, h: u32, color: [u8; 4], alpha: f32) {
        let x_end = x0.saturating_add(w).min(self.width);
        let y_end = y0.saturating_add(h).min(self.height);
        for y in y0..y_end {
            for x in x0..x_end {
                self.blend_pixel(x, y, color, alpha);
            }
        }
    }

    /// Draws a filled or outlined circle.
    ///
    /// Geometry is evaluated in `i64`/`i128`: a hostile radius or centre (this
    /// is a public API taking `i32`) must not overflow, and the loop is
    /// bounded by the texture rectangle even for an empty texture.
    pub fn draw_circle(&mut self, cx: i32, cy: i32, radius: i32, color: [u8; 4], filled: bool) {
        if radius < 0 {
            return;
        }
        let radius = radius as i64;
        let cx = cx as i64;
        let cy = cy as i64;
        let r2 = radius * radius;
        let r_inner = (radius - 2).max(0);
        let r_inner2 = r_inner * r_inner;
        let y0 = (cy - radius).max(0);
        let y1 = (cy + radius).min(self.height as i64 - 1);
        let x0 = (cx - radius).max(0);
        let x1 = (cx + radius).min(self.width as i64 - 1);
        if y0 > y1 || x0 > x1 {
            return;
        }

        for y in y0..=y1 {
            let dy = y - cy;
            for x in x0..=x1 {
                let dx = x - cx;
                let d2 = (dx as i128) * (dx as i128) + (dy as i128) * (dy as i128);
                if filled {
                    if d2 <= r2 as i128 {
                        self.set_pixel(x as u32, y as u32, color);
                    }
                } else if d2 <= r2 as i128 && d2 >= r_inner2 as i128 {
                    self.set_pixel(x as u32, y as u32, color);
                }
            }
        }
    }

    /// Renders text using an internal high-legibility 5x7 ASCII bitmap font at integer scale.
    ///
    /// Coordinates advance with saturation so extreme `start_*`/`scale` values
    /// cannot overflow `u32`.
    pub fn draw_text(&mut self, start_x: u32, start_y: u32, scale: u32, text: &str, color: [u8; 4]) {
        let mut cur_x = start_x;
        let scale = scale.max(1);

        for c in text.chars() {
            let glyph = get_font_glyph(c);
            for (col, bits) in glyph.iter().enumerate() {
                let bits = *bits;
                for row in 0..7 {
                    if (bits & (1 << row)) != 0 {
                        let px = cur_x.saturating_add((col as u32).saturating_mul(scale));
                        let py = start_y.saturating_add((row as u32).saturating_mul(scale));
                        self.fill_rect(px, py, scale, scale, color);
                    }
                }
            }
            cur_x = cur_x.saturating_add(scale.saturating_mul(6)); // 5 columns + 1 col spacing
        }
    }

    /// Serializes the texture to a standard uncompressed 24-bit TrueColor BMP file.
    pub fn save_to_bmp(&self, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
        let invalid = |message: String| std::io::Error::new(std::io::ErrorKind::InvalidData, message);

        // Validate everything before touching the filesystem: public fields can
        // be set to values the constructors never produce.
        if self.width == 0 || self.height == 0 {
            return Err(invalid("BMP dimensions must be non-zero".to_string()));
        }
        let expected = rgba_len(self.width, self.height).ok_or_else(|| {
            invalid("texture dimensions overflow the RGBA buffer length".to_string())
        })?;
        if self.data.len() != expected {
            return Err(invalid(format!(
                "texture data is {} bytes but {}x{} RGBA needs {}",
                self.data.len(),
                self.width,
                self.height,
                expected
            )));
        }
        if self.width > i32::MAX as u32 || self.height > i32::MAX as u32 {
            return Err(invalid("BMP dimensions must fit in a signed 32-bit field".to_string()));
        }
        let row_stride = (self.width as usize)
            .checked_mul(3)
            .and_then(|n| n.checked_add(3))
            .map(|n| n & !3)
            .ok_or_else(|| invalid("BMP row stride overflows".to_string()))?;
        let image_size = row_stride
            .checked_mul(self.height as usize)
            .ok_or_else(|| invalid("BMP image size overflows".to_string()))?;
        let image_size = u32::try_from(image_size)
            .map_err(|_| invalid("BMP image size does not fit in the 32-bit header".to_string()))?;
        let file_size = 54u32
            .checked_add(image_size)
            .ok_or_else(|| invalid("BMP file size does not fit in the 32-bit header".to_string()))?;
        let padding_bytes = row_stride - self.width as usize * 3;

        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let file = File::create(p)?;
        let mut writer = BufWriter::new(file);

        // BITMAPFILEHEADER (14 bytes)
        writer.write_all(b"BM")?;
        writer.write_all(&file_size.to_le_bytes())?;
        writer.write_all(&0u16.to_le_bytes())?;
        writer.write_all(&0u16.to_le_bytes())?;
        writer.write_all(&54u32.to_le_bytes())?;

        // BITMAPINFOHEADER (40 bytes)
        writer.write_all(&40u32.to_le_bytes())?;
        writer.write_all(&(self.width as i32).to_le_bytes())?;
        writer.write_all(&(self.height as i32).to_le_bytes())?;
        writer.write_all(&1u16.to_le_bytes())?;
        writer.write_all(&24u16.to_le_bytes())?; // 24 bpp
        writer.write_all(&0u32.to_le_bytes())?;
        writer.write_all(&image_size.to_le_bytes())?;
        writer.write_all(&2835i32.to_le_bytes())?; // 72 DPI
        writer.write_all(&2835i32.to_le_bytes())?;
        writer.write_all(&0u32.to_le_bytes())?;
        writer.write_all(&0u32.to_le_bytes())?;

        // Scanlines written bottom-to-top as standard for Windows BMP
        let padding = [0u8; 3];
        for y in (0..self.height).rev() {
            for x in 0..self.width {
                let idx = rgba_offset(self.width, x, y);
                let r = self.data[idx];
                let g = self.data[idx + 1];
                let b = self.data[idx + 2];
                // BMP stores pixels in BGR order
                writer.write_all(&[b, g, r])?;
            }
            if padding_bytes > 0 {
                writer.write_all(&padding[..padding_bytes])?;
            }
        }

        writer.flush()?;
        Ok(())
    }

    /// Deserializes a standard 24-bit or 32-bit BMP file from disk into a `TextureRgba`.
    ///
    /// The header is validated before anything is allocated: dimensions must
    /// be non-zero, the format uncompressed, and the file must actually hold
    /// every pixel byte. Only the padding of the final scanline may be
    /// missing, as minimal encoders omit it.
    pub fn load_from_bmp(path: impl AsRef<Path>) -> Result<Self, String> {
        let p = path.as_ref();
        let file = File::open(p).map_err(|e| format!("Failed to open BMP {}: {}", p.display(), e))?;
        let mut reader = BufReader::new(file);

        let mut header = [0u8; 54];
        reader.read_exact(&mut header).map_err(|e| format!("Failed to read BMP header: {}", e))?;

        if &header[0..2] != b"BM" {
            return Err("Not a valid BMP file (missing 'BM' signature)".into());
        }

        let data_offset = u32::from_le_bytes([header[10], header[11], header[12], header[13]]) as usize;
        let width = i32::from_le_bytes([header[18], header[19], header[20], header[21]]).unsigned_abs();
        let height_raw = i32::from_le_bytes([header[22], header[23], header[24], header[25]]);
        let height = height_raw.unsigned_abs();
        let planes = u16::from_le_bytes([header[26], header[27]]);
        let bpp = u16::from_le_bytes([header[28], header[29]]);
        let compression = u32::from_le_bytes([header[30], header[31], header[32], header[33]]);
        let top_down = height_raw < 0;

        if bpp != 24 && bpp != 32 {
            return Err(format!("Unsupported BMP bpp: {} (only 24 and 32 supported)", bpp));
        }
        if planes != 1 {
            return Err(format!("Unsupported BMP plane count: {}", planes));
        }
        if compression != 0 {
            return Err(format!(
                "Unsupported BMP compression: {} (only uncompressed BI_RGB is supported)",
                compression
            ));
        }
        if width == 0 || height == 0 {
            return Err("Invalid BMP: zero width or height".into());
        }

        let bytes_per_pixel = (bpp / 8) as usize;
        // All sizing is checked and done in `usize`: `width * bpp` overflows
        // `u32` for a hostile header long before it overflows `usize`.
        let row_stride = (width as usize)
            .checked_mul(bytes_per_pixel)
            .and_then(|n| n.checked_add(3))
            .map(|n| n & !3)
            .ok_or("Invalid BMP: row stride overflows")?;
        let row_bytes = (width as usize)
            .checked_mul(bytes_per_pixel)
            .ok_or("Invalid BMP: row size overflows")?;
        // The final scanline may omit its padding: require the padded stride
        // for every row but the last, and only the pixel bytes for the last.
        let required = row_stride
            .checked_mul(height as usize - 1)
            .and_then(|n| n.checked_add(row_bytes))
            .ok_or("Invalid BMP: image size overflows")?;

        let mut file_rest = Vec::new();
        reader.read_to_end(&mut file_rest).map_err(|e| format!("Read error: {}", e))?;

        let bytes_from_data_start = if data_offset > 54 {
            let skip = (data_offset - 54).min(file_rest.len());
            &file_rest[skip..]
        } else {
            &file_rest[..]
        };

        if bytes_from_data_start.len() < required {
            return Err(format!(
                "Truncated BMP pixel data: header needs {} bytes, file has {}",
                required,
                bytes_from_data_start.len()
            ));
        }

        let mut tex = TextureRgba::new(width, height);

        for row in 0..height as usize {
            let y = if top_down { row as u32 } else { height - 1 - row as u32 };
            let row_start = row * row_stride;
            // The last scanline is only guaranteed to hold its pixel bytes.
            let row_end = if row + 1 == height as usize {
                row_start + row_bytes
            } else {
                row_start + row_stride
            };
            let row_slice = &bytes_from_data_start[row_start..row_end];

            for col in 0..width as usize {
                let px_offset = col * bytes_per_pixel;
                let b = row_slice[px_offset];
                let g = row_slice[px_offset + 1];
                let r = row_slice[px_offset + 2];
                let a = if bytes_per_pixel == 4 { row_slice[px_offset + 3] } else { 255 };
                tex.set_pixel(col as u32, y, [r, g, b, a]);
            }
        }

        Ok(tex)
    }
}

// =============================================================================
// Procedural Math & High-Legibility Font
// =============================================================================

#[inline]
fn hash_2d(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(0x85EBCA6B) ^ y.wrapping_mul(0xC2B2AE35);
    h = h ^ (h >> 16);
    h = h.wrapping_mul(0x7FEB352D);
    h ^ (h >> 15)
}

#[inline]
fn hash_f32(x: u32, y: u32) -> f32 {
    (hash_2d(x, y) & 0x00FFFFFF) as f32 / 16777216.0
}

fn get_font_glyph(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        '0' => [0x3E, 0x51, 0x49, 0x45, 0x3E],
        '1' => [0x00, 0x42, 0x7F, 0x40, 0x00],
        '2' => [0x42, 0x61, 0x51, 0x49, 0x46],
        '3' => [0x21, 0x41, 0x45, 0x4B, 0x31],
        '4' => [0x18, 0x14, 0x12, 0x7F, 0x10],
        '5' => [0x27, 0x45, 0x45, 0x45, 0x39],
        '6' => [0x3C, 0x4A, 0x49, 0x49, 0x30],
        '7' => [0x01, 0x71, 0x09, 0x05, 0x03],
        '8' => [0x36, 0x49, 0x49, 0x49, 0x36],
        '9' => [0x06, 0x49, 0x49, 0x29, 0x1E],
        'A' => [0x7E, 0x11, 0x11, 0x11, 0x7E],
        'B' => [0x7F, 0x49, 0x49, 0x49, 0x36],
        'C' => [0x3E, 0x41, 0x41, 0x41, 0x22],
        'D' => [0x7F, 0x41, 0x41, 0x22, 0x1C],
        'E' => [0x7F, 0x49, 0x49, 0x49, 0x41],
        'F' => [0x7F, 0x09, 0x09, 0x09, 0x01],
        'G' => [0x3E, 0x41, 0x49, 0x49, 0x7A],
        'H' => [0x7F, 0x08, 0x08, 0x08, 0x7F],
        'I' => [0x00, 0x41, 0x7F, 0x41, 0x00],
        'J' => [0x20, 0x40, 0x41, 0x3F, 0x01],
        'K' => [0x7F, 0x08, 0x14, 0x22, 0x41],
        'L' => [0x7F, 0x40, 0x40, 0x40, 0x40],
        'M' => [0x7F, 0x02, 0x0C, 0x02, 0x7F],
        'N' => [0x7F, 0x04, 0x08, 0x10, 0x7F],
        'O' => [0x3E, 0x41, 0x41, 0x41, 0x3E],
        'P' => [0x7F, 0x09, 0x09, 0x09, 0x06],
        'Q' => [0x3E, 0x41, 0x51, 0x21, 0x5E],
        'R' => [0x7F, 0x09, 0x19, 0x29, 0x46],
        'S' => [0x46, 0x49, 0x49, 0x49, 0x31],
        'T' => [0x01, 0x01, 0x7F, 0x01, 0x01],
        'U' => [0x3F, 0x40, 0x40, 0x40, 0x3F],
        'V' => [0x1F, 0x20, 0x40, 0x20, 0x1F],
        'W' => [0x7F, 0x20, 0x18, 0x20, 0x7F],
        'X' => [0x63, 0x14, 0x08, 0x14, 0x63],
        'Y' => [0x07, 0x08, 0x70, 0x08, 0x07],
        'Z' => [0x61, 0x51, 0x49, 0x45, 0x43],
        '#' => [0x14, 0x7F, 0x14, 0x7F, 0x14],
        '&' => [0x36, 0x49, 0x55, 0x22, 0x50],
        '/' => [0x20, 0x10, 0x08, 0x04, 0x02],
        '.' => [0x00, 0x60, 0x60, 0x00, 0x00],
        ',' => [0x00, 0x80, 0x60, 0x00, 0x00],
        '-' => [0x08, 0x08, 0x08, 0x08, 0x08],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

// =============================================================================
// 1. Authentic California / GTA 5 Highway Asphalt Suite (2048x2048)
// =============================================================================

/// Generates a realistic 2048x2048 Bituminous Asphalt Texture Suite with:
/// - Bituminous asphalt aggregate matrix with microscopic stone chips (basalt, quartz, limestone).
/// - Thermoplastic yellow double-center lines with bead retroreflection and edge micro-wear.
/// - Dashed white lane dividers with highway distance spacing.
/// - Solid white edge lines separating emergency shoulder.
/// - Polished tire wear tracks along lane wheel paths.
/// - Rubber skid marks from heavy braking and burnouts.
/// - Center-lane petroleum/oil dripping stains.
pub fn generate_highway_asphalt_2048() -> TextureRgba {
    let w = 2048u32;
    let h = 2048u32;
    let mut tex = TextureRgba::new(w, h);

    // Baseline bituminous binder color
    let base_bitumen = [34u8, 35u8, 38u8, 255u8];

    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / w as f32;

            // 1. Multi-scale stone aggregate chip noise
            let n_fine = hash_f32(x / 2, y / 2);
            let n_med = hash_f32(x / 6, y / 6);
            let n_coarse = hash_f32(x / 14, y / 14);

            let mut r = base_bitumen[0] as f32;
            let mut g = base_bitumen[1] as f32;
            let mut b = base_bitumen[2] as f32;

            // Stone aggregate chips
            if n_fine > 0.65 {
                // Basalt stone chip
                let val = (n_fine - 0.65) * 60.0;
                r += val * 0.9;
                g += val * 0.95;
                b += val * 1.05;
            } else if n_med > 0.78 {
                // Limestone/slate chip
                let val = (n_med - 0.78) * 85.0;
                r += val * 1.1;
                g += val * 1.1;
                b += val * 1.0;
            } else if n_coarse > 0.88 {
                // Quartzite light mineral fleck
                let val = (n_coarse - 0.88) * 110.0;
                r += val * 1.2;
                g += val * 1.25;
                b += val * 1.3;
            }

            // 2. Polished Tire Wear Tracks (lanes at u ~= 0.17, 0.38, 0.62, 0.83)
            // Each lane has two wheel paths separated by ~0.06 in u
            let wheel_tracks = [
                0.145, 0.205, // Lane 1 (Left Shoulder Lane)
                0.345, 0.405, // Lane 2 (Left Passing Lane)
                0.595, 0.655, // Lane 3 (Right Passing Lane)
                0.795, 0.855, // Lane 4 (Right Shoulder Lane)
            ];

            let mut in_track_factor = 0.0f32;
            for &trk in &wheel_tracks {
                let dist = (u - trk).abs();
                if dist < 0.022 {
                    let f = 1.0 - (dist / 0.022);
                    in_track_factor = in_track_factor.max(f);
                }
            }
            if in_track_factor > 0.0 {
                // Polished darker aggregate with slight smooth sheen
                r *= 1.0 - in_track_factor * 0.18;
                g *= 1.0 - in_track_factor * 0.18;
                b *= 1.0 - in_track_factor * 0.16;
            }

            // 3. Central Lane Oil Stains (Drippings between wheel tracks)
            let lane_centers = [0.175, 0.375, 0.625, 0.825];
            for &lc in &lane_centers {
                let dist = (u - lc).abs();
                if dist < 0.035 {
                    let oil_hash = hash_f32(x / 16, y / 64);
                    if oil_hash > 0.45 {
                        let f = (1.0 - dist / 0.035) * (oil_hash - 0.45) * 1.8;
                        r -= f * 18.0;
                        g -= f * 18.0;
                        b -= f * 20.0;
                    }
                }
            }

            // 4. Rubber Skid Marks (Dynamic ABS braking tracks in Lane 2 and Lane 3)
            // Striated burnout grooves
            let skid1 = (u > 0.355 && u < 0.372) && (hash_f32(x, y / 8) > 0.35);
            let skid2 = (u > 0.628 && u < 0.648) && (hash_f32(x, y / 8) > 0.30);
            if skid1 || skid2 {
                let striation = (hash_f32(x * 3, y) * 20.0).clamp(0.0, 15.0);
                r = (r * 0.52 - striation).max(12.0);
                g = (g * 0.52 - striation).max(12.0);
                b = (b * 0.55 - striation).max(14.0);
            }

            // 5. Authentic California / GTA 5 Highway Markings

            // A. Double Solid Yellow Center Line (u in [0.490..0.496] and [0.504..0.510])
            let in_yellow_1 = (0.490..=0.496).contains(&u);
            let in_yellow_2 = (0.504..=0.510).contains(&u);
            if in_yellow_1 || in_yellow_2 {
                // Microscopic retroreflective glass bead shimmer
                let bead = if hash_f32(x, y) > 0.70 { 28.0 } else { 0.0 };
                // Aggregate texture showing through edge wear
                let edge_wear = hash_f32(x, y) * 18.0;
                r = (245.0 + bead - edge_wear).clamp(0.0, 255.0);
                g = (192.0 + bead * 0.8 - edge_wear).clamp(0.0, 255.0);
                b = (24.0 + bead * 0.2).clamp(0.0, 255.0);
            }

            // B. High-Speed Dashed White Lane Dividers (Lane 1-2 divider at u=0.275, Lane 3-4 divider at u=0.725)
            // Highway distance spacing: 128px dash, 256px gap (cycle = 384px)
            let is_dash_y = (y % 384) < 128;
            let in_white_dash_1 = (0.272..=0.278).contains(&u) && is_dash_y;
            let in_white_dash_2 = (0.722..=0.728).contains(&u) && is_dash_y;
            if in_white_dash_1 || in_white_dash_2 {
                let bead = if hash_f32(x, y) > 0.65 { 22.0 } else { 0.0 };
                let wear = hash_f32(x, y) * 15.0;
                r = (235.0 + bead - wear).clamp(0.0, 255.0);
                g = (235.0 + bead - wear).clamp(0.0, 255.0);
                b = (240.0 + bead - wear).clamp(0.0, 255.0);
            }

            // C. Solid White Shoulder Lines (Left at u=0.055, Right at u=0.945)
            let in_shoulder_l = (0.053..=0.060).contains(&u);
            let in_shoulder_r = (0.940..=0.947).contains(&u);
            if in_shoulder_l || in_shoulder_r {
                let bead = if hash_f32(x, y) > 0.75 { 20.0 } else { 0.0 };
                let wear = hash_f32(x, y) * 12.0;
                r = (230.0 + bead - wear).clamp(0.0, 255.0);
                g = (230.0 + bead - wear).clamp(0.0, 255.0);
                b = (235.0 + bead - wear).clamp(0.0, 255.0);
            }

            tex.set_pixel(x, y, [
                r.clamp(0.0, 255.0) as u8,
                g.clamp(0.0, 255.0) as u8,
                b.clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }

    tex
}

// =============================================================================
// 2. Concrete Jersey Barrier Texture (1024x1024)
// =============================================================================

/// Generates a realistic 1024x1024 Concrete Jersey Barrier Texture with:
/// - Precast poured concrete aggregate surface.
/// - Horizontal mold seams & formwork joint lines.
/// - Bottom 30% road grime and mud splash gradient.
/// - Mold and moisture weathering in crevices.
/// - Retroreflective Amber Corner Hazard Markers (Caltrans delineators).
pub fn generate_jersey_barrier_1024() -> TextureRgba {
    let w = 1024u32;
    let h = 1024u32;
    let mut tex = TextureRgba::new(w, h);

    let base_concrete = [178u8, 180u8, 184u8, 255u8];

    for y in 0..h {
        let v = y as f32 / h as f32; // 0.0 = top, 1.0 = bottom
        for x in 0..w {
            let n_grain = hash_f32(x, y);
            let n_coarse = hash_f32(x / 8, y / 8);

            let mut r = base_concrete[0] as f32 + (n_grain - 0.5) * 16.0;
            let mut g = base_concrete[1] as f32 + (n_grain - 0.5) * 16.0;
            let mut b = base_concrete[2] as f32 + (n_grain - 0.5) * 16.0;

            // Formwork joint lines every 256 pixels vertically
            if y % 256 < 3 {
                r -= 40.0;
                g -= 40.0;
                b -= 42.0;
            }

            // Road grime and wet splash gradient at bottom 35% (v > 0.65)
            if v > 0.60 {
                let splash = ((v - 0.60) / 0.40).powf(1.6);
                let mud_r = 75.0 + (n_coarse - 0.5) * 20.0;
                let mud_g = 68.0 + (n_coarse - 0.5) * 18.0;
                let mud_b = 60.0 + (n_coarse - 0.5) * 15.0;

                r = r * (1.0 - splash) + mud_r * splash;
                g = g * (1.0 - splash) + mud_g * splash;
                b = b * (1.0 - splash) + mud_b * splash;
            }

            // Mold and weathering discoloration patches
            if n_coarse > 0.75 {
                let mold_factor = (n_coarse - 0.75) * 4.0;
                r -= mold_factor * 12.0;
                g -= mold_factor * 8.0;
                b -= mold_factor * 14.0;
            }

            tex.set_pixel(x, y, [
                r.clamp(0.0, 255.0) as u8,
                g.clamp(0.0, 255.0) as u8,
                b.clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }

    // Embed Retroreflective Amber Corner Hazard Markers (every 256 pixels horizontally along top-mid zone)
    for seg in 0..4 {
        let mx = seg * 256 + 100;
        let my = 120; // Top sloped zone

        // Black metal backing bracket
        tex.fill_rect(mx - 4, my - 4, 48, 72, [24, 25, 28, 255]);

        // Amber retroreflective prism pad
        for py in my..my + 64 {
            for px in mx..mx + 40 {
                let prism_cell = ((px / 4) + (py / 4)) % 2;
                let prism_glow = if prism_cell == 0 { 25.0 } else { 0.0 };
                tex.set_pixel(px, py, [
                    255,
                    (165.0f32 + prism_glow).clamp(0.0, 255.0) as u8,
                    (12.0f32 + prism_glow * 0.4).clamp(0.0, 255.0) as u8,
                    255,
                ]);
            }
        }
    }

    tex
}

// =============================================================================
// 3. Authentic GTA 5 Truffade Adder Texture Atlas (2048x2048)
// =============================================================================

/// Generates a comprehensive 2048x2048 Texture Atlas for Truffade Adder:
/// - Region [0..1024, 0..1024]: High-Gloss Pearlescent Atlantic Blue Clearcoat Paint
/// - Region [1024..2048, 0..1024]: 2x2 Twill Weave Aerodynamic Carbon Fiber
/// - Region [0..1024, 1024..2048]: Automotive Glass & Tint with Ceramic Frit Dot-Matrix Border
/// - Region [1024..1536, 1024..1536]: Wheels & Performance Michelin Pilot Sport Cup 2 Tires
/// - Region [1536..2048, 1024..1536]: Cross-Drilled Carbon-Ceramic Brakes & Red Brembo Caliper
/// - Region [1024..1536, 1536..2048]: Quad LED Headlamp Projector Lenses & Chrome Reflector Bowls
/// - Region [1536..2048, 1536..2048]: Ruby Red LED Light-Pipe Taillight Cluster
pub fn generate_adder_atlas_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    // -------------------------------------------------------------------------
    // Region A: Pearlescent Atlantic Blue Body Paint [0..1024, 0..1024]
    // -------------------------------------------------------------------------
    for y in 0..1024 {
        for x in 0..1024 {
            let flake = (hash_f32(x, y) - 0.5) * 14.0;
            let fresnel = ((x as f32 / 1024.0) - 0.5).powi(2) * 22.0;

            let r = (20.0 + flake * 0.5 + fresnel * 0.8).clamp(0.0, 255.0) as u8;
            let g = (58.0 + flake * 0.8 + fresnel * 1.2).clamp(0.0, 255.0) as u8;
            let b = (175.0 + flake + fresnel * 1.8).clamp(0.0, 255.0) as u8;
            tex.set_pixel(x, y, [r, g, b, 255]);
        }
    }

    // -------------------------------------------------------------------------
    // Region B: 2x2 Twill Carbon Fiber Weave [1024..2048, 0..1024]
    // -------------------------------------------------------------------------
    for y in 0..1024 {
        for x in 1024..2048 {
            let lx = x - 1024;
            // 2x2 twill pattern: 8x8 period
            let pattern = (((lx + y) / 4) % 2) ^ (((lx as i32 - y as i32).unsigned_abs() / 4) % 2);
            let thread_shimmer = ((lx % 4) as f32 / 4.0 - 0.5).abs() * 12.0;

            let base = if pattern != 0 { 38.0 + thread_shimmer } else { 18.0 - thread_shimmer };
            let r = (base * 0.95).clamp(0.0, 255.0) as u8;
            let g = (base * 0.98).clamp(0.0, 255.0) as u8;
            let b = (base * 1.05).clamp(0.0, 255.0) as u8;
            tex.set_pixel(x, y, [r, g, b, 255]);
        }
    }

    // -------------------------------------------------------------------------
    // Region C: Tinted Automotive Glass with Ceramic Frit Border [0..1024, 1024..2048]
    // -------------------------------------------------------------------------
    for y in 1024..2048 {
        for x in 0..1024 {
            let ly = y - 1024;
            let dist_to_edge = x.min(1023 - x).min(ly).min(1023 - ly);

            if dist_to_edge < 32 {
                // Solid black ceramic frit border
                tex.set_pixel(x, y, [10, 12, 14, 255]);
            } else if dist_to_edge < 72 {
                // Dot matrix halftone gradient
                let dot_phase = (x / 6 + ly / 6) % 2 == 0;
                let dot_prob = (72 - dist_to_edge) as f32 / 40.0;
                if dot_phase && hash_f32(x, y) < dot_prob {
                    tex.set_pixel(x, y, [12, 14, 16, 255]);
                } else {
                    tex.set_pixel(x, y, [42, 64, 82, 230]);
                }
            } else {
                // Solar-control tinted glass with high specular reflectivity
                tex.set_pixel(x, y, [46, 72, 94, 215]);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Region D: Wheels & Michelin Pilot Sport Cup 2 Tires [1024..1536, 1024..1536]
    // -------------------------------------------------------------------------
    let cx = 1024 + 256;
    let cy = 1024 + 256;
    // Matte rubber tire background
    tex.fill_rect(1024, 1024, 512, 512, [36, 37, 40, 255]);

    // Circumferential tire tread grooves
    tex.draw_circle(cx, cy, 240, [18, 18, 20, 255], false);
    tex.draw_circle(cx, cy, 224, [18, 18, 20, 255], false);
    tex.draw_circle(cx, cy, 208, [18, 18, 20, 255], false);
    tex.draw_circle(cx, cy, 192, [18, 18, 20, 255], false);

    // Diamond-cut 10-spoke alloy rim face
    tex.draw_circle(cx, cy, 155, [195, 202, 210, 255], true);
    tex.draw_circle(cx, cy, 145, [140, 145, 152, 255], false);

    // Embossed center Bugatti / Truffade Horseshoe badge
    tex.draw_circle(cx, cy, 45, [28, 29, 32, 255], true);
    tex.draw_circle(cx, cy, 40, [210, 215, 222, 255], false);
    tex.draw_text(cx as u32 - 18, cy as u32 - 10, 3, "EB", [230, 235, 245, 255]);

    // Michelin sidewall lettering
    tex.draw_text(1040, 1040, 2, "MICHELIN PILOT SPORT CUP 2", [160, 162, 168, 255]);
    tex.draw_text(1040, 1515, 2, "TRUFFADE SPEEDLINE ZR20", [160, 162, 168, 255]);

    // -------------------------------------------------------------------------
    // Region E: Cross-Drilled Carbon-Ceramic Brakes & Red Brembo Caliper [1536..2048, 1024..1536]
    // -------------------------------------------------------------------------
    let bcx = 1536 + 256;
    let bcy = 1024 + 256;
    tex.fill_rect(1536, 1024, 512, 512, [24, 25, 28, 255]);

    // Ceramic brake rotor disc with circular friction tracks
    tex.draw_circle(bcx, bcy, 220, [110, 112, 116, 255], true);
    tex.draw_circle(bcx, bcy, 130, [75, 76, 80, 255], true);
    tex.draw_circle(bcx, bcy, 80, [45, 46, 50, 255], true);

    // Spiral cross-drilled ventilation holes
    for i in 0..36 {
        let a = (i as f32 / 36.0) * std::f32::consts::TAU;
        for &r in &[145.0, 165.0, 185.0, 205.0] {
            let hx = bcx + (a.cos() * r) as i32;
            let hy = bcy + (a.sin() * r) as i32;
            tex.draw_circle(hx, hy, 4, [16, 17, 18, 255], true);
        }
    }

    // High-Gloss Competition Red Brembo Caliper
    tex.fill_rect(1536 + 32, 1024 + 64, 180, 384, [215, 22, 28, 255]);
    tex.fill_rect(1536 + 26, 1024 + 80, 192, 352, [235, 30, 36, 255]);
    tex.draw_text(1536 + 48, 1024 + 240, 3, "BREMBO", [255, 255, 255, 255]);

    // -------------------------------------------------------------------------
    // Region F: Quad LED Headlights & Projector Lenses [1024..1536, 1536..2048]
    // -------------------------------------------------------------------------
    tex.fill_rect(1024, 1536, 512, 512, [20, 22, 26, 255]);
    // Chrome reflector bowls with optical fluting
    for pod in 0..4 {
        let px = 1024 + 75 + pod * 105;
        let py = 1536 + 256;
        tex.draw_circle(px, py, 48, [220, 225, 235, 255], true);
        tex.draw_circle(px, py, 42, [180, 185, 195, 255], false);
        // Projector lens center with cyan-white DRL glow
        tex.draw_circle(px, py, 26, [210, 245, 255, 255], true);
        tex.draw_circle(px, py, 12, [255, 255, 255, 255], true);
    }
    // Quad DRL continuous neon halo light tube along top edge
    tex.fill_rect(1024 + 32, 1536 + 140, 448, 16, [195, 240, 255, 255]);
    tex.fill_rect(1024 + 36, 1536 + 144, 440, 8, [255, 255, 255, 255]);

    // -------------------------------------------------------------------------
    // Region G: Ruby Red LED Light-Pipe Taillight Cluster [1536..2048, 1536..2048]
    // -------------------------------------------------------------------------
    tex.fill_rect(1536, 1536, 512, 512, [32, 10, 12, 255]);
    // Dual rounded LED light pipes
    for &tcx in &[1536 + 140, 1536 + 372] {
        tex.draw_circle(tcx, 1536 + 256, 110, [195, 12, 18, 255], true);
        tex.draw_circle(tcx, 1536 + 256, 95, [245, 20, 28, 255], true);
        tex.draw_circle(tcx, 1536 + 256, 75, [130, 8, 12, 255], true);
        // Central white reverse lens
        tex.draw_circle(tcx, 1536 + 256, 35, [240, 240, 245, 255], true);
    }

    tex
}

// =============================================================================
// 4. Authentic LSPD Police Cruiser Texture Atlas (2048x2048)
// =============================================================================

/// Generates a comprehensive 2048x2048 Texture Atlas for LSPD Police Cruiser:
/// - Region [0..1024, 0..1024]: Black & White LSPD Door Livery (Gold Police Star Shield,
///   "LOS SANTOS POLICE", "OBEY & SURVIVE", "EMERGENCY 911", "UNIT 04").
/// - Region [1024..2048, 0..1024]: Arctic White Cruiser Roof with Aerial Tracking "#04" & Trunk Deck.
/// - Region [0..1024, 1024..2048]: Heavy-Duty Matte Pushbar & Textured Ribbed Rubber Pads.
/// - Region [1024..1536, 1024..1536]: Whelen Edge Vector Red/Blue/White LED Rooftop Lightbar Modules.
/// - Region [1536..2048, 1024..1536]: Pursuit Black Steel Wheels & Chrome "Dog Dish" Hubcaps.
/// - Region [1024..2048, 1536..2048]: Cruiser Halogen Headlights, Grille Mesh & Full-Width Taillight Bar.
pub fn generate_police_atlas_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    // -------------------------------------------------------------------------
    // Region A: LSPD Black & White Door Livery [0..1024, 0..1024]
    // -------------------------------------------------------------------------
    // Crisp Police White base door panel
    tex.fill_rect(0, 0, 1024, 1024, [245, 246, 250, 255]);

    // Top and bottom black border bars (matching LAPD / LSPD two-tone spec)
    tex.fill_rect(0, 0, 1024, 120, [15, 16, 18, 255]);
    tex.fill_rect(0, 904, 1024, 120, [15, 16, 18, 255]);

    // Official LSPD 7-Point Gold & Blue Police Star Badge
    let star_cx = 280;
    let star_cy = 512;
    tex.draw_circle(star_cx, star_cy, 120, [215, 168, 24, 255], true);
    tex.draw_circle(star_cx, star_cy, 105, [24, 45, 95, 255], true);
    tex.draw_circle(star_cx, star_cy, 90, [235, 185, 30, 255], true);
    tex.draw_circle(star_cx, star_cy, 75, [245, 248, 252, 255], true);
    tex.draw_text(star_cx as u32 - 40, star_cy as u32 - 12, 3, "LSPD", [20, 35, 75, 255]);

    // Bold condensed police typography: "LOS SANTOS POLICE"
    tex.draw_text(440, 420, 6, "LOS SANTOS", [15, 16, 20, 255]);
    tex.draw_text(440, 480, 8, "POLICE", [15, 16, 20, 255]);

    // Official motto: "OBEY & SURVIVE" in serif lettering with gold underline
    tex.draw_text(440, 570, 4, "OBEY & SURVIVE", [185, 142, 22, 255]);
    tex.fill_rect(440, 608, 480, 4, [185, 142, 22, 255]);

    // Unit Emergency Markings: "EMERGENCY 911" & "UNIT 04"
    tex.draw_text(60, 780, 4, "EMERGENCY 911", [215, 25, 28, 255]);
    tex.draw_text(760, 780, 5, "UNIT 04", [15, 16, 20, 255]);

    // -------------------------------------------------------------------------
    // Region B: Arctic White Roof with Aerial Tracking "#04" [1024..2048, 0..1024]
    // -------------------------------------------------------------------------
    tex.fill_rect(1024, 0, 1024, 1024, [246, 247, 250, 255]);

    // Massive high-contrast aerial tracking "#04"
    tex.draw_text(1280, 360, 26, "#04", [15, 16, 18, 255]);
    tex.draw_text(1340, 680, 6, "POLICE AIR SUPPORT", [60, 62, 68, 255]);

    // -------------------------------------------------------------------------
    // Region C: Heavy-Duty Pushbar & Ribbed Rubber Push-Pads [0..1024, 1024..2048]
    // -------------------------------------------------------------------------
    // Matte black steel frame
    tex.fill_rect(0, 1024, 1024, 1024, [32, 33, 36, 255]);

    // Left and Right High-Density Rubber Push-Pads with Horizontal Ribs
    for &pad_x in &[160, 620] {
        tex.fill_rect(pad_x, 1024 + 64, 240, 896, [18, 18, 20, 255]);
        for rib_y in (1024 + 80..1024 + 940).step_by(24) {
            tex.fill_rect(pad_x + 12, rib_y, 216, 10, [38, 39, 42, 255]);
            tex.fill_rect(pad_x + 12, rib_y + 10, 216, 4, [10, 10, 12, 255]); // Shadow crease
        }
    }

    // -------------------------------------------------------------------------
    // Region D: Whelen Edge Vector Red/Blue/White LED Lightbar [1024..1536, 1024..1536]
    // -------------------------------------------------------------------------
    tex.fill_rect(1024, 1024, 512, 512, [24, 26, 32, 255]);

    // Driver side: High-Intensity Ruby Red Linear TIR LED arrays
    for pod in 0..4 {
        let rx = 1024 + 32 + pod * 54;
        tex.fill_rect(rx, 1024 + 80, 44, 160, [245, 18, 24, 255]);
        tex.fill_rect(rx + 6, 1024 + 90, 32, 140, [255, 80, 85, 255]);
    }

    // Passenger side: High-Intensity Sapphire Blue Linear TIR LED arrays
    for pod in 0..4 {
        let bx = 1024 + 270 + pod * 54;
        tex.fill_rect(bx, 1024 + 80, 44, 160, [18, 95, 245, 255]);
        tex.fill_rect(bx + 6, 1024 + 90, 32, 140, [80, 160, 255, 255]);
    }

    // Center Takedown White Halogen Search Optic
    tex.fill_rect(1024 + 226, 1024 + 110, 38, 100, [255, 255, 255, 255]);

    // Rear Directional Amber Traffic Advisor
    for amb in 0..6 {
        let ax = 1024 + 40 + amb * 72;
        tex.fill_rect(ax, 1024 + 320, 56, 80, [255, 165, 12, 255]);
        tex.fill_rect(ax + 8, 1024 + 330, 40, 60, [255, 210, 75, 255]);
    }

    // -------------------------------------------------------------------------
    // Region E: Pursuit Black Steel Wheels & Chrome Hubcaps [1536..2048, 1024..1536]
    // -------------------------------------------------------------------------
    let pcx = 1536 + 256;
    let pcy = 1024 + 256;
    tex.fill_rect(1536, 1024, 512, 512, [34, 35, 38, 255]);

    // Goodyear Eagle Enforcer tire tread
    tex.draw_circle(pcx, pcy, 235, [18, 18, 20, 255], false);
    tex.draw_circle(pcx, pcy, 215, [18, 18, 20, 255], false);

    // Stamped 16-hole black steel wheel
    tex.draw_circle(pcx, pcy, 165, [16, 17, 18, 255], true);
    for h in 0..16 {
        let a = (h as f32 / 16.0) * std::f32::consts::TAU;
        let hx = pcx + (a.cos() * 125.0) as i32;
        let hy = pcy + (a.sin() * 125.0) as i32;
        tex.draw_circle(hx, hy, 10, [32, 33, 36, 255], true);
    }

    // Polished Chrome Center "Dog Dish" Hubcap with Star Seal
    tex.draw_circle(pcx, pcy, 75, [230, 235, 242, 255], true);
    tex.draw_circle(pcx, pcy, 68, [180, 185, 192, 255], false);
    tex.draw_circle(pcx, pcy, 28, [245, 248, 255, 255], true);

    // -------------------------------------------------------------------------
    // Region F: Cruiser Halogen Headlights, Grille & Taillights [1024..2048, 1536..2048]
    // -------------------------------------------------------------------------
    // Honeycomb interceptor front grille
    for gy in (1536..2048).step_by(16) {
        for gx in (1024..1536).step_by(16) {
            tex.fill_rect(gx, gy, 14, 14, [16, 17, 19, 255]);
            tex.fill_rect(gx + 2, gy + 2, 10, 10, [26, 28, 32, 255]);
        }
    }
    tex.draw_text(1240, 1780, 4, "POLICE", [220, 222, 228, 255]);

    // Full-Width Rear Taillight Bar with Red Lenses and Reverse Light
    tex.fill_rect(1536 + 32, 1536 + 180, 448, 160, [18, 19, 22, 255]);
    tex.fill_rect(1536 + 48, 1536 + 200, 160, 120, [215, 18, 24, 255]);
    tex.fill_rect(1536 + 224, 1536 + 215, 64, 90, [245, 245, 250, 255]); // Backup light
    tex.fill_rect(1536 + 304, 1536 + 200, 160, 120, [215, 18, 24, 255]);

    tex
}

// =============================================================================
// 5. Downtown Los Santos Skyscraper Facade Suite (2048x2048)
// =============================================================================

/// Generates a comprehensive 2048x2048 Skyscraper Facade & Rooftop Helipad Suite:
/// - Region [0..1024, 0..1024]: Modern Reflective Curtain-Wall Glass & Aluminum Mullions.
/// - Region [1024..2048, 0..1024]: Bronze/Amber Architectural Glass & Balconies.
/// - Region [0..1024, 1024..2048]: Interior Office Scenes with Window Blinds and Warm/Cool Lights.
/// - Region [1024..2048, 1024..2048]: Rooftop Helipad (Yellow Circle, White "H", Safety Chevrons)
///   and Industrial AC Chiller Mechanical Louvers.
pub fn generate_skyscraper_facade_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    // -------------------------------------------------------------------------
    // Region A: Azure Blue Reflective Curtain-Wall Glass [0..1024, 0..1024]
    // -------------------------------------------------------------------------
    for y in 0..1024 {
        for x in 0..1024 {
            let is_mullion_x = (x % 64) < 4;
            let is_spandrel_y = (y % 128) < 12;

            if is_spandrel_y {
                // Structural aluminum spandrel beam
                tex.set_pixel(x, y, [85, 92, 102, 255]);
            } else if is_mullion_x {
                // Vertical aluminum mullion
                tex.set_pixel(x, y, [65, 72, 82, 255]);
            } else {
                // Reflective azure glass with sky gradient
                let sky_grad = (y as f32 / 1024.0) * 35.0;
                let r = (42.0 + sky_grad * 0.4).clamp(0.0, 255.0) as u8;
                let g = (88.0 + sky_grad * 0.8).clamp(0.0, 255.0) as u8;
                let b = (155.0 + sky_grad * 1.2).clamp(0.0, 255.0) as u8;
                tex.set_pixel(x, y, [r, g, b, 255]);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Region B: Bronze/Gold Reflective Architectural Glass [1024..2048, 0..1024]
    // -------------------------------------------------------------------------
    for y in 0..1024 {
        for x in 1024..2048 {
            let lx = x - 1024;
            let is_mullion_x = (lx % 64) < 4;
            let is_spandrel_y = (y % 128) < 12;

            if is_spandrel_y {
                tex.set_pixel(x, y, [110, 95, 75, 255]);
            } else if is_mullion_x {
                tex.set_pixel(x, y, [85, 75, 60, 255]);
            } else {
                let r = 125u8;
                let g = 98u8;
                let b = 64u8;
                tex.set_pixel(x, y, [r, g, b, 255]);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Region C: Interior Office Scenes with Window Blinds & Lights [0..1024, 1024..2048]
    // -------------------------------------------------------------------------
    for floor in 0..8 {
        for bay in 0..16 {
            let bx = bay * 64;
            let by = 1024 + floor * 128;

            let h_val = hash_2d(floor, bay);
            let lit = !h_val.is_multiple_of(3);
            let warm = h_val.is_multiple_of(2);

            let glass_col = if lit {
                if warm {
                    [255, 225, 140, 255] // Warm halogen office glow
                } else {
                    [215, 235, 255, 255] // Cool executive fluorescent
                }
            } else {
                [32, 38, 48, 255] // Dark unlit office
            };

            tex.fill_rect(bx, by, 64, 128, glass_col);
            // Window frame borders
            tex.fill_rect(bx, by, 64, 8, [55, 58, 65, 255]);
            tex.fill_rect(bx, by, 4, 128, [45, 48, 55, 255]);

            // Venetian blind slats
            if h_val.is_multiple_of(4) {
                for slat in (by + 16..by + 112).step_by(8) {
                    tex.fill_rect(bx + 4, slat, 56, 2, [180, 185, 195, 200]);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Region D: Rooftop Helipad & Industrial AC Chillers [1024..2048, 1024..2048]
    // -------------------------------------------------------------------------
    let hcx = 1024 + 512;
    let hcy = 1024 + 512;
    // Non-slip rooftop asphalt deck
    tex.fill_rect(1024, 1024, 1024, 1024, [48, 50, 54, 255]);

    // Safety Helipad Perimeter Warning Chevrons (Black & Yellow diagonal stripes)
    for i in 0..32 {
        let col = if i % 2 == 0 { [245, 195, 20, 255] } else { [20, 22, 25, 255] };
        tex.fill_rect(1024 + 48 + i * 29, 1024 + 48, 29, 24, col);
        tex.fill_rect(1024 + 48 + i * 29, 1024 + 952, 29, 24, col);
    }

    // High-Contrast Safety Yellow Ring
    tex.draw_circle(hcx, hcy, 380, [245, 195, 20, 255], true);
    tex.draw_circle(hcx, hcy, 350, [48, 50, 54, 255], true);

    // Large Bold White "H" Landing Mark
    // Left vertical bar
    tex.fill_rect(hcx as u32 - 120, hcy as u32 - 160, 48, 320, [250, 252, 255, 255]);
    // Right vertical bar
    tex.fill_rect(hcx as u32 + 72, hcy as u32 - 160, 48, 320, [250, 252, 255, 255]);
    // Horizontal cross bar
    tex.fill_rect(hcx as u32 - 72, hcy as u32 - 24, 144, 48, [250, 252, 255, 255]);

    // Helipad weight rating: "MAX WT 12,000 LBS"
    tex.draw_text(hcx as u32 - 180, hcy as u32 + 200, 4, "MAX WT 12000 LBS", [240, 195, 20, 255]);

    tex
}

// =============================================================================
// 6. Overhead Highway Directional Gantry Signs (1024x512)
// =============================================================================

/// Generates a realistic 1024x512 Overhead Highway Directional Gantry Sign Texture:
/// - Caltrans Interstate Green retroreflective honeycomb sheeting (#005A36).
/// - Left Sign: "WEST 1 - DOWNTOWN LOS SANTOS / VESPUCCI BLVD" with exit arrows.
/// - Right Sign: "SOUTH 5 - PORT OF SOUTH LOS SANTOS / CARGO TERMINAL / LA PUERTA" with yellow "EXIT ONLY" tab.
/// - Galvanized steel truss border with rivets.
pub fn generate_gantry_signs_1024() -> TextureRgba {
    let mut tex = TextureRgba::new(1024, 512);

    // Galvanized steel gantry background
    tex.fill_rect(0, 0, 1024, 512, [68, 72, 78, 255]);

    // =========================================================================
    // Sign 1 (Left): "DOWNTOWN LOS SANTOS / VESPUCCI BLVD" [16..496, 16..496]
    // =========================================================================
    // White border
    tex.fill_rect(16, 16, 480, 480, [245, 246, 250, 255]);
    // Caltrans Interstate Green background with micro-honeycomb sheeting
    for y in 24..488 {
        for x in 24..488 {
            let hex = ((x / 6) + (y / 6)) % 2;
            let shade = if hex == 0 { 6u8 } else { 0u8 };
            tex.set_pixel(x, y, [12 + shade, 90 + shade, 42 + shade, 255]);
        }
    }

    // California Route 1 Green Shield
    tex.fill_rect(48, 48, 72, 72, [245, 246, 250, 255]);
    tex.fill_rect(52, 52, 64, 64, [10, 85, 38, 255]);
    tex.draw_text(74, 68, 4, "1", [255, 255, 255, 255]);

    tex.draw_text(140, 68, 4, "WEST 1 FREEWAY", [255, 255, 255, 255]);

    // Destination Lines
    tex.draw_text(48, 160, 4, "DOWNTOWN", [255, 255, 255, 255]);
    tex.draw_text(48, 210, 4, "LOS SANTOS", [255, 255, 255, 255]);
    tex.draw_text(48, 280, 3, "VESPUCCI BLVD", [235, 240, 245, 255]);
    tex.draw_text(48, 330, 3, "NEXT 3 EXITS", [235, 240, 245, 255]);

    // Downward Highway Lane Arrows
    for arrow_x in &[120, 240, 360] {
        tex.fill_rect(arrow_x - 6, 400, 12, 40, [255, 255, 255, 255]);
        // Arrow head pointing down
        for row in 0..16 {
            let span = (16 - row) * 2;
            tex.fill_rect(arrow_x - span / 2, 440 + row, span, 1, [255, 255, 255, 255]);
        }
    }

    // =========================================================================
    // Sign 2 (Right): "PORT OF SOUTH LS / CARGO TERMINAL" [512..992, 16..496]
    // =========================================================================
    tex.fill_rect(512, 16, 496, 480, [245, 246, 250, 255]);
    for y in 24..488 {
        for x in 520..1000 {
            let hex = ((x / 6) + (y / 6)) % 2;
            let shade = if hex == 0 { 6u8 } else { 0u8 };
            tex.set_pixel(x, y, [12 + shade, 90 + shade, 42 + shade, 255]);
        }
    }

    // Interstate 5 Shield (Red, White, Blue)
    tex.fill_rect(544, 48, 72, 72, [245, 246, 250, 255]);
    tex.fill_rect(548, 52, 64, 24, [215, 25, 28, 255]); // Red crown
    tex.fill_rect(548, 76, 64, 40, [24, 55, 140, 255]); // Blue lower
    tex.draw_text(570, 84, 3, "5", [255, 255, 255, 255]);

    tex.draw_text(636, 68, 4, "SOUTH 5", [255, 255, 255, 255]);

    tex.draw_text(544, 160, 4, "PORT OF SOUTH LS", [255, 255, 255, 255]);
    tex.draw_text(544, 210, 4, "CARGO TERMINAL", [255, 255, 255, 255]);
    tex.draw_text(544, 280, 3, "LA PUERTA FREEWAY", [235, 240, 245, 255]);

    // Yellow "EXIT ONLY" Tab
    tex.fill_rect(544, 350, 432, 54, [245, 195, 20, 255]);
    tex.draw_text(670, 362, 4, "EXIT ONLY", [15, 16, 20, 255]);

    tex
}

// =============================================================================
// GTA V Prologue / North Yankton Texture Suites (2048x2048)
// =============================================================================

/// Generates the authentic 2048x2048 Bobcat Security Bank Vault Texture Suite:
/// - Quadrant (0, 0, 1024, 1024): Heavy Reinforced Steel Vault Door (radial brushed steel, 16 chrome locking bolts, central combination dial, C4 blast scorch burn marks).
/// - Quadrant (1024, 0, 1024, 1024): Safety Deposit Box Wall (stainless steel brushed grid, dual master/client keyholes, numbered plates "01".."99", drop pull handles).
/// - Quadrant (0, 1024, 1024, 1024): Strapped US Hundred-Dollar Bills & Pallets ($100 intaglio currency engraving, golden $10,000 bank straps, pine wood grain pallets).
/// - Quadrant (1024, 1024, 1024, 1024): Bank Vault Concrete Floor & Frosted North Yankton Brick Walls (mottled grey epoxy aggregate, weathered brick masonry with crystalline ice glaze).
pub fn generate_prologue_vault_suite_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    for y in 0..2048 {
        for x in 0..2048 {
            let (r, g, b) = if x < 1024 && y < 1024 {
                // 1. Bobcat Security Vault Door (Top-Left)
                let cx = 512.0f32;
                let cy = 512.0f32;
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let angle = dy.atan2(dx);

                // Base brushed circular steel
                let radial_grain = (angle * 64.0).sin() * 8.0 + (dist * 0.5).sin() * 4.0;
                let noise = hash_f32(x, y) * 12.0;
                let mut vr = 95.0 + radial_grain + noise;
                let mut vg = 98.0 + radial_grain + noise;
                let mut vb = 105.0 + radial_grain + noise;

                // Outer reinforced rim (dist in 430..495)
                if (430.0..=495.0).contains(&dist) {
                    let rim_grad = ((dist - 462.5).abs() / 32.5).clamp(0.0, 1.0);
                    let rim_col = 140.0 - rim_grad * 45.0;
                    vr = rim_col;
                    vg = rim_col + 2.0;
                    vb = rim_col + 6.0;

                    // Perimeter heavy rivets every 15 degrees
                    let rivet_angle = (angle * 12.0).cos();
                    if rivet_angle > 0.92 && (dist - 462.5).abs() < 12.0 {
                        vr += 50.0;
                        vg += 50.0;
                        vb += 55.0;
                    }
                }

                // 16 Heavy Chrome Locking Bolts (radius = 380)
                let num_bolts = 16.0f32;
                let bolt_dist = (dist - 380.0).abs();
                if bolt_dist < 26.0 {
                    let norm_angle = (angle + std::f32::consts::PI) / (std::f32::consts::PI * 2.0);
                    let bolt_idx = (norm_angle * num_bolts).round();
                    let target_angle = (bolt_idx / num_bolts) * std::f32::consts::PI * 2.0 - std::f32::consts::PI;
                    let angle_diff = (angle - target_angle).abs() * 380.0;
                    let bolt_r = (bolt_dist * bolt_dist + angle_diff * angle_diff).sqrt();
                    if bolt_r < 24.0 {
                        let chrome = (1.0 - bolt_r / 24.0).powf(0.6) * 130.0;
                        let spec = if angle_diff < 8.0 && bolt_dist < 8.0 { 60.0 } else { 0.0 };
                        vr = 120.0 + chrome + spec;
                        vg = 125.0 + chrome + spec;
                        vb = 135.0 + chrome + spec;
                    }
                }

                // Central Combination Dial (radius < 170)
                if dist < 170.0 {
                    if dist > 145.0 {
                        let knurl = if ((angle * 72.0).sin() * (dist * 2.0).sin()) > 0.0 { 35.0 } else { -25.0 };
                        vr = 160.0 + knurl;
                        vg = 145.0 + knurl * 0.8;
                        vb = 60.0;
                    } else if dist > 60.0 {
                        let tick = if ((angle * 100.0 / std::f32::consts::PI).round() - (angle * 100.0 / std::f32::consts::PI)).abs() < 0.05 {
                            if dist > 115.0 { 80.0 } else { 0.0 }
                        } else {
                            0.0
                        };
                        vr = 45.0 + tick;
                        vg = 48.0 + tick;
                        vb = 52.0 + tick;
                    } else {
                        let hub_spec = (1.0 - dist / 60.0).powf(2.0) * 110.0;
                        vr = 190.0 + hub_spec;
                        vg = 160.0 + hub_spec * 0.85;
                        vb = 70.0 + hub_spec * 0.4;
                    }
                }

                // C4 Blast Scorch Marks (charge placed at bottom-center: x=512, y=720)
                let blast_dx = x as f32 - 512.0;
                let blast_dy = y as f32 - 720.0;
                let blast_dist = (blast_dx * blast_dx + blast_dy * blast_dy).sqrt();
                if blast_dist < 260.0 {
                    let blast_f = (1.0 - blast_dist / 260.0).powf(1.8);
                    let soot_noise = hash_f32(x / 4, y / 4) * 0.4 + hash_f32(x, y) * 0.6;
                    let soot = blast_f * soot_noise;

                    if blast_dist < 65.0 {
                        vr = 240.0 * (1.0 - blast_dist / 65.0) + 20.0;
                        vg = 90.0 * (1.0 - blast_dist / 65.0) + 18.0;
                        vb = 15.0;
                    } else {
                        vr *= 1.0 - soot * 0.85;
                        vg *= 1.0 - soot * 0.85;
                        vb *= 1.0 - soot * 0.80;
                    }
                }

                (vr.clamp(0.0, 255.0) as u8, vg.clamp(0.0, 255.0) as u8, vb.clamp(0.0, 255.0) as u8)
            } else if x >= 1024 && y < 1024 {
                // 2. Safety Deposit Box Wall (Top-Right: 1024..2048, 0..1024)
                let lx = x - 1024;
                let ly = y;

                let box_w = 124;
                let box_h = 62;
                let bx = lx % box_w;
                let by = ly % box_h;

                let is_seam = bx <= 2 || by <= 2;
                if is_seam {
                    (25, 27, 30)
                } else {
                    let brush = hash_f32(lx * 4, ly) * 16.0;
                    let bevel_h = if by < 6 { 28.0 } else if by > box_h - 6 { -24.0 } else { 0.0 };
                    let bevel_v = if bx < 6 { 22.0 } else if bx > box_w - 6 { -20.0 } else { 0.0 };
                    let base_steel: f32 = 165.0 + brush + bevel_h + bevel_v;

                    let mut sr: f32 = base_steel;
                    let mut sg: f32 = base_steel + 2.0;
                    let mut sb: f32 = base_steel + 6.0;

                    let d_master = ((bx as f32 - 35.0).powi(2) + (by as f32 - 31.0).powi(2)).sqrt();
                    let d_cust = ((bx as f32 - 88.0).powi(2) + (by as f32 - 31.0).powi(2)).sqrt();
                    if d_master < 7.0 || d_cust < 7.0 {
                        sr = 18.0;
                        sg = 18.0;
                        sb = 20.0;
                    } else if (7.0..11.0).contains(&d_master) || (7.0..11.0).contains(&d_cust) {
                        sr = 195.0;
                        sg = 165.0;
                        sb = 75.0;
                    }

                    if (52..=72).contains(&bx) && (44..=52).contains(&by) {
                        let handle_spec: f32 = if by == 45 { 50.0 } else { -30.0 };
                        sr = (130.0f32 + handle_spec).clamp(0.0, 255.0);
                        sg = (134.0f32 + handle_spec).clamp(0.0, 255.0);
                        sb = (142.0f32 + handle_spec).clamp(0.0, 255.0);
                    }

                    (sr.clamp(0.0, 255.0) as u8, sg.clamp(0.0, 255.0) as u8, sb.clamp(0.0, 255.0) as u8)
                }
            } else if x < 1024 && y >= 1024 {
                // 3. Strapped US Hundred-Dollar Bills & Pallets (Bottom-Left)
                let lx = x;
                let ly = y - 1024;

                let bill_w = 256;
                let bill_h = 128;
                let bx = lx % bill_w;
                let by = ly % bill_h;

                let is_stack_seam = bx <= 3 || by <= 3;
                if is_stack_seam {
                    (18, 24, 18)
                } else {
                    let in_strap = (105..=150).contains(&bx);
                    if in_strap {
                        let paper_grain = hash_f32(lx, ly) * 14.0;
                        let band_r = 230.0 + paper_grain;
                        let band_g = 195.0 + paper_grain * 0.9;
                        let band_b = 65.0 + paper_grain * 0.3;
                        (band_r.clamp(0.0, 255.0) as u8, band_g.clamp(0.0, 255.0) as u8, band_b.clamp(0.0, 255.0) as u8)
                    } else {
                        let is_border = bx < 18 || bx > bill_w - 18 || by < 14 || by > bill_h - 14;
                        let fine_engraving = ((bx as f32 * 0.8).sin() * (by as f32 * 0.8).sin()) * 18.0;
                        if is_border {
                            let cr = (35.0 + fine_engraving).clamp(20.0, 70.0) as u8;
                            let cg = (85.0 + fine_engraving * 1.4).clamp(50.0, 125.0) as u8;
                            let cb = (48.0 + fine_engraving).clamp(30.0, 80.0) as u8;
                            (cr, cg, cb)
                        } else {
                            let p_dx = bx as f32 - 70.0;
                            let p_dy = by as f32 - 64.0;
                            let in_oval = (p_dx * p_dx) / (32.0 * 32.0) + (p_dy * p_dy) / (44.0 * 44.0) < 1.0;
                            if in_oval {
                                let ink = ((p_dx * 0.4).cos() * (p_dy * 0.3).sin() * 45.0 + 130.0).clamp(60.0, 190.0);
                                (ink as u8, (ink * 1.08).clamp(0.0, 255.0) as u8, (ink * 0.95) as u8)
                            } else {
                                let fiber = if hash_f32(lx * 7, ly * 3) > 0.985 { 40.0 } else { 0.0 };
                                let paper_r = (218.0 + fine_engraving * 0.3 - fiber).clamp(180.0, 240.0) as u8;
                                let paper_g = (226.0 + fine_engraving * 0.4 - fiber * 0.5).clamp(190.0, 245.0) as u8;
                                let paper_b = (208.0 + fine_engraving * 0.3).clamp(170.0, 235.0) as u8;
                                (paper_r, paper_g, paper_b)
                            }
                        }
                    }
                }
            } else {
                // 4. Bank Vault Concrete & Frosted North Yankton Brick (Bottom-Right)
                let lx = x - 1024;
                let ly = y - 1024;

                if lx < 512 {
                    let aggregate = hash_f32(lx, ly) * 28.0;
                    let macro_stain = ((lx as f32 * 0.015).sin() * (ly as f32 * 0.015).cos()) * 18.0;
                    let cr = (125.0 + aggregate + macro_stain).clamp(90.0, 175.0) as u8;
                    let cg = (128.0 + aggregate + macro_stain).clamp(92.0, 178.0) as u8;
                    let cb = (134.0 + aggregate * 1.1 + macro_stain).clamp(95.0, 185.0) as u8;
                    (cr, cg, cb)
                } else {
                    let brick_w = 96;
                    let brick_h = 42;
                    let row = ly / brick_h;
                    let x_offset = if row % 2 == 1 { brick_w / 2 } else { 0 };
                    let bx = (lx + x_offset) % brick_w;
                    let by = ly % brick_h;

                    let is_mortar = bx <= 3 || by <= 3;
                    if is_mortar {
                        (195, 200, 208)
                    } else {
                        let clay_noise = hash_f32(lx * 2, ly * 2) * 35.0;
                        let mut br = 155.0 + clay_noise;
                        let mut bg = 75.0 + clay_noise * 0.6;
                        let mut bb = 60.0 + clay_noise * 0.5;

                        let frost_noise = hash_f32(lx / 8, ly / 8);
                        if frost_noise > 0.45 {
                            let frost_intensity = (frost_noise - 0.45) * 1.8;
                            br = br * (1.0 - frost_intensity) + 235.0 * frost_intensity;
                            bg = bg * (1.0 - frost_intensity) + 242.0 * frost_intensity;
                            bb = bb * (1.0 - frost_intensity) + 252.0 * frost_intensity;
                        }

                        (br.clamp(0.0, 255.0) as u8, bg.clamp(0.0, 255.0) as u8, bb.clamp(0.0, 255.0) as u8)
                    }
                }
            };

            tex.set_pixel(x, y, [r, g, b, 255]);
        }
    }

    tex.draw_text(320, 180, 5, "BOBCAT SECURITY", [220, 225, 235, 240]);
    tex.draw_text(305, 830, 4, "REINFORCED VAULT 4800", [190, 195, 205, 220]);
    tex.draw_text(1240, 40, 4, "SAFETY DEPOSIT DIVISION", [210, 215, 225, 240]);
    tex.draw_text(112, 1070, 3, "$10,000", [30, 60, 30, 255]);
    tex.draw_text(22, 1100, 2, "FEDERAL RESERVE NOTE", [35, 75, 40, 255]);

    tex
}

/// Generates the authentic 2048x2048 GTA 5 Character & Tactical Armory Atlas:
/// - Quadrant (0, 0, 1024, 1024): Michael Townley Winter Gear (charcoal quilted goose-down parka, fur collar, ribbed balaclava, thermal gloves).
/// - Quadrant (1024, 0, 1024, 1024): Trevor Philips Winter Gear (grungy olive M-65 military canvas, brass zipper, distressed grey balaclava, taped gloves).
/// - Quadrant (0, 1024, 1024, 1024): Tactical Armory & C4 (M4A1 Carbine in matte Parkerized steel, Picatinny rails, STANAG mag with 5.56 cartridges, Combat Pistol, Semtex C4 with digital LED timer).
/// - Quadrant (1024, 1024, 1024, 1024): North Yankton State Patrol (Forest green/khaki winter coat, embroidered gold star patch "NORTH YANKTON STATE PATROL", leather duty belt).
pub fn generate_prologue_character_atlas_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    for y in 0..2048 {
        for x in 0..2048 {
            let (r, g, b) = if x < 1024 && y < 1024 {
                // 1. Michael Townley Winter Gear (Top-Left)
                let lx = x;
                let ly = y;

                if ly < 600 {
                    // Quilted Goose-Down Parka: Horizontal baffle rows (height = 64px)
                    let baffle_y = ly % 64;
                    let baffle_curve = (baffle_y as f32 / 64.0 * std::f32::consts::PI).sin();
                    let baffle_puff = baffle_curve * 25.0;
                    let ripstop = if (lx % 12 == 0) || (ly % 12 == 0) { 15.0 } else { 0.0 };
                    let seam_shadow = if baffle_y <= 3 || baffle_y >= 61 { -35.0 } else { 0.0 };

                    let base = 48.0 + baffle_puff + ripstop + seam_shadow;
                    (base.clamp(18.0, 95.0) as u8, (base + 3.0).clamp(20.0, 98.0) as u8, (base + 8.0).clamp(25.0, 110.0) as u8)
                } else if ly < 800 {
                    // Knitted Black Wool Balaclava
                    let knit_col = (lx % 6) as f32;
                    let knit_row = (ly % 8) as f32;
                    let rib = ((knit_col - 2.5).abs() * 4.0 - knit_row * 1.5).sin() * 12.0;
                    let wool_noise = hash_f32(lx, ly) * 16.0;
                    let c = (28.0 + rib + wool_noise).clamp(12.0, 65.0) as u8;
                    (c, c, (c as f32 * 1.08).clamp(0.0, 255.0) as u8)
                } else {
                    // Tactical Thermal Gloves (Neoprene & Textured Rubber Palm)
                    let grip_pad = if ((lx / 16) % 2 == 0) ^ ((ly / 16) % 2 == 0) { 30.0 } else { 0.0 };
                    let c = (38.0 + grip_pad + hash_f32(lx, ly) * 10.0).clamp(20.0, 85.0) as u8;
                    (c, c, c)
                }
            } else if x >= 1024 && y < 1024 {
                // 2. Trevor Philips Winter Gear (Top-Right: 1024..2048, 0..1024)
                let lx = x - 1024;
                let ly = y;

                if ly < 650 {
                    // Grungy Olive M-65 Military Field Canvas
                    let twill = (((lx + ly) % 8) as f32 - 4.0) * 3.5;
                    let grime = hash_f32(lx / 32, ly / 32) * 25.0;
                    let base_r = 82.0 + twill - grime;
                    let base_g = 94.0 + twill - grime * 0.8;
                    let base_b = 60.0 + twill - grime * 1.2;

                    // Dried blood splatter spots
                    let blood_hash = hash_f32(lx / 16, ly / 16);
                    let (mut fr, mut fg, mut fb) = (base_r, base_g, base_b);
                    if blood_hash > 0.965 {
                        fr = 110.0;
                        fg = 25.0;
                        fb = 20.0;
                    }
                    (fr.clamp(0.0, 255.0) as u8, fg.clamp(0.0, 255.0) as u8, fb.clamp(0.0, 255.0) as u8)
                } else if ly < 850 {
                    // Weathered Heather-Grey Balaclava
                    let heather = hash_f32(lx, ly) * 35.0;
                    let c = (120.0 + heather).clamp(80.0, 175.0) as u8;
                    (c, c, c)
                } else {
                    // Fingerless Gloves Wrapped in Athletic Tape
                    let in_tape = (ly / 24) % 2 == 0;
                    if in_tape {
                        let tape = hash_f32(lx, ly) * 20.0 + 205.0;
                        (tape as u8, tape as u8, (tape * 0.95) as u8)
                    } else {
                        (45, 42, 38)
                    }
                }
            } else if x < 1024 && y >= 1024 {
                // 3. Tactical Weapons (M4A1 Carbine & Combat Pistol) & C4 (Bottom-Left)
                let lx = x;
                let ly = y - 1024;

                if ly < 450 {
                    // Colt M4A1 / Carbine Rifle: Parkerized dark phosphate steel & Picatinny rail
                    let rail_slot = (lx % 20) < 6;
                    let mut steel = if rail_slot { 22.0 } else { 48.0 };
                    steel += hash_f32(lx, ly) * 10.0;

                    // Mag window showing brass 5.56x45mm cartridges
                    if (400..=520).contains(&lx) && (180..=360).contains(&ly) {
                        let _round_idx = (ly - 180) / 36;
                        let in_case = (ly - 180) % 36 < 28;
                        if in_case {
                            (215, 175, 45) // Polished cartridge brass
                        } else {
                            (30, 32, 35)
                        }
                    } else {
                        (steel as u8, (steel + 2.0) as u8, (steel + 4.0) as u8)
                    }
                } else if ly < 750 {
                    // Combat Pistol: Matte black slide with rear serrations
                    let serration = (lx % 14) < 5 && lx > 600;
                    let mut p_col = if serration { 24.0 } else { 42.0 };
                    p_col += hash_f32(lx, ly) * 8.0;
                    (p_col as u8, p_col as u8, p_col as u8)
                } else {
                    // C4 Plastic Explosive Block with Digital Timer
                    if (200..=600).contains(&lx) && (780..=980).contains(&ly) {
                        // Digital Timer Board & Display
                        if (320..=480).contains(&lx) && (840..=920).contains(&ly) {
                            // Bright red LED 7-segment digital display
                            (245, 25, 20)
                        } else {
                            // Green printed circuit board (PCB)
                            (32, 95, 45)
                        }
                    } else {
                        // Semtex putty: pale grey-tan with plastic clay grain
                        let clay = hash_f32(lx, ly) * 15.0 + 175.0;
                        (clay as u8, clay as u8, (clay * 0.92) as u8)
                    }
                }
            } else {
                // 4. North Yankton State Patrol Livery & Uniform (Bottom-Right)
                let lx = x - 1024;
                let ly = y - 1024;

                if lx < 600 {
                    // Forest Green North Yankton Heavy Winter Coat
                    let weave = ((lx % 4) as f32 - (ly % 4) as f32) * 3.0;
                    let cr = (40.0 + weave).clamp(25.0, 70.0) as u8;
                    let cg = (65.0 + weave * 1.2).clamp(45.0, 95.0) as u8;
                    let cb = (45.0 + weave).clamp(30.0, 75.0) as u8;
                    (cr, cg, cb)
                } else {
                    // Heavy Leather Duty Belt with Brass Buckle
                    let leather = hash_f32(lx, ly) * 18.0 + 42.0;
                    (leather as u8, (leather * 0.7) as u8, (leather * 0.45) as u8)
                }
            };

            tex.set_pixel(x, y, [r, g, b, 255]);
        }
    }

    tex.draw_text(60, 40, 4, "M. TOWNLEY - YANKTON 2004", [235, 235, 245, 255]);
    tex.draw_text(1080, 40, 4, "T. PHILIPS - FIELD GEAR", [235, 235, 220, 255]);
    tex.draw_text(60, 1080, 4, "CARBINE RIFLE 5.56mm", [200, 205, 215, 255]);
    tex.draw_text(340, 1870, 5, "00:15", [255, 40, 30, 255]);
    tex.draw_text(1080, 1080, 4, "NORTH YANKTON STATE PATROL", [240, 210, 60, 255]);

    tex
}

/// Generates the authentic 2048x2048 Ludendorff Snowy Environment Suite:
/// - Quadrant (0, 0, 1024, 1024): Deep Packed North Yankton Powder Snow (windblown dunes, micro-crystalline glint, cyan shadow occlusion).
/// - Quadrant (1024, 0, 1024, 1024): Icy Slush Highway Asphalt (dark wet asphalt, muddy tire ruts, road salt crystals).
/// - Quadrant (0, 1024, 1024, 1024): Roadside Snowbanks & Grader Berms (compressed snow drift stratification, roadside grit spray).
/// - Quadrant (1024, 1024, 1024, 1024): Frozen Rural Architecture (weathered white cedar siding, galvanized corrugated steel, hanging icicles).
pub fn generate_ludendorff_snow_suite_2048() -> TextureRgba {
    let mut tex = TextureRgba::new(2048, 2048);

    for y in 0..2048 {
        for x in 0..2048 {
            let (r, g, b) = if x < 1024 && y < 1024 {
                // 1. Deep Packed Powder Snow (Top-Left)
                let dune_wave = ((x as f32 * 0.02).sin() * (y as f32 * 0.015).cos()) * 18.0;
                let micro_noise = hash_f32(x, y) * 12.0;

                // Ice crystal specular glint
                let glint = if hash_f32(x * 13, y * 17) > 0.982 { 38.0 } else { 0.0 };

                let sr = (236.0 + dune_wave + micro_noise + glint).clamp(200.0, 255.0) as u8;
                let sg = (242.0 + dune_wave + micro_noise + glint).clamp(210.0, 255.0) as u8;
                let sb = (252.0 + dune_wave * 0.8 + micro_noise + glint).clamp(225.0, 255.0) as u8;
                (sr, sg, sb)
            } else if x >= 1024 && y < 1024 {
                // 2. Icy Slush Highway Asphalt (Top-Right: 1024..2048, 0..1024)
                let lx = x - 1024;
                let ly = y;

                // Wet asphalt base
                let asphalt = hash_f32(lx, ly) * 18.0 + 45.0;

                // Muddy tire ruts at lx = 280..420 and lx = 620..760
                let in_rut_1 = (280..=420).contains(&lx);
                let in_rut_2 = (620..=760).contains(&lx);

                if in_rut_1 || in_rut_2 {
                    let tread_pattern = ((ly % 32) as f32 - 16.0).abs() * 2.5;
                    let mud_noise = hash_f32(lx * 2, ly) * 22.0;
                    let mr = (65.0 + tread_pattern + mud_noise).clamp(40.0, 110.0) as u8;
                    let mg = (58.0 + tread_pattern + mud_noise * 0.8).clamp(35.0, 95.0) as u8;
                    let mb = (48.0 + tread_pattern + mud_noise * 0.6).clamp(28.0, 80.0) as u8;
                    (mr, mg, mb)
                } else {
                    // Slush patches & salt crystals
                    let slush = hash_f32(lx / 24, ly / 24);
                    if slush > 0.42 {
                        let sf = (slush - 0.42) * 1.7;
                        let sr = (asphalt * (1.0 - sf) + 215.0 * sf) as u8;
                        let sg = (asphalt * (1.0 - sf) + 225.0 * sf) as u8;
                        let sb = (asphalt * (1.0 - sf) + 240.0 * sf) as u8;
                        (sr, sg, sb)
                    } else {
                        (asphalt as u8, asphalt as u8, (asphalt + 4.0) as u8)
                    }
                }
            } else if x < 1024 && y >= 1024 {
                // 3. Roadside Snowbanks & Grader Berms (Bottom-Left: 0..1024, 1024..2048)
                let _lx = x;
                let ly = y - 1024;

                // Grader blade stratification layers
                let layer = (ly as f32 * 0.08).sin() * 15.0;
                let dirt_gradient = (ly as f32 / 1024.0).powf(1.5) * 65.0; // dirtier toward bottom roadbed

                let br = (220.0 + layer - dirt_gradient).clamp(110.0, 255.0) as u8;
                let bg = (226.0 + layer - dirt_gradient * 0.9).clamp(115.0, 255.0) as u8;
                let bb = (238.0 + layer - dirt_gradient * 1.2).clamp(105.0, 255.0) as u8;
                (br, bg, bb)
            } else {
                // 4. Frozen Rural Architecture (Bottom-Right: 1024..2048, 1024..2048)
                let lx = x - 1024;
                let ly = y - 1024;

                if lx < 512 {
                    // Weathered White Cedar Barn / Bank Timber Siding
                    let plank_h = 48;
                    let py = ly % plank_h;
                    let is_gap = py <= 3;
                    if is_gap {
                        (30, 28, 25)
                    } else {
                        let grain = hash_f32(lx * 4, ly) * 18.0;
                        let peel = if hash_f32(lx / 16, ly / 8) > 0.88 { -50.0 } else { 0.0 };
                        let tr = (210.0 + grain + peel).clamp(110.0, 245.0) as u8;
                        let tg = (212.0 + grain + peel).clamp(112.0, 245.0) as u8;
                        let tb = (205.0 + grain + peel).clamp(105.0, 240.0) as u8;
                        (tr, tg, tb)
                    }
                } else {
                    // Galvanized Corrugated Steel with Icicle Glaze
                    let flute = (lx as f32 * 0.15).sin() * 35.0;
                    let spangle = hash_f32(lx, ly) * 20.0;
                    let rust = if hash_f32(lx / 16, ly / 64) > 0.92 { 50.0 } else { 0.0 };

                    let mr = (145.0 + flute + spangle + rust).clamp(70.0, 230.0) as u8;
                    let mg = (148.0 + flute + spangle - rust * 0.4).clamp(65.0, 230.0) as u8;
                    let mb = (155.0 + flute + spangle - rust * 0.8).clamp(60.0, 240.0) as u8;
                    (mr, mg, mb)
                }
            };

            tex.set_pixel(x, y, [r, g, b, 255]);
        }
    }

    tex.draw_text(60, 40, 4, "LUDENDORFF POWDER SNOW", [215, 230, 250, 255]);
    tex.draw_text(1080, 40, 4, "YANKTON HWY 48 - ICY SLUSH", [220, 225, 235, 255]);
    tex.draw_text(60, 1080, 4, "SNOWBANK STRATIFICATION", [200, 215, 235, 255]);
    tex.draw_text(1080, 1080, 4, "RURAL TIMBER & CORRUGATED STEEL", [220, 220, 230, 255]);

    tex
}

// =============================================================================
// Batch Texture Generation & Asset Export
// =============================================================================

/// Generates all authentic GTA 5 textures and exports them into the target directory.
pub fn generate_and_save_all_textures(target_dir: impl AsRef<Path>) -> Result<(), std::io::Error> {
    let dir = target_dir.as_ref();
    std::fs::create_dir_all(dir)?;

    println!("[TEXTURE PIPELINE] Generating authentic GTA 5 High-Definition Texture Collection...");

    // 1. Highway Asphalt 2048x2048
    let p_asphalt = dir.join("highway_asphalt_2048.bmp");
    if !p_asphalt.exists() {
        println!("  -> Generating 2048x2048 Highway Asphalt Suite...");
        let tex = generate_highway_asphalt_2048();
        tex.save_to_bmp(&p_asphalt)?;
        println!("     Exported: {}", p_asphalt.display());
    }

    // 2. Concrete Jersey Barrier 1024x1024
    let p_barrier = dir.join("jersey_barrier_1024.bmp");
    if !p_barrier.exists() {
        println!("  -> Generating 1024x1024 Concrete Jersey Barrier Suite...");
        let tex = generate_jersey_barrier_1024();
        tex.save_to_bmp(&p_barrier)?;
        println!("     Exported: {}", p_barrier.display());
    }

    // 3. Truffade Adder 2048x2048 Atlas
    let p_adder = dir.join("truffade_adder_atlas_2048.bmp");
    if !p_adder.exists() {
        println!("  -> Generating 2048x2048 Truffade Adder Material Atlas...");
        let tex = generate_adder_atlas_2048();
        tex.save_to_bmp(&p_adder)?;
        println!("     Exported: {}", p_adder.display());
    }

    // 4. LSPD Police Cruiser 2048x2048 Atlas
    let p_police = dir.join("lspd_police_atlas_2048.bmp");
    if !p_police.exists() {
        println!("  -> Generating 2048x2048 LSPD Police Cruiser Livery Atlas...");
        let tex = generate_police_atlas_2048();
        tex.save_to_bmp(&p_police)?;
        println!("     Exported: {}", p_police.display());
    }

    // 5. Skyscraper Facade 2048x2048 Suite
    let p_sky = dir.join("skyscraper_facade_2048.bmp");
    if !p_sky.exists() {
        println!("  -> Generating 2048x2048 Downtown Skyscraper Facade Suite...");
        let tex = generate_skyscraper_facade_2048();
        tex.save_to_bmp(&p_sky)?;
        println!("     Exported: {}", p_sky.display());
    }

    // 6. Overhead Gantry Signs 1024x512
    let p_gantry = dir.join("gantry_signs_1024.bmp");
    if !p_gantry.exists() {
        println!("  -> Generating 1024x512 Overhead Highway Directional Gantry Signs...");
        let tex = generate_gantry_signs_1024();
        tex.save_to_bmp(&p_gantry)?;
        println!("     Exported: {}", p_gantry.display());
    }

    // 7. Bobcat Security Bank Vault Suite 2048x2048
    let p_vault = dir.join("prologue_vault_suite_2048.bmp");
    if !p_vault.exists() {
        println!("  -> Generating 2048x2048 Bobcat Security Bank Vault Suite...");
        let tex = generate_prologue_vault_suite_2048();
        tex.save_to_bmp(&p_vault)?;
        println!("     Exported: {}", p_vault.display());
    }

    // 8. Prologue Character & Tactical Armory Atlas 2048x2048
    let p_char = dir.join("prologue_character_atlas_2048.bmp");
    if !p_char.exists() {
        println!("  -> Generating 2048x2048 Prologue Character & Tactical Armory Atlas...");
        let tex = generate_prologue_character_atlas_2048();
        tex.save_to_bmp(&p_char)?;
        println!("     Exported: {}", p_char.display());
    }

    // 9. Ludendorff Snow & Rural Architecture Suite 2048x2048
    let p_snow = dir.join("ludendorff_snow_suite_2048.bmp");
    if !p_snow.exists() {
        println!("  -> Generating 2048x2048 Ludendorff Snow & Rural Architecture Suite...");
        let tex = generate_ludendorff_snow_suite_2048();
        tex.save_to_bmp(&p_snow)?;
        println!("     Exported: {}", p_snow.display());
    }

    println!("[TEXTURE PIPELINE] All 9 High-Definition Texture Suites active on disk.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_texture_creation_and_bmp_roundtrip() {
        let mut tex = TextureRgba::new(64, 64);
        tex.fill_rect(10, 10, 20, 20, [255, 128, 64, 255]);
        let tmp_path = std::env::temp_dir().join("test_roundtrip.bmp");

        assert!(tex.save_to_bmp(&tmp_path).is_ok());
        let loaded = TextureRgba::load_from_bmp(&tmp_path).expect("Failed to load BMP");
        assert_eq!(loaded.width, 64);
        assert_eq!(loaded.height, 64);
        assert_eq!(loaded.get_pixel(15, 15), [255, 128, 64, 255]);
        let _ = std::fs::remove_file(tmp_path);
    }

    #[test]
    fn test_highway_asphalt_generation_properties() {
        let tex = generate_highway_asphalt_2048();
        assert_eq!(tex.width, 2048);
        assert_eq!(tex.height, 2048);
        assert_eq!(tex.data.len(), 2048 * 2048 * 4);
    }

    #[test]
    fn test_jersey_barrier_generation_properties() {
        let tex = generate_jersey_barrier_1024();
        assert_eq!(tex.width, 1024);
        assert_eq!(tex.height, 1024);
        assert_eq!(tex.data.len(), 1024 * 1024 * 4);
    }

    #[test]
    fn test_vehicle_atlases_generation_properties() {
        let adder = generate_adder_atlas_2048();
        assert_eq!(adder.width, 2048);
        assert_eq!(adder.height, 2048);

        let police = generate_police_atlas_2048();
        assert_eq!(police.width, 2048);
        assert_eq!(police.height, 2048);
    }

    #[test]
    fn test_prologue_texture_suites_properties() {
        let vault = generate_prologue_vault_suite_2048();
        assert_eq!(vault.width, 2048);
        assert_eq!(vault.height, 2048);
        assert_eq!(vault.data.len(), 2048 * 2048 * 4);

        let chars = generate_prologue_character_atlas_2048();
        assert_eq!(chars.width, 2048);
        assert_eq!(chars.height, 2048);
        assert_eq!(chars.data.len(), 2048 * 2048 * 4);

        let snow = generate_ludendorff_snow_suite_2048();
        assert_eq!(snow.width, 2048);
        assert_eq!(snow.height, 2048);
        assert_eq!(snow.data.len(), 2048 * 2048 * 4);
    }

    fn bmp_bytes(width: i32, height: i32, bpp: u16, compression: u32, pixel_data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 54];
        bytes[0..2].copy_from_slice(b"BM");
        let file_size = (54 + pixel_data.len()) as u32;
        bytes[2..6].copy_from_slice(&file_size.to_le_bytes());
        bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
        bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
        bytes[18..22].copy_from_slice(&width.to_le_bytes());
        bytes[22..26].copy_from_slice(&height.to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&bpp.to_le_bytes());
        bytes[30..34].copy_from_slice(&compression.to_le_bytes());
        bytes.extend_from_slice(pixel_data);
        bytes
    }

    fn temp_bmp(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ferge-{}-{}.bmp", tag, std::process::id()))
    }

    #[test]
    fn bmp_loader_rejects_hostile_dimensions_without_allocating() {
        let path = temp_bmp("hostile-dims");
        // 2^31 x 2^31 pixels: `width * height * 4` overflowed in the old code
        // (debug panic) and the sizing arithmetic overflowed `u32`.
        std::fs::write(&path, bmp_bytes(i32::MAX, i32::MAX, 32, 0, &[])).unwrap();
        let err = TextureRgba::load_from_bmp(&path).unwrap_err();
        assert!(
            err.contains("Invalid BMP") || err.contains("Truncated"),
            "{err}"
        );

        // Large but representable dimensions with no pixels behind them: the
        // allocation must be bounded by the file, so this is a truncation
        // error, not a 400 MB allocation.
        std::fs::write(&path, bmp_bytes(10_000, 10_000, 24, 0, &[])).unwrap();
        let err = TextureRgba::load_from_bmp(&path).unwrap_err();
        assert!(err.contains("Truncated"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bmp_loader_rejects_invalid_headers() {
        let path = temp_bmp("bad-headers");
        for (tag, bytes) in [
            ("zero width", bmp_bytes(0, 2, 24, 0, &[0; 64])),
            ("compressed", bmp_bytes(2, 2, 24, 1, &[0; 64])),
            ("bad bpp", bmp_bytes(2, 2, 8, 0, &[0; 64])),
        ] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(
                TextureRgba::load_from_bmp(&path).is_err(),
                "{tag} must be rejected"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bmp_loader_rejects_truncated_pixel_data() {
        let path = temp_bmp("truncated");
        // 4x4 at 24 bpp needs 4 rows * 12 bytes; supply only 6.
        std::fs::write(&path, bmp_bytes(4, 4, 24, 0, &[0; 6])).unwrap();
        let err = TextureRgba::load_from_bmp(&path).unwrap_err();
        assert!(err.contains("Truncated"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bmp_export_rejects_inconsistent_textures() {
        let path = temp_bmp("bad-export");
        let tex = TextureRgba {
            width: u32::MAX,
            height: u32::MAX,
            data: Vec::new(),
        };
        assert_eq!(
            tex.save_to_bmp(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert!(!path.exists(), "validation must happen before the file is created");

        let tex = TextureRgba {
            width: 2,
            height: 2,
            data: vec![0; 3],
        };
        assert_eq!(
            tex.save_to_bmp(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn texture_construction_does_not_overflow() {
        assert!(TextureRgba::new(u32::MAX, u32::MAX).data.is_empty());
        assert!(TextureRgba::from_color(u32::MAX, u32::MAX, [1, 2, 3, 4])
            .data
            .is_empty());
        // A hand-built struct whose fields disagree with its buffer is safe.
        let mut tex = TextureRgba {
            width: 4,
            height: 4,
            data: vec![0; 4],
        };
        tex.set_pixel(3, 3, [1, 2, 3, 4]);
        assert_eq!(tex.get_pixel(3, 3), [0, 0, 0, 0]);
        tex.blend_pixel(3, 3, [1, 2, 3, 4], 1.0);
    }

    #[test]
    fn rect_operations_saturate_on_hostile_coordinates() {
        let mut tex = TextureRgba::new(4, 4);
        // `x0 + w` / `y0 + h` used to overflow `u32` (debug panic).
        tex.fill_rect(u32::MAX - 1, 0, 10, 1, [1, 2, 3, 4]);
        tex.blend_rect(0, u32::MAX - 1, 1, 10, [1, 2, 3, 4], 1.0);
        assert!(tex.data.iter().all(|b| *b == 0));

        // A rectangle larger than the texture is clipped, not wrapped.
        tex.fill_rect(0, 0, u32::MAX, u32::MAX, [9, 8, 7, 255]);
        assert!(tex
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p == &[9, 8, 7, 255]));
    }

    #[test]
    fn text_drawing_saturates_on_hostile_scale_and_origin() {
        let mut tex = TextureRgba::new(4, 4);
        // `col * scale`, `start + row * scale` and `6 * scale` used to
        // overflow `u32` (debug panic).
        tex.draw_text(u32::MAX - 8, u32::MAX - 8, u32::MAX, "AB", [1, 2, 3, 4]);
        assert!(tex.data.iter().all(|b| *b == 0));

        // Normal drawing still works.
        tex.draw_text(0, 0, 1, "A", [5, 6, 7, 255]);
        assert_eq!(tex.get_pixel(0, 1), [5, 6, 7, 255]);
    }

    #[test]
    fn circle_drawing_clamps_hostile_geometry() {
        // An empty texture used to cast `height as i32 - 1 == -1` to
        // `u32::MAX` and spin over the full 2^64 pixel grid.
        let mut empty = TextureRgba::new(0, 0);
        empty.draw_circle(0, 0, 10, [1, 2, 3, 4], true);

        let mut tex = TextureRgba::new(8, 8);
        // `radius * radius` and `cx + radius` used to overflow `i32`.
        tex.draw_circle(i32::MAX, i32::MAX, i32::MAX, [1, 2, 3, 4], true);
        tex.draw_circle(i32::MIN, 0, 1, [1, 2, 3, 4], false);
        assert!(tex.data.iter().all(|b| *b == 0));

        // A huge radius centred inside covers the whole texture.
        tex.draw_circle(4, 4, i32::MAX, [5, 6, 7, 255], true);
        assert!(tex
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p == &[5, 6, 7, 255]));
    }

    #[test]
    fn bmp_row_offsets_are_computed_in_usize() {
        // 2^30 pixels: `(y * width + x) * 4` wraps to 0 in `u32`.
        let width = 65_536u32;
        let y = 16_384u32;
        assert_eq!(rgba_offset(width, 0, y), (1usize << 30) * 4);
        assert!(rgba_offset(width, 0, y) > u32::MAX as usize);
        assert_eq!(rgba_offset(4, 3, 2), 11 * 4);
    }

    #[test]
    fn bmp_export_rejects_zero_dimensions() {
        let path = temp_bmp("zero-export");
        for tex in [TextureRgba::new(0, 0), TextureRgba::new(4, 0), TextureRgba::new(0, 4)] {
            assert_eq!(
                tex.save_to_bmp(&path).unwrap_err().kind(),
                std::io::ErrorKind::InvalidData
            );
            assert!(!path.exists(), "validation must happen before the file is created");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bmp_loader_accepts_a_final_row_without_padding() {
        let path = temp_bmp("no-final-padding");
        // 1x1 24bpp: the row stride is 4 but a minimal encoder writes 3 bytes.
        std::fs::write(&path, bmp_bytes(1, 1, 24, 0, &[10, 20, 30])).unwrap();
        let tex = TextureRgba::load_from_bmp(&path).unwrap();
        assert_eq!((tex.width, tex.height), (1, 1));
        assert_eq!(tex.get_pixel(0, 0), [30, 20, 10, 255]);

        // 2x2 24bpp: one padded row (8 bytes) plus an unpadded final row (6).
        let mut pixels = vec![0u8; 8 + 6];
        pixels[8..14].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        std::fs::write(&path, bmp_bytes(2, 2, 24, 0, &pixels)).unwrap();
        let tex = TextureRgba::load_from_bmp(&path).unwrap();
        assert_eq!((tex.width, tex.height), (2, 2));
        assert_eq!(tex.get_pixel(0, 0), [3, 2, 1, 255]);

        // Missing actual pixel bytes is still a truncation error.
        std::fs::write(&path, bmp_bytes(2, 2, 24, 0, &[0; 13])).unwrap();
        let err = TextureRgba::load_from_bmp(&path).unwrap_err();
        assert!(err.contains("Truncated"), "{err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bmp_roundtrip_preserves_padded_rows() {
        let path = temp_bmp("odd-width");
        // Width 3 at 24bpp has one padding byte per row.
        let mut tex = TextureRgba::from_color(3, 2, [0, 0, 0, 255]);
        tex.set_pixel(0, 0, [1, 2, 3, 255]);
        tex.set_pixel(2, 1, [4, 5, 6, 255]);
        tex.save_to_bmp(&path).unwrap();
        assert_eq!(TextureRgba::load_from_bmp(&path).unwrap(), tex);
        let _ = std::fs::remove_file(&path);
    }
}
