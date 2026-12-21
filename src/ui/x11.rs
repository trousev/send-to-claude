//! Thin X11 helpers on top of x11rb: WM-managed windows, backing pixmaps,
//! image blits in strips, clipboard paste and XKB keyboard state.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xkb;
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeGCAux, ChangeWindowAttributesAux, ClientMessageEvent,
    ConnectionExt as _, CreateGCAux, CreateWindowAux, Cursor, EventMask, Gcontext, ImageFormat,
    ImageOrder, InputFocus, Pixmap, PropMode, SelectionClearEvent, SelectionNotifyEvent,
    SelectionRequestEvent, VisualClass, Window, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use send_to_claude::image::{decode_png, RgbaImage};

use crate::ui::gfx::Canvas;
use crate::ui::gfx::Rect;
use crate::ui::keys::{KeyState, Keymap};

const XKB_USE_CORE_KBD: u16 = 0x0100;

pub struct X11 {
    pub conn: RustConnection,
    pub root: Window,
    pub width: u16,
    pub height: u16,
    pub depth: u8,
    pub visual: u32,
    pub atom_clipboard: Atom,
    pub atom_utf8: Atom,
    pub atom_text: Atom,
    pub atom_targets: Atom,
    pub atom_paste: Atom,
    pub atom_wm_protocols: Atom,
    pub atom_wm_delete: Atom,
    pub atom_wm_hints: Atom,
    pub atom_wm_name: Atom,
    pub atom_wm_class: Atom,
    pub atom_net_wm_name: Atom,
    pub atom_net_wm_pid: Atom,
    pub atom_net_wm_icon: Atom,
    pub atom_net_wm_state: Atom,
    pub atom_net_wm_state_fullscreen: Atom,
    pub atom_net_active_window: Atom,
    pub atom_net_wm_window_type: Atom,
    pub atom_net_wm_window_type_normal: Atom,
    pub atom_motif_wm_hints: Atom,
    xkb_ok: bool,
    clipboard: RefCell<Option<ClipboardState>>,
    blit_buf: RefCell<Vec<u8>>,
    icon_data: OnceLock<Vec<u32>>,
}

struct ClipboardState {
    owner: Window,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardTarget {
    Utf8,
    Text,
    String,
    Targets,
    Unsupported,
}

fn encode_for_target(text: &str, target: ClipboardTarget) -> Vec<u8> {
    match target {
        ClipboardTarget::Utf8 | ClipboardTarget::Text => text.as_bytes().to_vec(),
        // X STRING is Latin-1; replace unrepresentable chars.
        ClipboardTarget::String => text
            .chars()
            .map(|c| if (c as u32) <= 0xff { c as u8 } else { b'?' })
            .collect(),
        ClipboardTarget::Targets | ClipboardTarget::Unsupported => Vec::new(),
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub struct Cursors {
    pub crosshair: Cursor,
    pub arrow: Cursor,
    pub ibeam: Cursor,
}

pub struct WindowRes {
    pub win: Window,
    /// Offscreen backing pixmap holding the complete current frame.
    pub back: Pixmap,
    pub gc: Gcontext,
    pub solid_gc: Gcontext,
    pub width: u16,
    pub height: u16,
    pub fullscreen: bool,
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

/// Encode one or more RGBA images into EWMH `_NET_WM_ICON` CARDINAL values:
/// for each icon, `[width, height, ARGB pixels...]` with alpha preserved.
fn encode_net_wm_icon(images: &[&RgbaImage]) -> Vec<u32> {
    let mut data = Vec::new();
    for img in images {
        data.push(img.width);
        data.push(img.height);
        for px in img.pixels.chunks_exact(4) {
            let r = u32::from(px[0]);
            let g = u32::from(px[1]);
            let b = u32::from(px[2]);
            let a = u32::from(px[3]);
            data.push((a << 24) | (r << 16) | (g << 8) | b);
        }
    }
    data
}

fn embedded_icon_data() -> Vec<u32> {
    const ICON_256: &[u8] = include_bytes!("../../packaging/send-to-claude-256.png");
    const ICON_512: &[u8] = include_bytes!("../../packaging/send-to-claude.png");
    let mut images = Vec::new();
    for (name, bytes) in [("256", ICON_256), ("512", ICON_512)] {
        match decode_png(bytes) {
            Ok(img) => images.push(img),
            Err(e) => eprintln!("warning: failed to decode embedded {name}px app icon: {e}"),
        }
    }
    let refs: Vec<&RgbaImage> = images.iter().collect();
    encode_net_wm_icon(&refs)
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
        let atom_text = intern("TEXT")?;
        let atom_targets = intern("TARGETS")?;
        let atom_paste = intern("S2C_PASTE")?;
        let atom_wm_protocols = intern("WM_PROTOCOLS")?;
        let atom_wm_delete = intern("WM_DELETE_WINDOW")?;
        let atom_wm_hints = intern("WM_HINTS")?;
        let atom_wm_name = intern("WM_NAME")?;
        let atom_wm_class = intern("WM_CLASS")?;
        let atom_net_wm_name = intern("_NET_WM_NAME")?;
        let atom_net_wm_pid = intern("_NET_WM_PID")?;
        let atom_net_wm_icon = intern("_NET_WM_ICON")?;
        let atom_net_wm_state = intern("_NET_WM_STATE")?;
        let atom_net_wm_state_fullscreen = intern("_NET_WM_STATE_FULLSCREEN")?;
        let atom_net_active_window = intern("_NET_ACTIVE_WINDOW")?;
        let atom_net_wm_window_type = intern("_NET_WM_WINDOW_TYPE")?;
        let atom_net_wm_window_type_normal = intern("_NET_WM_WINDOW_TYPE_NORMAL")?;
        let atom_motif_wm_hints = intern("_MOTIF_WM_HINTS")?;

        let xkb_ok = match xkb::use_extension(&conn, 1, 0) {
            Ok(cookie) => cookie.reply().map(|r| r.supported).unwrap_or(false),
            Err(_) => false,
        };

        Ok(Self {
            conn,
            root,
            width,
            height,
            depth,
            visual,
            atom_clipboard,
            atom_utf8,
            atom_text,
            atom_targets,
            atom_paste,
            atom_wm_protocols,
            atom_wm_delete,
            atom_wm_hints,
            atom_wm_name,
            atom_wm_class,
            atom_net_wm_name,
            atom_net_wm_pid,
            atom_net_wm_icon,
            atom_net_wm_state,
            atom_net_wm_state_fullscreen,
            atom_net_active_window,
            atom_net_wm_window_type,
            atom_net_wm_window_type_normal,
            atom_motif_wm_hints,
            xkb_ok,
            clipboard: RefCell::new(None),
            blit_buf: RefCell::new(Vec::new()),
            icon_data: OnceLock::new(),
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

    fn set_prop8(&self, win: Window, prop: Atom, type_: Atom, data: &[u8]) {
        let _ = self.conn.change_property(
            PropMode::REPLACE,
            win,
            prop,
            type_,
            8,
            data.len() as u32,
            data,
        );
    }

    fn set_prop32(&self, win: Window, prop: Atom, type_: Atom, vals: &[u32]) {
        let mut data = Vec::with_capacity(vals.len() * 4);
        for v in vals {
            data.extend_from_slice(&v.to_ne_bytes());
        }
        let _ = self.conn.change_property(
            PropMode::REPLACE,
            win,
            prop,
            type_,
            32,
            vals.len() as u32,
            &data,
        );
    }

    fn set_window_icon(&self, win: Window) {
        let data = self.icon_data.get_or_init(embedded_icon_data);
        if data.is_empty() {
            return;
        }
        if let Err(e) = self.conn.change_property32(
            PropMode::REPLACE,
            win,
            self.atom_net_wm_icon,
            AtomEnum::CARDINAL,
            data,
        ) {
            eprintln!("warning: failed to set _NET_WM_ICON: {e}");
        }
    }

    fn set_window_properties(&self, win: Window, title: &str, fullscreen: bool) {
        self.set_window_icon(win);
        // WM_CLASS: instance\0class\0.
        self.set_prop8(
            win,
            self.atom_wm_class,
            AtomEnum::STRING.into(),
            b"send-to-claude\0SendToClaude\0",
        );
        // Legacy WM_NAME (STRING/Latin-1) is kept ASCII; UTF-8 title goes in
        // _NET_WM_NAME.
        self.set_prop8(
            win,
            self.atom_wm_name,
            AtomEnum::STRING.into(),
            b"send-to-claude",
        );
        self.set_prop8(win, self.atom_net_wm_name, self.atom_utf8, title.as_bytes());
        self.set_prop32(
            win,
            self.atom_net_wm_pid,
            AtomEnum::CARDINAL.into(),
            &[std::process::id()],
        );
        // WM_HINTS: InputHint | StateHint, input=True, NormalState.
        self.set_prop32(
            win,
            self.atom_wm_hints,
            self.atom_wm_hints,
            &[3, 1, 1, 0, 0, 0, 0, 0, 0],
        );
        self.set_prop32(
            win,
            self.atom_wm_protocols,
            AtomEnum::ATOM.into(),
            &[self.atom_wm_delete],
        );
        // _MOTIF_WM_HINTS: MWM_HINTS_DECORATIONS, decorations=0.
        self.set_prop32(
            win,
            self.atom_motif_wm_hints,
            self.atom_motif_wm_hints,
            &[2, 0, 0, 0, 0],
        );
        self.set_prop32(
            win,
            self.atom_net_wm_window_type,
            AtomEnum::ATOM.into(),
            &[self.atom_net_wm_window_type_normal],
        );
        if fullscreen {
            self.set_prop32(
                win,
                self.atom_net_wm_state,
                AtomEnum::ATOM.into(),
                &[self.atom_net_wm_state_fullscreen],
            );
        }
    }

    /// Create a WM-managed top-level window plus an offscreen backing pixmap.
    /// The window is not mapped yet; render the complete frame into `res.back`,
    /// then call [`X11::present_and_focus`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_window(
        &self,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        mask: EventMask,
        cursor: Cursor,
        fullscreen: bool,
        title: &str,
    ) -> Result<WindowRes, String> {
        let win = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        let back = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_pixmap(self.depth, back, self.root, w, h)
            .map_err(|e| format!("create backing pixmap failed: {e}"))?;

        let mut aux = CreateWindowAux::new()
            .background_pixmap(back)
            .event_mask(mask)
            .border_pixel(0);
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
        self.set_window_properties(win, title, fullscreen);

        let gc = self
            .conn
            .generate_id()
            .map_err(|e| format!("X11 generate_id failed: {e}"))?;
        self.conn
            .create_gc(
                gc,
                back,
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
                back,
                &CreateGCAux::new().foreground(0).graphics_exposures(0),
            )
            .map_err(|e| format!("create_gc failed: {e}"))?;

        Ok(WindowRes {
            win,
            back,
            gc,
            solid_gc,
            width: w,
            height: h,
            fullscreen,
        })
    }

    fn request_active_window(&self, win: Window) {
        // EWMH _NET_ACTIVE_WINDOW, source indication 2 (pager) and CurrentTime.
        let ev = ClientMessageEvent::new(32, win, self.atom_net_active_window, [2u32, 0, 0, 0, 0]);
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        );
    }

    fn send_wm_state(&self, win: Window, state: Atom, action: u32) {
        // action: 0=remove, 1=add, 2=toggle; source indication 1 (application).
        let ev = ClientMessageEvent::new(32, win, self.atom_net_wm_state, [action, state, 0, 1, 0]);
        let _ = self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            ev,
        );
    }

    /// Map the window (which already has its complete frame in the backing
    /// pixmap as its background), copy the backing pixmap to the window and
    /// ask the window manager to focus/activate it.
    pub fn present_and_focus(&self, res: &WindowRes) {
        let _ = self.conn.map_window(res.win);
        if res.fullscreen {
            self.send_wm_state(res.win, self.atom_net_wm_state_fullscreen, 1);
        }
        let _ = self
            .conn
            .copy_area(res.back, res.win, res.gc, 0, 0, 0, 0, res.width, res.height);
        self.request_active_window(res.win);
        // Direct SetInputFocus is deferred to MapNotify/focus handlers because
        // a top-level window is not viewable until the WM maps it.
        let _ = self.conn.flush();
    }

    pub fn focus(&self, win: Window) {
        self.request_active_window(win);
        let _ = self.conn.set_input_focus(InputFocus::PARENT, win, 0u32);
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
        let _ = self.conn.free_pixmap(res.back);
        let _ = self.conn.destroy_window(res.win);
        let _ = self.conn.flush();
    }

    /// Blit a rectangular region of an RGBA image to a drawable at `(dst_x, dst_y)`,
    /// splitting into strips that respect the server's maximum request size.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_rgba_region(
        &self,
        drawable: u32,
        gc: Gcontext,
        img: &RgbaImage,
        src_x: u32,
        src_y: u32,
        region_w: u32,
        region_h: u32,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), String> {
        let expected = img.width as usize * img.height as usize * 4;
        if img.pixels.len() < expected {
            return Err(format!(
                "image buffer is too small: expected at least {expected} bytes, got {}",
                img.pixels.len()
            ));
        }
        self.blit_pixels_region(
            drawable,
            gc,
            &img.pixels,
            img.width,
            img.height,
            src_x,
            src_y,
            region_w,
            region_h,
            dst_x,
            dst_y,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_pixels_region(
        &self,
        drawable: u32,
        gc: Gcontext,
        pixels: &[u8],
        img_w: u32,
        img_h: u32,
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
        check_blit_bounds(img_w, img_h, src_x, src_y, region_w, region_h)?;
        let max_request = self.conn.maximum_request_bytes().saturating_sub(1024);
        if max_request < 4096 {
            return Err("X11 maximum request size is too small".into());
        }
        let rows_per_strip = rows_per_strip(region_w, region_h, max_request)?;
        let row_bytes = region_w as usize * 4;
        let needed = row_bytes * rows_per_strip;
        let mut buf_guard = self.blit_buf.borrow_mut();
        if buf_guard.len() < needed {
            buf_guard.resize(needed, 0);
        }
        let mut y = 0u32;
        while y < region_h {
            let rows = (region_h - y).min(rows_per_strip as u32);
            let bytes = row_bytes * rows as usize;
            {
                let dst = &mut buf_guard[..bytes];
                for ry in 0..rows {
                    let sy = src_y + y + ry;
                    let src_start = ((sy as usize * img_w as usize) + src_x as usize) * 4;
                    let src = &pixels[src_start..src_start + row_bytes];
                    let out_start = ry as usize * row_bytes;
                    let out = &mut dst[out_start..out_start + row_bytes];
                    for (sp, dp) in src.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                        dp[0] = sp[2];
                        dp[1] = sp[1];
                        dp[2] = sp[0];
                        dp[3] = 0;
                    }
                }
            }
            self.conn
                .put_image(
                    ImageFormat::Z_PIXMAP,
                    drawable,
                    gc,
                    region_w as u16,
                    rows as u16,
                    dst_x as i16,
                    (dst_y + y as i32) as i16,
                    0,
                    self.depth,
                    &buf_guard[..bytes],
                )
                .map_err(|e| format!("put_image failed: {e}"))?;
            y += rows;
        }
        Ok(())
    }

    /// Upload a rectangular region of the canvas into a drawable (normally
    /// the hidden backing pixmap), borrowing the canvas pixels directly.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_canvas_region(
        &self,
        drawable: u32,
        gc: Gcontext,
        canvas: &Canvas,
        src_x: u32,
        src_y: u32,
        region_w: u32,
        region_h: u32,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), String> {
        let expected = canvas.width as usize * canvas.height as usize * 4;
        if canvas.pixels.len() < expected {
            return Err(format!(
                "canvas buffer is too small: expected at least {expected} bytes, got {}",
                canvas.pixels.len()
            ));
        }
        self.blit_pixels_region(
            drawable,
            gc,
            &canvas.pixels,
            canvas.width,
            canvas.height,
            src_x,
            src_y,
            region_w,
            region_h,
            dst_x,
            dst_y,
        )
    }

    /// Upload the full canvas into the hidden backing pixmap.
    pub fn blit_canvas(
        &self,
        res: &WindowRes,
        canvas: &Canvas,
        dst_x: i32,
        dst_y: i32,
    ) -> Result<(), String> {
        self.blit_canvas_region(
            res.back,
            res.gc,
            canvas,
            0,
            0,
            canvas.width,
            canvas.height,
            dst_x,
            dst_y,
        )
    }

    /// Upload only a canvas region into the backing pixmap at the same
    /// coordinates (used by dirty-region form redraws).
    pub fn blit_canvas_to_back(
        &self,
        res: &WindowRes,
        canvas: &Canvas,
        rect: Rect,
    ) -> Result<(), String> {
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = (rect.x + rect.w).min(canvas.width as i32);
        let y1 = (rect.y + rect.h).min(canvas.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        self.blit_canvas_region(
            res.back,
            res.gc,
            canvas,
            x0 as u32,
            y0 as u32,
            (x1 - x0) as u32,
            (y1 - y0) as u32,
            x0,
            y0,
        )
    }

    pub fn fill_rect(&self, res: &WindowRes, rect: Rect, color: [u8; 3]) {
        let pixel = ((color[0] as u32) << 16) | ((color[1] as u32) << 8) | color[2] as u32;
        let _ = self
            .conn
            .change_gc(res.solid_gc, &ChangeGCAux::new().foreground(pixel));
        let _ = self.conn.poly_fill_rectangle(
            res.back,
            res.solid_gc,
            &[xproto::Rectangle {
                x: rect.x as i16,
                y: rect.y as i16,
                width: rect.w.max(0) as u16,
                height: rect.h.max(0) as u16,
            }],
        );
    }

    /// Copy a rectangle from the backing pixmap to the visible window.
    pub fn copy_back_to_window(&self, res: &WindowRes, rect: Rect) {
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = (rect.x + rect.w).min(res.width as i32);
        let y1 = (rect.y + rect.h).min(res.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let _ = self.conn.copy_area(
            res.back,
            res.win,
            res.gc,
            x0 as i16,
            y0 as i16,
            x0 as i16,
            y0 as i16,
            (x1 - x0) as u16,
            (y1 - y0) as u16,
        );
    }

    pub fn present_full(&self, res: &WindowRes) {
        self.copy_back_to_window(res, Rect::new(0, 0, res.width as i32, res.height as i32));
        let _ = self.conn.flush();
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

    /// Active keyboard state (modifiers + effective layout group) via XKB.
    /// Falls back to an empty state if XKB is unavailable.
    pub fn key_state(&self) -> KeyState {
        if !self.xkb_ok {
            return KeyState::default();
        }
        let Ok(cookie) = xkb::get_state(&self.conn, XKB_USE_CORE_KBD) else {
            return KeyState::default();
        };
        let Ok(reply) = cookie.reply() else {
            return KeyState::default();
        };
        let mods = u16::from(reply.mods) as u8;
        KeyState {
            shift: (mods & 1) != 0,
            caps: (mods & 2) != 0,
            ctrl: (mods & 4) != 0,
            group: u8::from(reply.group) as usize,
            alt: (mods & 8) != 0,
            super_key: (mods & 64) != 0,
        }
    }

    fn clipboard_target(&self, target: Atom) -> ClipboardTarget {
        if target == self.atom_utf8 {
            ClipboardTarget::Utf8
        } else if target == self.atom_text {
            ClipboardTarget::Text
        } else if target == Atom::from(AtomEnum::STRING) {
            ClipboardTarget::String
        } else if target == self.atom_targets {
            ClipboardTarget::Targets
        } else {
            ClipboardTarget::Unsupported
        }
    }

    /// Become the CLIPBOARD owner and store `text` locally for paste and for
    /// answering SelectionRequest from other clients.
    pub fn set_clipboard(&self, win: Window, text: &str) -> Result<(), String> {
        self.conn
            .set_selection_owner(win, self.atom_clipboard, 0u32)
            .map_err(|e| format!("set_selection_owner failed: {e}"))?;
        *self.clipboard.borrow_mut() = Some(ClipboardState {
            owner: win,
            text: text.to_string(),
        });
        let _ = self.conn.flush();
        Ok(())
    }

    /// Stored clipboard text if this app currently owns CLIPBOARD.
    pub fn clipboard_owned_text(&self) -> Option<String> {
        self.clipboard.borrow().as_ref().map(|c| c.text.clone())
    }

    pub fn handle_selection_clear(&self, ev: &SelectionClearEvent) {
        if ev.selection == self.atom_clipboard {
            let mut slot = self.clipboard.borrow_mut();
            if slot.as_ref().map(|c| c.owner) == Some(ev.owner) {
                *slot = None;
            }
        }
    }

    fn write_clipboard_property(
        &self,
        requestor: Window,
        property: Atom,
        type_: Atom,
        data: &[u8],
    ) {
        let data = if data.len() > u32::MAX as usize {
            &data[..u32::MAX as usize]
        } else {
            data
        };
        let _ = self.conn.change_property(
            PropMode::REPLACE,
            requestor,
            property,
            type_,
            8,
            data.len() as u32,
            data,
        );
    }

    fn send_selection_notify(&self, ev: &SelectionRequestEvent, property: Atom) {
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: ev.time,
            requestor: ev.requestor,
            selection: ev.selection,
            target: ev.target,
            property,
        };
        let _ = self
            .conn
            .send_event(false, ev.requestor, EventMask::NO_EVENT, notify);
        let _ = self.conn.flush();
    }

    /// Answer a SelectionRequest from another X client. Supports UTF8_STRING,
    /// TEXT, STRING and TARGETS; rejects other targets with property None.
    pub fn respond_selection_request(&self, ev: &SelectionRequestEvent) {
        let mut prop = if ev.property == 0 {
            ev.target
        } else {
            ev.property
        };
        let mut handled = false;
        if ev.selection == self.atom_clipboard {
            if let Some(text) = self.clipboard_owned_text() {
                match self.clipboard_target(ev.target) {
                    ClipboardTarget::Targets => {
                        let atoms = [
                            self.atom_utf8,
                            self.atom_text,
                            Atom::from(AtomEnum::STRING),
                            self.atom_targets,
                        ];
                        let mut data = Vec::with_capacity(atoms.len() * 4);
                        for a in atoms {
                            data.extend_from_slice(&a.to_ne_bytes());
                        }
                        let _ = self.conn.change_property(
                            PropMode::REPLACE,
                            ev.requestor,
                            prop,
                            Atom::from(AtomEnum::ATOM),
                            32,
                            atoms.len() as u32,
                            &data,
                        );
                        handled = true;
                    }
                    kind @ (ClipboardTarget::Utf8
                    | ClipboardTarget::Text
                    | ClipboardTarget::String) => {
                        let max = self.conn.maximum_request_bytes().saturating_sub(1024);
                        let text = truncate_utf8_bytes(&text, max);
                        let data = encode_for_target(text, kind);
                        self.write_clipboard_property(ev.requestor, prop, ev.target, &data);
                        handled = true;
                    }
                    ClipboardTarget::Unsupported => {}
                }
            }
        }
        if !handled {
            prop = 0;
        }
        self.send_selection_notify(ev, prop);
    }

    /// Ask the CLIPBOARD owner for UTF-8 text (short timeout). If this app owns
    /// the clipboard, return the stored text directly. SelectionRequest events
    /// received while waiting are answered immediately; other X events are
    /// appended to `pending`.
    pub fn request_clipboard(&self, win: Window, pending: &mut VecDeque<Event>) -> Option<String> {
        if let Some(text) = self.clipboard_owned_text() {
            return Some(text);
        }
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
        let deadline = Instant::now() + Duration::from_millis(800);
        loop {
            match self.conn.poll_for_event() {
                Ok(Some(Event::SelectionRequest(ev))) => {
                    self.respond_selection_request(&ev);
                }
                Ok(Some(Event::SelectionNotify(ev)))
                    if ev.requestor == win && ev.selection == self.atom_clipboard =>
                {
                    if ev.property == 0 {
                        return None;
                    }
                    let prop = if ev.property == self.atom_paste {
                        self.atom_paste
                    } else {
                        ev.property
                    };
                    let reply = self
                        .conn
                        .get_property(true, win, prop, AtomEnum::ANY, 0, 1024 * 1024)
                        .ok()?
                        .reply()
                        .ok()?;
                    let _ = self.conn.delete_property(win, prop);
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
    fn clipboard_target_encoding() {
        assert_eq!(encode_for_target("abc", ClipboardTarget::Utf8), b"abc");
        assert_eq!(
            encode_for_target("Привет", ClipboardTarget::Utf8),
            "Привет".as_bytes()
        );
        assert_eq!(
            encode_for_target("Привет", ClipboardTarget::Text),
            "Привет".as_bytes()
        );
        assert_eq!(
            encode_for_target("café-Ж", ClipboardTarget::String),
            vec![b'c', b'a', b'f', 0xe9, b'-', b'?']
        );
        assert_eq!(truncate_utf8_bytes("Привет", 3), "П");
        assert_eq!(truncate_utf8_bytes("abc", 2), "ab");
    }

    #[test]
    fn net_wm_icon_encoding_packs_argb_and_lengths() {
        let a = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![0x11, 0x22, 0x33, 0x44, 0xff, 0x00, 0x80, 0x00],
        };
        let b = RgbaImage {
            width: 1,
            height: 1,
            pixels: vec![0x0a, 0x0b, 0x0c, 0xff],
        };
        let data = encode_net_wm_icon(&[&a, &b]);
        assert_eq!(
            data,
            vec![2, 1, 0x4411_2233, 0x00ff_0080, 1, 1, 0xff0a_0b0c,]
        );
        // Header fields plus one CARDINAL per pixel for each icon.
        assert_eq!(data.len(), 2 + 2 + 2 + 1);
    }

    #[test]
    fn embedded_icons_decode_and_encode_both_sizes() {
        let data = embedded_icon_data();
        let mut pos = 0;
        let mut sizes = Vec::new();
        while pos < data.len() {
            let (w, h) = (data[pos], data[pos + 1]);
            assert!(w > 0 && h > 0);
            sizes.push((w, h));
            pos += 2 + (w as usize * h as usize);
        }
        assert_eq!(pos, data.len());
        assert_eq!(sizes, vec![(256, 256), (512, 512)]);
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
