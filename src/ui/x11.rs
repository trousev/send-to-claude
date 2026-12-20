//! Thin X11 helpers on top of x11rb: windows, cursors, image blits in strips,
//! stipple dimming and clipboard paste.

use std::collections::VecDeque;
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeGCAux, ChangeWindowAttributesAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, Cursor, EventMask, FillStyle, Gcontext, ImageFormat, ImageOrder, InputFocus,
    Pixmap, VisualClass, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use send_to_claude::image::RgbaImage;

use crate::ui::gfx::{Canvas, Rect};
use crate::ui::keys::Keymap;

pub struct X11 {
    pub conn: RustConnection,
    pub root: Window,
    pub width: u16,
    pub height: u16,
    pub depth: u8,
    pub visual: u32,
    pub atom_clipboard: Atom,
    pub atom_utf8: Atom,
    pub atom_paste: Atom,
}

pub struct Cursors {
    pub crosshair: Cursor,
    pub arrow: Cursor,
    pub ibeam: Cursor,
}

pub struct WindowRes {
    pub win: Window,
    pub gc: Gcontext,
    pub solid_gc: Gcontext,
    pub dim_gc: Gcontext,
    pub dim_pixmap: Pixmap,
    pub width: u16,
}

/// Split a blit into strips that fit the X11 maximum request size.
/// Returns the number of rows per strip (0 only when the region is empty).
fn rows_per_strip(region_w: u32, region_h: u32, max_request: usize) -> Result<usize, String> {
    if region_w == 0 || region_h == 0 {
        return Ok(0);
    }
    let row_bytes = region_w as usize * 4;
    if row_bytes > max_request {
        return Err(format!(
            "X11 blit row is too wide: {row_bytes} bytes for width {region_w}, maximum request {max_request} bytes"
        ));
    }
    Ok(((max_request / row_bytes).max(1)).min(region_h as usize))
}

fn check_blit_bounds(
    img_w: u32,
    img_h: u32,
    src_x: u32,
    src_y: u32,
    region_w: u32,
    region_h: u32,
) -> Result<(), String> {
    let x1 = src_x as u64 + region_w as u64;
    let y1 = src_y as u64 + region_h as u64;
    if x1 > img_w as u64 || y1 > img_h as u64 {
        return Err(format!(
            "blit region ({src_x},{src_y}) {region_w}x{region_h} exceeds image {img_w}x{img_h}"
        ));
    }
    Ok(())
}

impl X11 {
    pub fn connect() -> Result<Self, String> {
        let (conn, screen_num) = RustConnection::connect(None)
            .map_err(|e| format!("failed to connect to X11 display (is DISPLAY set?): {e}"))?;
        let setup = conn.setup();
        let screen = setup
            .roots
            .get(screen_num)
            .ok_or_else(|| "X11 server reported no screens".to_string())?;
        let root = screen.root;
        let width = screen.width_in_pixels;
        let height = screen.height_in_pixels;
        let depth = screen.root_depth;
        let visual = screen.root_visual;
        if setup.image_byte_order != ImageOrder::LSB_FIRST {
            return Err(format!(
                "unsupported X11 image byte order {:?}: only LSBFirst is supported",
                setup.image_byte_order
            ));
        }
        if depth != 24 && depth != 32 {
            return Err(format!(
                "unsupported X11 root depth {depth}: only 24 or 32-bit TrueColor is supported"
            ));
        }
        let visual_info = screen
            .allowed_depths
            .iter()
            .flat_map(|d| d.visuals.iter())
            .find(|v| v.visual_id == visual)
            .ok_or_else(|| format!("X11 root visual {visual:#x} not found in screen visuals"))?;
        if visual_info.class != VisualClass::TRUE_COLOR {
            return Err(format!(
                "unsupported X11 root visual class {:?}: only TrueColor is supported",
                visual_info.class
            ));
        }
        if visual_info.red_mask != 0xff0000
            || visual_info.green_mask != 0x00ff00
            || visual_info.blue_mask != 0x0000ff
        {
            return Err(format!(
                "unsupported X11 TrueColor masks r={:#x} g={:#x} b={:#x}: expected 0xff0000/0x00ff00/0x0000ff",
                visual_info.red_mask, visual_info.green_mask, visual_info.blue_mask
            ));
        }

        let intern = |name: &str| -> Result<Atom, String> {
            conn.intern_atom(false, name.as_bytes())
                .map_err(|e| format!("intern_atom({name}) failed: {e}"))?
                .reply()
                .map(|r| r.atom)
                .map_err(|e| format!("intern_atom({name}) reply failed: {e}"))
        };
        let atom_clipboard = intern("CLIPBOARD")?;
        let atom_utf8 = intern("UTF8_STRING")?;
        let atom_paste = intern("S2C_PASTE")?;

        Ok(Self {
            conn,
            root,
            width,
            height,
            depth,
            visual,
            atom_clipboard,
            atom_utf8,
            atom_paste,
        })
    }

    pub fn scale(&self) -> f32 {
        (self.height as f32 / 1440.0).clamp(1.0, 2.0)
    }

    pub fn create_cursors(&self) -> Cursors {
        let none = 0;
        let Ok(font) = self.conn.generate_id() else {
            return Cursors {
                crosshair: none,
                arrow: none,
                ibeam: none,
            };
        };
        if self.conn.open_font(font, b"cursor").is_err() {
            return Cursors {
                crosshair: none,
                arrow: none,
                ibeam: none,
            };
        }
        let make = |glyph: u16| -> Cursor {
            let Ok(cid) = self.conn.generate_id() else {
                return none;
            };
            let ok = self
                .conn
                .create_glyph_cursor(
                    cid,
                    font,
                    font,
                    glyph,
                    glyph + 1,
                    0xffff,
                    0xffff,
                    0xffff,
                    0x0000,
                    0x0000,
                    0x0000,
                )
                .is_ok();
            if ok {
                cid
            } else {
                none
            }
        };
        let crosshair = make(34); // XC_crosshair
        let arrow = make(68); // XC_left_ptr
        let ibeam = make(152); // XC_xterm
        let _ = self.conn.close_font(font);
        Cursors {
            crosshair,
            arrow,
            ibeam,
        }
    }

    pub fn create_window(
        &self,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        mask: EventMask,
        cursor: Cursor,
    ) -> Result<WindowRes, String> {
        let win = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        let mut aux = CreateWindowAux::new()
            .background_pixel(0x101218)
            .override_redirect(1)
            .event_mask(mask);
        if cursor != 0 {
            aux = aux.cursor(cursor);
        }
        self.conn
            .create_window(
                self.depth,
                win,
                self.root,
                x,
                y,
                w,
                h,
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual,
                &aux,
            )
            .map_err(|e| format!("create_window failed: {e}"))?;

        let gc = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_gc(
                gc,
                win,
                &CreateGCAux::new().foreground(0).graphics_exposures(0),
            )
            .map_err(|e| format!("create_gc failed: {e}"))?;

        let solid_gc = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_gc(
                solid_gc,
                win,
                &CreateGCAux::new().foreground(0).graphics_exposures(0),
            )
            .map_err(|e| format!("create_gc failed: {e}"))?;

        // 8x8 checkerboard stipple for 50% darkening.
        let dim_pixmap = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_pixmap(1, dim_pixmap, self.root, 8, 8)
            .map_err(|e| format!("create_pixmap failed: {e}"))?;
        let pix_gc = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_gc(
                pix_gc,
                dim_pixmap,
                &CreateGCAux::new()
                    .foreground(1)
                    .background(0)
                    .graphics_exposures(0),
            )
            .map_err(|e| format!("create_gc failed: {e}"))?;
        // X11 bitmaps pad each scanline to 32 bits (4 bytes for 8 pixels).
        let mut pattern = [0u8; 32];
        for (row, chunk) in pattern.chunks_exact_mut(4).enumerate() {
            chunk[0] = if row % 2 == 0 { 0xaa } else { 0x55 };
        }
        self.conn
            .put_image(
                ImageFormat::XY_BITMAP,
                dim_pixmap,
                pix_gc,
                8,
                8,
                0,
                0,
                0,
                1,
                &pattern,
            )
            .map_err(|e| format!("stipple put_image failed: {e}"))?;
        let _ = self.conn.free_gc(pix_gc);

        let dim_gc = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_gc(
                dim_gc,
                win,
                &CreateGCAux::new()
                    .foreground(0)
                    .stipple(dim_pixmap)
                    .fill_style(FillStyle::STIPPLED)
                    .graphics_exposures(0),
            )
            .map_err(|e| format!("create dim gc failed: {e}"))?;

        Ok(WindowRes {
            win,
            gc,
            solid_gc,
            dim_gc,
            dim_pixmap,
            width: w,
        })
    }

    pub fn map_and_focus(&self, res: &WindowRes) {
        let _ = self.conn.map_window(res.win);
        let _ = self
            .conn
            .set_input_focus(InputFocus::POINTER_ROOT, res.win, 0u32);
        let _ = self.conn.configure_window(
            res.win,
            &xproto::ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE),
        );
        let _ = self.conn.flush();
    }

    pub fn focus(&self, win: Window) {
        let _ = self
            .conn
            .set_input_focus(InputFocus::POINTER_ROOT, win, 0u32);
        let _ = self.conn.flush();
    }

    pub fn set_cursor(&self, win: Window, cursor: Cursor) {
        if cursor != 0 {
            let _ = self
                .conn
                .change_window_attributes(win, &ChangeWindowAttributesAux::new().cursor(cursor));
            let _ = self.conn.flush();
        }
    }

    pub fn destroy_window(&self, res: WindowRes) {
        let _ = self.conn.free_gc(res.gc);
        let _ = self.conn.free_gc(res.solid_gc);
        let _ = self.conn.free_gc(res.dim_gc);
        let _ = self.conn.free_pixmap(res.dim_pixmap);
        let _ = self.conn.destroy_window(res.win);
        let _ = self.conn.flush();
    }

    /// Blit a rectangular region of an RGBA image to `win` at `(dst_x, dst_y)`,
    /// splitting into strips that respect the server's maximum request size.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgba_region(
        &self,
        win: Window,
        gc: Gcontext,
        img: &RgbaImage,
        src_x: u32,
        src_y: u32,
        region_w: u32,
        region_h: u32,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), String> {
        if region_w == 0 || region_h == 0 {
            return Ok(());
        }
        if region_w > u16::MAX as u32 || region_h > u16::MAX as u32 {
            return Err(format!(
                "blit region {region_w}x{region_h} exceeds X11 16-bit dimensions"
            ));
        }
        if dst_x < i16::MIN as i32
            || dst_x > i16::MAX as i32
            || dst_y < i16::MIN as i32
            || dst_y > i16::MAX as i32
        {
            return Err(format!(
                "blit destination ({dst_x},{dst_y}) is out of X11 range"
            ));
        }
        check_blit_bounds(img.width, img.height, src_x, src_y, region_w, region_h)?;
        let expected = img.width as usize * img.height as usize * 4;
        if img.pixels.len() < expected {
            return Err(format!(
                "image buffer is too small: expected at least {expected} bytes, got {}",
                img.pixels.len()
            ));
        }
        let max_request = self.conn.maximum_request_bytes().saturating_sub(1024);
        if max_request < 4096 {
            return Err("X11 maximum request size is too small".into());
        }
        let rows_per_strip = rows_per_strip(region_w, region_h, max_request)?;
        let row_bytes = region_w as usize * 4;
        let mut buf = vec![0u8; row_bytes * rows_per_strip];
        let mut y = 0u32;
        while y < region_h {
            let rows = (region_h - y).min(rows_per_strip as u32);
            let bytes = row_bytes * rows as usize;
            let dst = &mut buf[..bytes];
            for ry in 0..rows {
                let sy = src_y + y + ry;
                let src_start = ((sy as usize * img.width as usize) + src_x as usize) * 4;
                let src = &img.pixels[src_start..src_start + row_bytes];
                let out_start = ry as usize * row_bytes;
                let out = &mut dst[out_start..out_start + row_bytes];
                for (sp, dp) in src.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                    dp[0] = sp[2];
                    dp[1] = sp[1];
                    dp[2] = sp[0];
                    dp[3] = 0;
                }
            }
            self.conn
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    win,
                    gc,
                    region_w as u16,
                    rows as u16,
                    dst_x as i16,
                    (dst_y + y as i32) as i16,
                    0,
                    self.depth,
                    dst,
                )
                .map_err(|e| format!("put_image failed: {e}"))?;
            y += rows;
        }
        let _ = self.conn.flush();
        Ok(())
    }

    pub fn blit_canvas(
        &self,
        res: &WindowRes,
        canvas: &Canvas,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), String> {
        let img = RgbaImage {
            width: canvas.width,
            height: canvas.height,
            pixels: canvas.pixels.clone(),
        };
        self.blit_rgba_region(
            res.win,
            res.gc,
            &img,
            0,
            0,
            canvas.width,
            canvas.height,
            dst_x,
            dst_y,
        )
    }

    pub fn fill_rect(&self, res: &WindowRes, rect: Rect, color: [u8; 3]) {
        let pixel = ((color[0] as u32) << 16) | ((color[1] as u32) << 8) | color[2] as u32;
        let _ = self
            .conn
            .change_gc(res.solid_gc, &ChangeGCAux::new().foreground(pixel));
        let _ = self.conn.poly_fill_rectangle(
            res.win,
            res.solid_gc,
            &[xproto::Rectangle {
                x: rect.x as i16,
                y: rect.y as i16,
                width: rect.w.max(0) as u16,
                height: rect.h.max(0) as u16,
            }],
        );
    }

    pub fn dim_rect(&self, res: &WindowRes, rect: Rect) {
        let _ = self.conn.poly_fill_rectangle(
            res.win,
            res.dim_gc,
            &[xproto::Rectangle {
                x: rect.x as i16,
                y: rect.y as i16,
                width: rect.w.max(0) as u16,
                height: rect.h.max(0) as u16,
            }],
        );
    }

    pub fn flush(&self) {
        let _ = self.conn.flush();
    }

    pub fn keymap(&self) -> Result<Keymap, String> {
        let setup = self.conn.setup();
        let min = setup.min_keycode;
        let max = setup.max_keycode;
        let count = max.saturating_sub(min).saturating_add(1);
        let reply = self
            .conn
            .get_keyboard_mapping(min, count)
            .map_err(|e| format!("get_keyboard_mapping failed: {e}"))?
            .reply()
            .map_err(|e| format!("get_keyboard_mapping reply failed: {e}"))?;
        Ok(Keymap::from_reply(
            min,
            reply.keysyms_per_keycode as usize,
            &reply.keysyms,
        ))
    }

    /// Ask the CLIPBOARD owner for UTF-8 text (short timeout).
    /// Other X events received while waiting are appended to `pending`.
    pub fn request_clipboard(&self, win: Window, pending: &mut VecDeque<Event>) -> Option<String> {
        if self
            .conn
            .convert_selection(
                win,
                self.atom_clipboard,
                self.atom_utf8,
                self.atom_paste,
                0u32,
            )
            .is_err()
        {
            return None;
        }
        let _ = self.conn.flush();
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            match self.conn.poll_for_event() {
                Ok(Some(Event::SelectionNotify(ev))) if ev.requestor == win => {
                    if ev.property == 0 {
                        return None;
                    }
                    let reply = self
                        .conn
                        .get_property(true, win, self.atom_paste, AtomEnum::ANY, 0, 1024 * 1024)
                        .ok()?
                        .reply()
                        .ok()?;
                    let _ = self.conn.delete_property(win, self.atom_paste);
                    let decoded = String::from_utf8_lossy(&reply.value).into_owned();
                    let _ = self.conn.flush();
                    return Some(decoded);
                }
                Ok(Some(other)) => pending.push_back(other),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(4));
                }
                Err(_) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_splitting_fits_max_request() {
        assert_eq!(rows_per_strip(100, 50, 4096).unwrap(), 10);
        assert_eq!(rows_per_strip(100, 3, 4096).unwrap(), 3);
        assert_eq!(rows_per_strip(1, 50, 4096).unwrap(), 50);
        assert_eq!(rows_per_strip(0, 50, 4096).unwrap(), 0);
        assert_eq!(rows_per_strip(100, 0, 4096).unwrap(), 0);
        // A single row larger than the request limit is a clear error.
        let err = rows_per_strip(2000, 10, 4096).unwrap_err();
        assert!(err.contains("too wide"), "{err}");
        // Boundaries: row exactly at limit still yields one row.
        assert_eq!(rows_per_strip(1024, 10, 4096).unwrap(), 1);
        assert!(rows_per_strip(1025, 10, 4096).is_err());
    }

    #[test]
    fn blit_bounds_checks_source_rectangle() {
        assert!(check_blit_bounds(100, 50, 0, 0, 100, 50).is_ok());
        assert!(check_blit_bounds(100, 50, 99, 49, 1, 1).is_ok());
        assert!(check_blit_bounds(100, 50, 100, 0, 1, 1).is_err());
        assert!(check_blit_bounds(100, 50, 0, 50, 1, 1).is_err());
        assert!(check_blit_bounds(100, 50, 90, 40, 11, 1).is_err());
        assert!(check_blit_bounds(100, 50, 90, 40, 10, 11).is_err());
        assert!(check_blit_bounds(100, 50, u32::MAX, 0, 1, 1).is_err());
    }
}
