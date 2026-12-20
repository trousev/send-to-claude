//! In-memory RGBA image type, PNG codec, cropping and scaling.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Cursor};
use std::path::{Path, PathBuf};

use crate::paths;
use crate::timeutil;

/// Simple RGBA8 image, row-major, 4 bytes per pixel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// New transparent image (all zeros).
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    /// New image filled with one RGBA color.
    pub fn new_filled(width: u32, height: u32, color: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width as usize * height as usize) {
            pixels.extend_from_slice(&color);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn get_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        ])
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[i..i + 4].copy_from_slice(&color);
    }
}

/// Decode a PNG (8-bit RGB/RGBA/gray/gray-alpha; palette is expanded) into RGBA8.
pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("failed to read PNG header: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("failed to decode PNG: {e}"))?;
    let bytes_per_pixel = info.color_type.samples() as usize;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "unsupported PNG bit depth after normalization: {:?}",
            info.bit_depth
        ));
    }
    let pixel_count = info.width as usize * info.height as usize;
    if buf.len() < pixel_count * bytes_per_pixel {
        return Err("PNG decoder returned a short buffer".into());
    }
    let mut pixels = Vec::with_capacity(pixel_count * 4);
    match info.color_type {
        png::ColorType::Rgb => {
            for chunk in buf[..pixel_count * 3].chunks_exact(3) {
                pixels.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
        }
        png::ColorType::Rgba => {
            pixels.extend_from_slice(&buf[..pixel_count * 4]);
        }
        png::ColorType::Grayscale => {
            for &g in &buf[..pixel_count] {
                pixels.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for chunk in buf[..pixel_count * 2].chunks_exact(2) {
                pixels.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
        }
        png::ColorType::Indexed => {
            return Err("indexed PNG was not expanded by the decoder".into());
        }
    }
    Ok(RgbaImage {
        width: info.width,
        height: info.height,
        pixels,
    })
}

/// Load and decode a PNG file from disk.
pub fn load_png(path: &Path) -> Result<RgbaImage, String> {
    let file =
        File::open(path).map_err(|e| format!("failed to open image {}: {e}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut bytes)
        .map_err(|e| format!("failed to read image {}: {e}", path.display()))?;
    decode_png(&bytes)
}

/// Encode an RGBA image as PNG bytes in memory.
pub fn encode_png_bytes(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let expected = img.width as usize * img.height as usize * 4;
    if img.pixels.len() != expected {
        return Err(format!(
            "image buffer size mismatch: expected {expected}, got {}",
            img.pixels.len()
        ));
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("failed to write PNG header: {e}"))?;
        writer
            .write_image_data(&img.pixels)
            .map_err(|e| format!("failed to write PNG data: {e}"))?;
        writer
            .finish()
            .map_err(|e| format!("failed to finish PNG: {e}"))?;
    }
    Ok(out)
}

/// Save an RGBA image as PNG (creating parent directories).
pub fn save_png(path: &Path, img: &RgbaImage) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        }
    }
    let bytes = encode_png_bytes(img)?;
    let file = File::create(path)
        .map_err(|e| format!("failed to create image {}: {e}", path.display()))?;
    let mut w = BufWriter::new(file);
    std::io::Write::write_all(&mut w, &bytes)
        .map_err(|e| format!("failed to write image {}: {e}", path.display()))
}

/// Crop the rectangle `(x, y, w, h)` clamped to the image bounds.
/// Returns an empty 0x0 image if the rectangle does not intersect the image.
pub fn crop_rect(img: &RgbaImage, x: i32, y: i32, w: u32, h: u32) -> RgbaImage {
    let left = (x as i64).max(0);
    let top = (y as i64).max(0);
    let right = (x as i64 + w as i64).min(img.width as i64);
    let bottom = (y as i64 + h as i64).min(img.height as i64);
    if right <= left || bottom <= top {
        return RgbaImage::new(0, 0);
    }
    let out_w = (right - left) as u32;
    let out_h = (bottom - top) as u32;
    let mut pixels = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for row in top..bottom {
        let start = ((row as usize * img.width as usize) + left as usize) * 4;
        let end = start + out_w as usize * 4;
        pixels.extend_from_slice(&img.pixels[start..end]);
    }
    RgbaImage {
        width: out_w,
        height: out_h,
        pixels,
    }
}

/// Nearest-neighbour resize.
pub fn scale_nearest(img: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    if dst_w == 0 || dst_h == 0 {
        return RgbaImage::new(0, 0);
    }
    if img.width == 0 || img.height == 0 {
        return RgbaImage::new(dst_w, dst_h);
    }
    if img.width == dst_w && img.height == dst_h {
        return img.clone();
    }
    let mut out = RgbaImage::new(dst_w, dst_h);
    for y in 0..dst_h {
        let sy = ((y as u64 * img.height as u64) / dst_h as u64) as u32;
        let sy = sy.min(img.height - 1);
        for x in 0..dst_w {
            let sx = ((x as u64 * img.width as u64) / dst_w as u64) as u32;
            let sx = sx.min(img.width - 1);
            let si = (sy as usize * img.width as usize + sx as usize) * 4;
            let di = (y as usize * dst_w as usize + x as usize) * 4;
            out.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
    out
}

/// Bilinear resize (preferred for previews).
pub fn scale_bilinear(img: &RgbaImage, dst_w: u32, dst_h: u32) -> RgbaImage {
    if dst_w == 0 || dst_h == 0 {
        return RgbaImage::new(0, 0);
    }
    if img.width == 0 || img.height == 0 {
        return RgbaImage::new(dst_w, dst_h);
    }
    if img.width == dst_w && img.height == dst_h {
        return img.clone();
    }
    let sw = img.width as f32;
    let sh = img.height as f32;
    let dw = dst_w as f32;
    let dh = dst_h as f32;
    let mut out = RgbaImage::new(dst_w, dst_h);
    for y in 0..dst_h {
        let fy = ((y as f32 + 0.5) * sh / dh - 0.5).clamp(0.0, sh - 1.0);
        let y0 = fy.floor() as u32;
        let y1 = (y0 + 1).min(img.height - 1);
        let wy = fy - y0 as f32;
        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * sw / dw - 0.5).clamp(0.0, sw - 1.0);
            let x0 = fx.floor() as u32;
            let x1 = (x0 + 1).min(img.width - 1);
            let wx = fx - x0 as f32;
            let p00 = ((y0 * img.width + x0) * 4) as usize;
            let p10 = ((y0 * img.width + x1) * 4) as usize;
            let p01 = ((y1 * img.width + x0) * 4) as usize;
            let p11 = ((y1 * img.width + x1) * 4) as usize;
            let di = (y as usize * dst_w as usize + x as usize) * 4;
            for c in 0..4 {
                let top = img.pixels[p00 + c] as f32 * (1.0 - wx) + img.pixels[p10 + c] as f32 * wx;
                let bot = img.pixels[p01 + c] as f32 * (1.0 - wx) + img.pixels[p11 + c] as f32 * wx;
                let v = top * (1.0 - wy) + bot * wy;
                out.pixels[di + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Save a screenshot into `<data>/shots/shot-YYYYMMDD-HHMMSS.png`
/// (UTC timestamp; a numeric suffix is added if the name already exists).
pub fn save_shot(img: &RgbaImage) -> Result<PathBuf, String> {
    let dir = paths::shots_dir();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create shots dir {}: {e}", dir.display()))?;
    let stamp = timeutil::compact_timestamp();
    let mut path = dir.join(format!("shot-{stamp}.png"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("shot-{stamp}-{n}.png"));
        n += 1;
    }
    save_png(&path, img)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_file(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("stc-img-{tag}-{}-{nanos}.png", std::process::id()))
    }

    fn encode_raw(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, width, height);
            enc.set_color(color);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(data).unwrap();
            w.finish().unwrap();
        }
        out
    }

    #[test]
    fn encode_png_bytes_roundtrip() {
        let img = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 128, 255, 64],
        };
        let bytes = encode_png_bytes(&img).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(decode_png(&bytes).unwrap(), img);
        let bad = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![0; 4],
        };
        assert!(encode_png_bytes(&bad).is_err());
    }

    #[test]
    fn decode_tiny_rgba_png_and_save_load_roundtrip() {
        let img = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 128, 255, 64],
        };
        let path = temp_file("roundtrip");
        save_png(&path, &img).unwrap();
        let loaded = load_png(&path).unwrap();
        assert_eq!(loaded, img);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(decode_png(&bytes).unwrap(), img);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn decode_rgb_gray_gray_alpha() {
        let rgb = encode_raw(1, 2, png::ColorType::Rgb, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            decode_png(&rgb).unwrap().pixels,
            vec![1, 2, 3, 255, 4, 5, 6, 255]
        );
        let gray = encode_raw(2, 1, png::ColorType::Grayscale, &[10, 200]);
        assert_eq!(
            decode_png(&gray).unwrap().pixels,
            vec![10, 10, 10, 255, 200, 200, 200, 255]
        );
        let ga = encode_raw(2, 1, png::ColorType::GrayscaleAlpha, &[50, 128, 99, 0]);
        assert_eq!(
            decode_png(&ga).unwrap().pixels,
            vec![50, 50, 50, 128, 99, 99, 99, 0]
        );
    }

    #[test]
    fn crop_clamps_to_bounds() {
        let img = RgbaImage {
            width: 3,
            height: 2,
            pixels: (0..24).collect(),
        };
        let c = crop_rect(&img, 1, 1, 10, 10);
        assert_eq!((c.width, c.height), (2, 1));
        assert_eq!(c.pixels, img.pixels[16..24].to_vec());
        let c2 = crop_rect(&img, -1, 0, 2, 1);
        assert_eq!((c2.width, c2.height), (1, 1));
        assert_eq!(c2.pixels, img.pixels[0..4].to_vec());
        let empty = crop_rect(&img, 10, 10, 5, 5);
        assert_eq!((empty.width, empty.height), (0, 0));
        let zero = crop_rect(&img, 0, 0, 0, 0);
        assert_eq!((zero.width, zero.height), (0, 0));
    }

    #[test]
    fn scaling_works_and_preserves_solid_color() {
        let img = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        };
        let bil = scale_bilinear(&img, 4, 4);
        assert_eq!((bil.width, bil.height, bil.pixels.len()), (4, 4, 64));
        let near = scale_nearest(&img, 4, 4);
        assert_eq!(near.get_pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(near.get_pixel(3, 3), Some([255, 255, 255, 255]));
        let solid = RgbaImage::new_filled(3, 3, [10, 20, 30, 255]);
        let scaled = scale_bilinear(&solid, 7, 5);
        assert!(scaled
            .pixels
            .chunks_exact(4)
            .all(|p| p == [10, 20, 30, 255]));
        assert_eq!(scale_bilinear(&img, 0, 3).width, 0);
    }
}
