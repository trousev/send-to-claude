//! Fullscreen selection overlay on a WM-managed fullscreen X11 window.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ButtonPressEvent, ButtonReleaseEvent, EventMask, KeyPressEvent, MotionNotifyEvent,
};
use x11rb::protocol::Event;

use send_to_claude::image::{crop_rect, scale_nearest, RgbaImage};

use crate::ui::gfx::{rgb, Canvas, Fonts, Rect};
use crate::ui::keys::{coalesce_consecutive, KeyState, XK_ESCAPE};
use crate::ui::x11::{Cursors, WindowRes, X11};

pub enum SelectionOutcome {
    Selected(RgbaImage),
    Cancelled,
}

/// Map a window-space selection rectangle to source-image pixel coordinates
/// proportionally, clamping to the image bounds.
/// Returns `(x, y, w, h)` in source image pixels.
#[allow(clippy::too_many_arguments)]
pub fn map_selection_to_image(
    rx: i32,
    ry: i32,
    rw: i32,
    rh: i32,
    win_w: u32,
    win_h: u32,
    img_w: u32,
    img_h: u32,
) -> (i32, i32, u32, u32) {
    if win_w == 0 || win_h == 0 || img_w == 0 || img_h == 0 || rw <= 0 || rh <= 0 {
        return (0, 0, 0, 0);
    }
    let x0 = rx.clamp(0, win_w as i32) as i64;
    let y0 = ry.clamp(0, win_h as i32) as i64;
    let x1 = (rx + rw).clamp(0, win_w as i32) as i64;
    let y1 = (ry + rh).clamp(0, win_h as i32) as i64;
    if x1 <= x0 || y1 <= y0 {
        return (0, 0, 0, 0);
    }
    // Round to nearest pixel edges and clamp.
    let ix0 = ((x0 * img_w as i64 + win_w as i64 / 2) / win_w as i64).clamp(0, img_w as i64) as i32;
    let iy0 = ((y0 * img_h as i64 + win_h as i64 / 2) / win_h as i64).clamp(0, img_h as i64) as i32;
    let ix1 = ((x1 * img_w as i64 + win_w as i64 / 2) / win_w as i64).clamp(0, img_w as i64) as i32;
    let iy1 = ((y1 * img_h as i64 + win_h as i64 / 2) / win_h as i64).clamp(0, img_h as i64) as i32;
    (
        ix0,
        iy0,
        (ix1 - ix0).max(0) as u32,
        (iy1 - iy0).max(0) as u32,
    )
}

/// Precompute a smooth darkened copy of the screenshot (no stipple dithering).
fn dim_image(img: &RgbaImage) -> RgbaImage {
    let mut pixels = vec![0u8; img.pixels.len()];
    for (src, dst) in img.pixels.chunks_exact(4).zip(pixels.chunks_exact_mut(4)) {
        dst[0] = ((src[0] as u32 * 46) / 100) as u8;
        dst[1] = ((src[1] as u32 * 46) / 100) as u8;
        dst[2] = ((src[2] as u32 * 46) / 100) as u8;
        dst[3] = 255;
    }
    RgbaImage {
        width: img.width,
        height: img.height,
        pixels,
    }
}

fn clip_rect(rect: Rect, max_w: i32, max_h: i32) -> Rect {
    let x0 = rect.x.max(0);
    let y0 = rect.y.max(0);
    let x1 = (rect.x + rect.w).min(max_w);
    let y1 = (rect.y + rect.h).min(max_h);
    Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

fn expand_rect(rect: Rect, pad: i32, max_w: i32, max_h: i32) -> Rect {
    clip_rect(
        Rect::new(
            rect.x - pad,
            rect.y - pad,
            rect.w + pad * 2,
            rect.h + pad * 2,
        ),
        max_w,
        max_h,
    )
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    if a.w <= 0 || a.h <= 0 {
        return b;
    }
    if b.w <= 0 || b.h <= 0 {
        return a;
    }
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn build_hint(fonts: &Fonts, scale: f32) -> Canvas {
    let text = "Выделите область  ·  Esc / ПКМ — отмена";
    let font_size = 16.0 * scale;
    let text_w = fonts.measure(text, font_size, false);
    let pad_x = (20.0 * scale) as i32;
    let w = (text_w.ceil() as i32 + pad_x * 2).max(100);
    let h = (42.0 * scale) as i32;
    let mut canvas = Canvas::new(w as u32, h as u32, rgb(0x161923));
    // subtle border
    canvas.stroke_rect(Rect::new(0, 0, w, h), 1, rgb(0x3b4258));
    let baseline = (h as f32 * 0.5) + font_size * 0.36;
    fonts.draw_text(
        &mut canvas,
        text,
        pad_x as f32 / 2.0 + (w as f32 - text_w) / 2.0 - (pad_x as f32 / 4.0),
        baseline,
        font_size,
        rgb(0xe6e9f2),
        false,
        None,
    );
    canvas
}

fn border_thickness(x11: &X11) -> i32 {
    3.max((2.0 * x11.scale()) as i32)
}

fn draw_border(x11: &X11, res: &WindowRes, rect: Rect, color: [u8; 3]) {
    let t = border_thickness(x11);
    let r = Rect::new(rect.x, rect.y, rect.w, rect.h);
    x11.fill_rect(res, Rect::new(r.x, r.y, r.w, t), color);
    x11.fill_rect(res, Rect::new(r.x, r.y + r.h - t, r.w, t), color);
    x11.fill_rect(res, Rect::new(r.x, r.y + t, t, r.h - 2 * t), color);
    x11.fill_rect(
        res,
        Rect::new(r.x + r.w - t, r.y + t, t, r.h - 2 * t),
        color,
    );
}

fn hint_rect(x11: &X11, res: &WindowRes, hint: &Canvas) -> Rect {
    let dx = (res.width as i32 - hint.width as i32) / 2;
    let dy = (28.0 * x11.scale()) as i32;
    Rect::new(dx, dy, hint.width as i32, hint.height as i32)
}

fn blit_hint(x11: &X11, res: &WindowRes, hint: &Canvas) {
    let r = hint_rect(x11, res, hint);
    let _ = x11.blit_canvas(res, hint, r.x, r.y);
}

fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32, max_w: i32, max_h: i32) -> Rect {
    let x0 = x0.clamp(0, max_w.saturating_sub(1));
    let y0 = y0.clamp(0, max_h.saturating_sub(1));
    let x1 = x1.clamp(0, max_w);
    let y1 = y1.clamp(0, max_h);
    let left = x0.min(x1);
    let top = y0.min(y1);
    let right = x0.max(x1);
    let bottom = y0.max(y1);
    Rect::new(left, top, (right - left).max(0), (bottom - top).max(0))
}

#[allow(clippy::too_many_arguments)]
fn paint_selection_rect(
    x11: &X11,
    res: &WindowRes,
    dim: &RgbaImage,
    display: &RgbaImage,
    hint: &Canvas,
    pad: i32,
    hint_rect: Rect,
    cur_rect: &mut Option<Rect>,
    new_rect: Option<Rect>,
) -> Result<(), String> {
    if *cur_rect == new_rect {
        return Ok(());
    }
    let max_w = x11.width as i32;
    let max_h = x11.height as i32;
    let old_exp = cur_rect.map(|old| expand_rect(old, pad, max_w, max_h));
    if let Some(old) = old_exp {
        restore_dim_region(x11, res, dim, old)?;
    }
    match new_rect {
        Some(nr) => {
            if nr.w > 0 && nr.h > 0 {
                x11.blit_rgba_region(
                    res.back,
                    res.gc,
                    display,
                    nr.x as u32,
                    nr.y as u32,
                    nr.w as u32,
                    nr.h as u32,
                    nr.x,
                    nr.y,
                )?;
                draw_border(x11, res, nr, [0x60, 0xa5, 0xfa]);
            }
            blit_hint(x11, res, hint);
            let mut dirty = expand_rect(nr, pad, max_w, max_h);
            if let Some(old) = old_exp {
                dirty = union_rect(dirty, old);
            }
            dirty = union_rect(dirty, hint_rect);
            x11.copy_back_to_window(res, dirty);
            x11.flush();
            *cur_rect = Some(nr);
        }
        None => {
            if old_exp.is_some() {
                blit_hint(x11, res, hint);
                let mut dirty = Rect::new(0, 0, 0, 0);
                if let Some(old) = old_exp {
                    dirty = old;
                }
                dirty = union_rect(dirty, hint_rect);
                x11.copy_back_to_window(res, dirty);
                x11.flush();
            }
            *cur_rect = None;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn restore_dim_region(
    x11: &X11,
    res: &WindowRes,
    dim: &RgbaImage,
    rect: Rect,
) -> Result<(), String> {
    if rect.w <= 0 || rect.h <= 0 {
        return Ok(());
    }
    x11.blit_rgba_region(
        res.back,
        res.gc,
        dim,
        rect.x as u32,
        rect.y as u32,
        rect.w as u32,
        rect.h as u32,
        rect.x,
        rect.y,
    )
}

/// Run the selection overlay. On selection the overlay window is returned as
/// an already-painted backdrop so the caller can keep it on screen until the
/// form window has presented its first frame.
pub fn run_overlay(
    x11: &X11,
    source: &RgbaImage,
    fonts: &Fonts,
    cursors: &Cursors,
) -> Result<(SelectionOutcome, Option<WindowRes>), String> {
    let win_w = x11.width as u32;
    let win_h = x11.height as u32;
    let display_owned;
    let display: &RgbaImage = if source.width == win_w && source.height == win_h {
        source
    } else {
        display_owned = scale_nearest(source, win_w, win_h);
        &display_owned
    };

    let keymap = x11.keymap()?;
    let hint = build_hint(fonts, x11.scale());
    let dim = dim_image(display);
    let res = x11.create_window(
        0,
        0,
        x11.width,
        x11.height,
        EventMask::EXPOSURE
            | EventMask::KEY_PRESS
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::BUTTON1_MOTION
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::FOCUS_CHANGE,
        cursors.crosshair,
        true,
        "send-to-claude — выбор области",
    )?;

    // Compose the complete initial frame into the hidden backing pixmap.
    x11.blit_rgba_region(res.back, res.gc, &dim, 0, 0, dim.width, dim.height, 0, 0)?;
    blit_hint(x11, &res, &hint);
    // Map + present + request focus; background_pixmap already contains the
    // full frame so the first visible frame is complete.
    x11.present_and_focus(&res);

    let full = Rect::new(0, 0, x11.width as i32, x11.height as i32);
    let hint_rect = hint_rect(x11, &res, &hint);
    let pad = border_thickness(x11) + 2;
    let debug_keys = std::env::var_os("S2C_DEBUG_KEYS").is_some();

    let mut drag_start: Option<(i32, i32)> = None;
    let mut cur_rect: Option<Rect> = None;

    let result = 'main: loop {
        let first = match x11.conn.wait_for_event() {
            Ok(ev) => ev,
            Err(e) => {
                x11.destroy_window(res);
                return Err(format!("X11 event error: {e}"));
            }
        };
        let mut batch = vec![first];
        while let Ok(Some(e)) = x11.conn.poll_for_event() {
            batch.push(e);
        }
        let events = coalesce_consecutive(batch, |ev| matches!(ev, Event::MotionNotify(_)));
        let mut pending_motion: Option<(i32, i32)> = None;
        let mut reset_selection = false;
        for ev in events {
            match ev {
                Event::Expose(e) if e.window == res.win => {
                    x11.copy_back_to_window(&res, full);
                    x11.flush();
                }
                Event::ClientMessage(e)
                    if e.window == res.win
                        && e.type_ == x11.atom_wm_protocols
                        && e.data.as_data32()[0] == x11.atom_wm_delete =>
                {
                    break 'main SelectionOutcome::Cancelled;
                }
                Event::MapNotify(e) if e.window == res.win => {
                    x11.focus(res.win);
                }
                Event::KeyPress(KeyPressEvent { detail, state, .. }) => {
                    let xkb = x11.key_state();
                    let ks = KeyState {
                        shift: xkb.shift || (u16::from(state) & 1) != 0,
                        caps: xkb.caps || (u16::from(state) & 2) != 0,
                        ctrl: xkb.ctrl || (u16::from(state) & 4) != 0,
                        group: xkb.group,
                        alt: xkb.alt || (u16::from(state) & 8) != 0,
                        super_key: xkb.super_key || (u16::from(state) & 64) != 0,
                    };
                    let keysym = keymap.keysym_with(detail, ks);
                    if debug_keys {
                        eprintln!(
                            "S2C_DEBUG_KEYS selection keycode={} state={:#x} shift={} caps={} group={} keysym={:#x}",
                            detail, u16::from(state), ks.shift, ks.caps, ks.group, keysym
                        );
                    }
                    if keysym == XK_ESCAPE {
                        break 'main SelectionOutcome::Cancelled;
                    }
                }
                Event::ButtonPress(ButtonPressEvent {
                    detail,
                    event_x,
                    event_y,
                    ..
                }) => {
                    x11.focus(res.win);
                    match detail {
                        1 => {
                            drag_start = Some((event_x as i32, event_y as i32));
                        }
                        3 => break 'main SelectionOutcome::Cancelled,
                        _ => {}
                    }
                }
                Event::MotionNotify(MotionNotifyEvent {
                    event_x, event_y, ..
                }) => {
                    if drag_start.is_some() {
                        pending_motion = Some((event_x as i32, event_y as i32));
                    }
                }
                Event::ButtonRelease(ButtonReleaseEvent {
                    detail,
                    event_x,
                    event_y,
                    ..
                }) => {
                    if detail == 1 {
                        if let Some((sx, sy)) = drag_start.take() {
                            pending_motion = None;
                            let ex = event_x as i32;
                            let ey = event_y as i32;
                            let dx = (ex - sx).abs();
                            let dy = (ey - sy).abs();
                            if dx < 4 || dy < 4 {
                                // Tiny click: reset selection, keep waiting.
                                reset_selection = true;
                                continue;
                            }
                            let rect =
                                normalize_rect(sx, sy, ex, ey, x11.width as i32, x11.height as i32);
                            let (ix, iy, iw, ih) = map_selection_to_image(
                                rect.x,
                                rect.y,
                                rect.w,
                                rect.h,
                                win_w,
                                win_h,
                                source.width,
                                source.height,
                            );
                            if iw >= 2 && ih >= 2 {
                                let cropped = crop_rect(source, ix, iy, iw, ih);
                                if cropped.width > 0 && cropped.height > 0 {
                                    break 'main SelectionOutcome::Selected(cropped);
                                }
                            }
                            // Degenerate selection: reset and stay in overlay.
                            reset_selection = true;
                        }
                    }
                }
                Event::Error(e) => eprintln!("X11 error (selection): {e:?}"),
                _ => {}
            }
        }
        if reset_selection {
            paint_selection_rect(
                x11,
                &res,
                &dim,
                display,
                &hint,
                pad,
                hint_rect,
                &mut cur_rect,
                None,
            )?;
        } else if let Some((mx, my)) = pending_motion {
            if let Some((sx, sy)) = drag_start {
                let new_rect = normalize_rect(sx, sy, mx, my, x11.width as i32, x11.height as i32);
                paint_selection_rect(
                    x11,
                    &res,
                    &dim,
                    display,
                    &hint,
                    pad,
                    hint_rect,
                    &mut cur_rect,
                    Some(new_rect),
                )?;
            }
        }
    };

    match result {
        SelectionOutcome::Selected(c) => Ok((SelectionOutcome::Selected(c), Some(res))),
        SelectionOutcome::Cancelled => {
            x11.destroy_window(res);
            Ok((SelectionOutcome::Cancelled, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_selection_proportional_and_clamped() {
        assert_eq!(
            map_selection_to_image(100, 50, 200, 100, 400, 200, 800, 600),
            (200, 150, 400, 300)
        );
        // Out of bounds gets clamped.
        let (x, y, w, h) = map_selection_to_image(-50, -20, 100, 40, 100, 100, 100, 100);
        assert_eq!((x, y, w, h), (0, 0, 50, 20));
        // Non-1:1 window vs image.
        let (x, y, w, h) = map_selection_to_image(0, 0, 100, 100, 1000, 1000, 4000, 2000);
        assert_eq!((x, y, w, h), (0, 0, 400, 200));
        assert_eq!(
            map_selection_to_image(0, 0, 0, 10, 100, 100, 100, 100),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn normalize_rect_orders_and_clamps() {
        let r = normalize_rect(50, 80, 10, 20, 100, 100);
        assert_eq!(r, Rect::new(10, 20, 40, 60));
        let r2 = normalize_rect(-5, -5, 200, 200, 100, 100);
        assert_eq!(r2, Rect::new(0, 0, 100, 100));
    }

    #[test]
    fn dim_image_smoothly_darkens_pixels() {
        let img = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![100, 200, 50, 255, 255, 255, 255, 255],
        };
        let d = dim_image(&img);
        assert_eq!(d.width, 2);
        assert_eq!(d.height, 1);
        assert_eq!(&d.pixels[0..4], &[46, 92, 23, 255]);
        assert_eq!(&d.pixels[4..8], &[117, 117, 117, 255]);
    }

    #[test]
    fn rect_helpers_clip_and_union() {
        let r = expand_rect(Rect::new(2, 3, 10, 10), 4, 100, 100);
        assert_eq!(r, Rect::new(0, 0, 16, 17));
        let u = union_rect(Rect::new(10, 10, 5, 5), Rect::new(0, 0, 3, 3));
        assert_eq!(u, Rect::new(0, 0, 15, 15));
        assert_eq!(
            union_rect(Rect::new(0, 0, 0, 0), Rect::new(2, 2, 1, 1)),
            Rect::new(2, 2, 1, 1)
        );
    }
}
