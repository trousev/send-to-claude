//! Software framebuffer and ab_glyph text rendering.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontArc, Glyph, PxScale, ScaleFont};

use send_to_claude::paths;

pub type Color = [u8; 4];

pub const fn rgb(hex: u32) -> Color {
    [
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
        255,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        let px = px as i32;
        let py = py as i32;
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }

    pub fn inset(&self, d: i32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: (self.w - 2 * d).max(0),
            h: (self.h - 2 * d).max(0),
        }
    }

    pub fn intersects(&self, other: Rect) -> bool {
        self.w > 0
            && self.h > 0
            && other.w > 0
            && other.h > 0
            && self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    pub fn union(&self, other: Rect) -> Rect {
        if self.w <= 0 || self.h <= 0 {
            return other;
        }
        if other.w <= 0 || other.h <= 0 {
            return *self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    bold: bool,
    size_bits: u32,
    ch: char,
    frac_x: u8,
    frac_y: u8,
}

struct RasterGlyph {
    min_x: i32,
    min_y: i32,
    width: i32,
    height: i32,
    coverage: Vec<u8>,
}

pub struct Fonts {
    regular: FontArc,
    bold: FontArc,
    glyph_cache: RefCell<HashMap<GlyphKey, RasterGlyph>>,
}

fn quantize_frac(v: f32) -> (i32, u8) {
    let floor = v.floor();
    let mut q = ((v - floor) * 16.0 + 0.5).floor() as i32;
    let mut whole = floor as i32;
    if q >= 16 {
        q -= 16;
        whole += 1;
    } else if q < 0 {
        q = 0;
    }
    (whole, q as u8)
}

fn blend_raster(
    canvas: &mut Canvas,
    glyph: &RasterGlyph,
    origin_x: i32,
    origin_y: i32,
    color: Color,
    clip: Option<Rect>,
) {
    if glyph.width <= 0 || glyph.height <= 0 {
        return;
    }
    let base_x = origin_x + glyph.min_x;
    let base_y = origin_y + glyph.min_y;
    let w = glyph.width as usize;
    for gy in 0..glyph.height {
        let py = base_y + gy;
        for gx in 0..glyph.width {
            let cov = glyph.coverage[gy as usize * w + gx as usize];
            if cov == 0 {
                continue;
            }
            let px = base_x + gx;
            if let Some(c) = clip {
                if !c.contains(px as f32, py as f32) {
                    continue;
                }
            }
            canvas.blend_pixel(px, py, color, cov as f32 / 255.0);
        }
    }
}

impl Fonts {
    pub fn load() -> Result<Self, String> {
        let regular_path = paths::find_font().ok_or_else(|| {
            "no suitable system font found (tried DejaVu/Liberation/Noto/Ubuntu)".to_string()
        })?;
        let regular = load_font(&regular_path)?;
        let bold_path = bold_candidate(&regular_path);
        let bold = bold_path
            .and_then(|p| load_font(&p).ok())
            .unwrap_or_else(|| regular.clone());
        Ok(Self {
            regular,
            bold,
            glyph_cache: RefCell::new(HashMap::new()),
        })
    }

    fn font(&self, bold: bool) -> &FontArc {
        if bold {
            &self.bold
        } else {
            &self.regular
        }
    }

    pub fn measure(&self, text: &str, size: f32, bold: bool) -> f32 {
        let font = self.font(bold);
        let scale = PxScale::from(size);
        let scaled = font.as_scaled(scale);
        let mut w = 0.0f32;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            w += scaled.h_advance(id);
        }
        w
    }

    pub fn char_advance(&self, ch: char, size: f32, bold: bool) -> f32 {
        let font = self.font(bold);
        let scaled = font.as_scaled(PxScale::from(size));
        scaled.h_advance(font.glyph_id(ch))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        canvas: &mut Canvas,
        text: &str,
        x: f32,
        baseline: f32,
        size: f32,
        color: Color,
        bold: bool,
        clip: Option<Rect>,
    ) -> f32 {
        let font = self.font(bold);
        let scale = PxScale::from(size);
        let scaled = font.as_scaled(scale);
        let size_bits = size.to_bits();
        let mut pen_x = x;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            let advance = scaled.h_advance(id);
            if ch != ' ' {
                let (origin_x, frac_x) = quantize_frac(pen_x);
                let (origin_y, frac_y) = quantize_frac(baseline);
                let key = GlyphKey {
                    bold,
                    size_bits,
                    ch,
                    frac_x,
                    frac_y,
                };
                let cache = self.glyph_cache.borrow();
                if let Some(cached) = cache.get(&key) {
                    blend_raster(canvas, cached, origin_x, origin_y, color, clip);
                    drop(cache);
                } else {
                    drop(cache);
                    let glyph = Glyph {
                        id,
                        scale,
                        position: ab_glyph::point(frac_x as f32 / 16.0, frac_y as f32 / 16.0),
                    };
                    let raster = if let Some(outlined) = font.outline_glyph(glyph) {
                        let bounds = outlined.px_bounds();
                        let min_x = bounds.min.x.floor() as i32;
                        let min_y = bounds.min.y.floor() as i32;
                        let max_x = bounds.max.x.ceil() as i32;
                        let max_y = bounds.max.y.ceil() as i32;
                        let width = (max_x - min_x).max(0);
                        let height = (max_y - min_y).max(0);
                        let mut coverage = vec![0u8; width as usize * height as usize];
                        outlined.draw(|gx, gy, c| {
                            if gx < width as u32 && gy < height as u32 {
                                let idx = gy as usize * width as usize + gx as usize;
                                coverage[idx] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                            }
                        });
                        RasterGlyph {
                            min_x,
                            min_y,
                            width,
                            height,
                            coverage,
                        }
                    } else {
                        RasterGlyph {
                            min_x: 0,
                            min_y: 0,
                            width: 0,
                            height: 0,
                            coverage: Vec::new(),
                        }
                    };
                    blend_raster(canvas, &raster, origin_x, origin_y, color, clip);
                    let mut cache = self.glyph_cache.borrow_mut();
                    if cache.len() >= 8192 {
                        cache.clear();
                    }
                    cache.insert(key, raster);
                }
            }
            pen_x += advance;
        }
        pen_x - x
    }
}

fn load_font(path: &Path) -> Result<FontArc, String> {
    let data =
        fs::read(path).map_err(|e| format!("failed to read font {}: {e}", path.display()))?;
    FontArc::try_from_vec(data).map_err(|e| format!("failed to parse font {}: {e}", path.display()))
}

fn bold_candidate(regular: &Path) -> Option<PathBuf> {
    let name = regular.file_name()?.to_str()?;
    let bold = if name.contains("DejaVuSans.ttf") {
        "DejaVuSans-Bold.ttf".to_string()
    } else if name.contains("LiberationSans-Regular.ttf") {
        "LiberationSans-Bold.ttf".to_string()
    } else if name.contains("NotoSans-Regular.ttf") {
        "NotoSans-Bold.ttf".to_string()
    } else if name.contains("Ubuntu-R.ttf") {
        "Ubuntu-B.ttf".to_string()
    } else {
        return None;
    };
    let candidate = regular.with_file_name(bold);
    candidate.is_file().then_some(candidate)
}

/// RGBA8 software canvas.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32, bg: Color) -> Self {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width as usize * height as usize) {
            pixels.extend_from_slice(&bg);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        let a = (color[3] as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        if a >= 0.999 {
            self.pixels[idx] = color[0];
            self.pixels[idx + 1] = color[1];
            self.pixels[idx + 2] = color[2];
            self.pixels[idx + 3] = 255;
            return;
        }
        let inv = 1.0 - a;
        self.pixels[idx] = (color[0] as f32 * a + self.pixels[idx] as f32 * inv).round() as u8;
        self.pixels[idx + 1] =
            (color[1] as f32 * a + self.pixels[idx + 1] as f32 * inv).round() as u8;
        self.pixels[idx + 2] =
            (color[2] as f32 * a + self.pixels[idx + 2] as f32 * inv).round() as u8;
        self.pixels[idx + 3] = 255;
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = (rect.x + rect.w).min(self.width as i32);
        let y1 = (rect.y + rect.h).min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        if color[3] == 255 {
            for y in y0..y1 {
                let start = (y as usize * self.width as usize + x0 as usize) * 4;
                let end = (y as usize * self.width as usize + x1 as usize) * 4;
                for px in self.pixels[start..end].chunks_exact_mut(4) {
                    px.copy_from_slice(&color);
                }
            }
        } else {
            for y in y0..y1 {
                for x in x0..x1 {
                    self.blend_pixel(x, y, color, 1.0);
                }
            }
        }
    }

    /// Filled rectangle with rounded corners (pixel-test only in the corners).
    pub fn fill_rounded_rect(&mut self, rect: Rect, radius: i32, color: Color) {
        let r = radius.min(rect.w / 2).min(rect.h / 2).max(0);
        if r == 0 {
            self.fill_rect(rect, color);
            return;
        }
        self.fill_rect(Rect::new(rect.x + r, rect.y, rect.w - 2 * r, rect.h), color);
        self.fill_rect(Rect::new(rect.x, rect.y + r, r, rect.h - 2 * r), color);
        self.fill_rect(
            Rect::new(rect.x + rect.w - r, rect.y + r, r, rect.h - 2 * r),
            color,
        );
        let rf = r as f32;
        for top in [true, false] {
            for left in [true, false] {
                for ly in 0..r {
                    for lx in 0..r {
                        let dx = (r - lx) as f32;
                        let dy = (r - ly) as f32;
                        if dx * dx + dy * dy <= rf * rf {
                            let px = if left {
                                rect.x + lx
                            } else {
                                rect.x + rect.w - 1 - lx
                            };
                            let py = if top {
                                rect.y + ly
                            } else {
                                rect.y + rect.h - 1 - ly
                            };
                            self.blend_pixel(px, py, color, 1.0);
                        }
                    }
                }
            }
        }
    }

    /// 1px (or `thickness`) outline rectangle inside `rect`.
    /// Copy an RGBA image (opaque) into the canvas at `(x, y)`.
    pub fn blit_image(&mut self, img: &send_to_claude::image::RgbaImage, x: i32, y: i32) {
        for row in 0..img.height as i32 {
            let dy = y + row;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for col in 0..img.width as i32 {
                let dx = x + col;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let si = (row as usize * img.width as usize + col as usize) * 4;
                let di = (dy as usize * self.width as usize + dx as usize) * 4;
                self.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
            }
        }
    }

    pub fn stroke_rect(&mut self, rect: Rect, thickness: i32, color: Color) {
        let t = thickness.max(1);
        self.fill_rect(Rect::new(rect.x, rect.y, rect.w, t), color);
        self.fill_rect(Rect::new(rect.x, rect.y + rect.h - t, rect.w, t), color);
        self.fill_rect(Rect::new(rect.x, rect.y + t, t, rect.h - 2 * t), color);
        self.fill_rect(
            Rect::new(rect.x + rect.w - t, rect.y + t, t, rect.h - 2 * t),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_fill_and_round() {
        let mut c = Canvas::new(10, 10, [0, 0, 0, 255]);
        c.fill_rect(Rect::new(2, 2, 4, 3), [255, 0, 0, 255]);
        assert_eq!(c.pixels[(3 * 10 + 3) * 4], 255);
        assert_eq!(c.pixels[13 * 4], 0);
        let mut c2 = Canvas::new(20, 20, [0, 0, 0, 255]);
        c2.fill_rounded_rect(Rect::new(0, 0, 20, 20), 6, [10, 20, 30, 255]);
        assert_eq!(&c2.pixels[0..4], &[0, 0, 0, 255]);
        assert_eq!(
            &c2.pixels[(10 * 20 + 10) * 4..(10 * 20 + 10) * 4 + 4],
            &[10, 20, 30, 255]
        );
        assert!(Rect::new(0, 0, 10, 10).contains(9.5, 9.5));
        assert!(!Rect::new(0, 0, 10, 10).contains(10.0, 5.0));
    }
}
