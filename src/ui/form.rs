//! Form window: preview, project/folder, prompt, agent, template.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ButtonPressEvent, ButtonReleaseEvent, EventMask, KeyPressEvent, MotionNotifyEvent,
};
use x11rb::protocol::Event;

use send_to_claude::config::{validate_project_name, Config};
use send_to_claude::image::{save_shot, scale_bilinear, RgbaImage};
use send_to_claude::template::{expand_template, launch, render_prompt, LaunchContext};

use crate::ui::gfx::{rgb, Canvas, Color, Fonts, Rect};
use crate::ui::keys::{
    advance_width, coalesce_consecutive, key_action, keysym_to_char, nearest_boundary_advances,
    wrap_line_index, wrap_lines_advances, KeyAction, KeyState, TextEdit, WrapLine,
};
use crate::ui::x11::{Cursors, WindowRes, X11};

const BG: Color = rgb(0x0e1017);
const CARD: Color = rgb(0x171a24);
const CARD_BORDER: Color = rgb(0x272d40);
const FIELD: Color = rgb(0x0f121b);
const FIELD_BORDER: Color = rgb(0x2c3348);
const FIELD_DISABLED: Color = rgb(0x141722);
const TEXT: Color = rgb(0xe8eaf2);
const MUTED: Color = rgb(0x939ab3);
const PLACEHOLDER: Color = rgb(0x646b84);
const DISABLED_TEXT: Color = rgb(0x555c72);
const ACCENT: Color = rgb(0x5b7cfa);
const ACCENT_HOVER: Color = rgb(0x708dff);
const BUTTON: Color = rgb(0x232a3d);
const BUTTON_HOVER: Color = rgb(0x2f3750);
const ERROR: Color = rgb(0xff8a8a);
const INFO: Color = rgb(0xa8bcff);
const ROW_HOVER: Color = rgb(0x252c40);
const FIELD_HOVER: Color = rgb(0x111624);
const SELECTION_BG: Color = [0x3e, 0x5b, 0xd6, 0xd9];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Project,
    Folder,
    Prompt,
    Agent,
    Template,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Widget {
    ProjectInput,
    ProjectBtn,
    FolderInput,
    FolderBtn,
    PromptInput,
    AgentInput,
    TemplateInput,
    CancelBtn,
    StartBtn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hover {
    None,
    Widget(Widget),
    DropdownRow(usize),
    DirRow(usize),
    DirSelect,
    DirCancel,
}

#[derive(Clone, Debug)]
struct Layout {
    scale: f32,
    win_w: i32,
    left_card: Rect,
    right_card: Rect,
    preview_area: Rect,
    project_input: Rect,
    project_btn: Rect,
    folder_input: Rect,
    folder_btn: Rect,
    prompt_input: Rect,
    agent_input: Rect,
    template_input: Rect,
    template_hint: Rect,
    cancel_btn: Rect,
    start_btn: Rect,
    status_rect: Rect,
    // Directory picker geometry (logical fixed panel).
    dir_panel: Rect,
    dir_list: Rect,
    dir_select_btn: Rect,
    dir_cancel_btn: Rect,
}

impl Layout {
    fn new(win_w: i32, _win_h: i32, scale: f32) -> Self {
        let s = scale;
        let r = |x: f32, y: f32, w: f32, h: f32| -> Rect {
            Rect::new(
                (x * s).round() as i32,
                (y * s).round() as i32,
                (w * s).round() as i32,
                (h * s).round() as i32,
            )
        };
        let left_card = r(28.0, 68.0, 520.0, 752.0);
        let right_card = r(560.0, 68.0, 1012.0, 752.0);
        let project_input = r(584.0, 112.0, 898.0, 42.0);
        let project_btn = r(1494.0, 112.0, 54.0, 42.0);
        let folder_input = r(584.0, 188.0, 898.0, 42.0);
        let folder_btn = r(1494.0, 188.0, 54.0, 42.0);
        let prompt_input = r(584.0, 286.0, 964.0, 260.0);
        let agent_input = r(584.0, 612.0, 964.0, 42.0);
        let template_input = r(584.0, 696.0, 964.0, 42.0);
        let template_hint = r(584.0, 744.0, 964.0, 60.0);
        let cancel_btn = r(1196.0, 832.0, 160.0, 52.0);
        let start_btn = r(1372.0, 832.0, 200.0, 52.0);
        let status_rect = r(28.0, 820.0, 1140.0, 72.0);
        let dir_panel = r(300.0, 56.0, 1000.0, 788.0);
        let dir_list = r(324.0, 132.0, 952.0, 630.0);
        let dir_select_btn = r(1036.0, 772.0, 220.0, 48.0);
        let dir_cancel_btn = r(860.0, 772.0, 160.0, 48.0);
        Self {
            scale,
            win_w,
            left_card,
            right_card,
            preview_area: r(48.0, 116.0, 480.0, 664.0),
            project_input,
            project_btn,
            folder_input,
            folder_btn,
            prompt_input,
            agent_input,
            template_input,
            template_hint,
            cancel_btn,
            start_btn,
            status_rect,
            dir_panel,
            dir_list,
            dir_select_btn,
            dir_cancel_btn,
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Widget> {
        let xf = x as f32;
        let yf = y as f32;
        let checks: &[(Rect, Widget)] = &[
            (self.project_input, Widget::ProjectInput),
            (self.project_btn, Widget::ProjectBtn),
            (self.folder_input, Widget::FolderInput),
            (self.folder_btn, Widget::FolderBtn),
            (self.prompt_input, Widget::PromptInput),
            (self.agent_input, Widget::AgentInput),
            (self.template_input, Widget::TemplateInput),
            (self.cancel_btn, Widget::CancelBtn),
            (self.start_btn, Widget::StartBtn),
        ];
        for (r, w) in checks {
            if r.contains(xf, yf) {
                return Some(*w);
            }
        }
        None
    }

    fn is_text_field(w: Widget) -> bool {
        matches!(
            w,
            Widget::ProjectInput
                | Widget::FolderInput
                | Widget::PromptInput
                | Widget::AgentInput
                | Widget::TemplateInput
        )
    }
}

fn widget_field(w: Widget) -> Option<Field> {
    match w {
        Widget::ProjectInput => Some(Field::Project),
        Widget::FolderInput => Some(Field::Folder),
        Widget::PromptInput => Some(Field::Prompt),
        Widget::AgentInput => Some(Field::Agent),
        Widget::TemplateInput => Some(Field::Template),
        _ => None,
    }
}

fn field_rect(layout: &Layout, f: Field) -> Rect {
    match f {
        Field::Project => layout.project_input,
        Field::Folder => layout.folder_input,
        Field::Prompt => layout.prompt_input,
        Field::Agent => layout.agent_input,
        Field::Template => layout.template_input,
    }
}

#[derive(Clone, Debug)]
struct DirRow {
    name: String,
    path: PathBuf,
}

#[derive(Clone, Debug)]
struct DirPicker {
    current: PathBuf,
    rows: Vec<DirRow>,
    scroll: usize,
    error: Option<String>,
}

impl DirPicker {
    fn open(start: PathBuf) -> Self {
        let mut p = Self {
            current: start,
            rows: Vec::new(),
            scroll: 0,
            error: None,
        };
        p.reload();
        p
    }

    fn reload(&mut self) {
        self.rows.clear();
        self.error = None;
        if let Some(parent) = self.current.parent() {
            self.rows.push(DirRow {
                name: "..".to_string(),
                path: parent.to_path_buf(),
            });
        }
        match fs::read_dir(&self.current) {
            Ok(entries) => {
                let mut dirs: Vec<String> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    // Follow symlinks via metadata so symlinked directories appear.
                    if !fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') {
                        continue;
                    }
                    dirs.push(name);
                }
                dirs.sort_by_key(|n| n.to_lowercase());
                for name in dirs {
                    let path = self.current.join(&name);
                    self.rows.push(DirRow { name, path });
                }
            }
            Err(e) => {
                self.error = Some(format!("Не удалось прочитать папку: {e}"));
            }
        }
        self.scroll = 0;
    }

    fn navigate(&mut self, path: PathBuf) {
        self.current = path;
        self.reload();
    }
}

#[derive(Clone, Debug)]
struct Dropdown {
    scroll: usize,
}

#[derive(Clone, Debug)]
struct FormState {
    project: TextEdit,
    folder: TextEdit,
    prompt: TextEdit,
    agent: TextEdit,
    template: TextEdit,
    auto_project: bool,
    focus: Option<Field>,
    hover: Hover,
    message: Option<(String, bool)>, // (text, is_error)
    prompt_scroll: usize,
    dropdown: Option<Dropdown>,
    dir_picker: Option<DirPicker>,
    /// Desired visual column preserved across consecutive vertical moves.
    vertical_goal: Option<f32>,
    /// Field currently being dragged with the primary mouse button.
    dragging: Option<Field>,
    /// Last primary click for double-click detection: (time, field, x, y).
    last_click: Option<(Instant, Field, i32, i32)>,
}

impl FormState {
    fn field(&self, f: Field) -> &TextEdit {
        match f {
            Field::Project => &self.project,
            Field::Folder => &self.folder,
            Field::Prompt => &self.prompt,
            Field::Agent => &self.agent,
            Field::Template => &self.template,
        }
    }

    fn field_mut(&mut self, f: Field) -> &mut TextEdit {
        match f {
            Field::Project => &mut self.project,
            Field::Folder => &mut self.folder,
            Field::Prompt => &mut self.prompt,
            Field::Agent => &mut self.agent,
            Field::Template => &mut self.template,
        }
    }

    fn set_message_error(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), true));
    }

    fn clear_message(&mut self) {
        self.message = None;
    }
}

fn field_order() -> [Field; 5] {
    [
        Field::Project,
        Field::Folder,
        Field::Prompt,
        Field::Agent,
        Field::Template,
    ]
}

fn cycle_focus(cur: Option<Field>, forward: bool) -> Field {
    let order = field_order();
    match cur {
        None => {
            if forward {
                Field::Prompt
            } else {
                *order.last().unwrap_or(&Field::Prompt)
            }
        }
        Some(c) => {
            if let Some(idx) = order.iter().position(|&f| f == c) {
                let n = order.len();
                if forward {
                    order[(idx + 1) % n]
                } else {
                    order[(idx + n - 1) % n]
                }
            } else if forward {
                Field::Prompt
            } else {
                Field::Folder
            }
        }
    }
}

fn expand_folder(raw: &str) -> String {
    let t = raw.trim();
    if t == "~" {
        return env::var("HOME").unwrap_or_else(|_| "/".into());
    }
    if let Some(rest) = t.strip_prefix("~/") {
        let home = env::var("HOME").unwrap_or_default();
        return format!("{home}/{rest}");
    }
    t.to_string()
}

fn basename_of(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.display().to_string())
}

// ---------- Drawing ----------

struct PromptCache {
    text: String,
    font_size: f32,
    width: f32,
    lines: Vec<WrapLine>,
}

impl PromptCache {
    fn new() -> Self {
        Self {
            text: String::new(),
            font_size: f32::NAN,
            width: f32::NAN,
            lines: Vec::new(),
        }
    }

    fn lines<'a, F: Fn(char) -> f32>(
        &'a mut self,
        text: &str,
        font_size: f32,
        width: f32,
        advance: F,
    ) -> &'a [WrapLine] {
        let width = width.max(1.0);
        if self.text != text
            || self.font_size.to_bits() != font_size.to_bits()
            || self.width.to_bits() != width.to_bits()
        {
            self.lines = wrap_lines_advances(text, width, &advance);
            self.text.clear();
            self.text.push_str(text);
            self.font_size = font_size;
            self.width = width;
        }
        &self.lines
    }
}

struct View<'a> {
    fonts: &'a Fonts,
    layout: Layout,
    preview: RgbaImage,
    dims_text: String,
    scale: f32,
    prompt_cache: RefCell<PromptCache>,
}

impl View<'_> {
    fn with_prompt_lines<R>(
        &self,
        text: &str,
        font_size: f32,
        width: f32,
        f: impl FnOnce(&[WrapLine]) -> R,
    ) -> R {
        let mut cache = self.prompt_cache.borrow_mut();
        let advance = |ch: char| self.fonts.char_advance(ch, font_size, false);
        let lines = cache.lines(text, font_size, width, advance);
        f(lines)
    }
}

fn draw_card(canvas: &mut Canvas, rect: Rect, radius: i32, border: Color, fill: Color, bw: i32) {
    canvas.fill_rounded_rect(rect, radius, border);
    let inner = rect.inset(bw);
    canvas.fill_rounded_rect(inner, (radius - bw).max(0), fill);
}

fn draw_label(
    canvas: &mut Canvas,
    fonts: &Fonts,
    text: &str,
    x: i32,
    baseline: i32,
    size: f32,
    color: Color,
) {
    fonts.draw_text(
        canvas,
        text,
        x as f32,
        baseline as f32,
        size,
        color,
        false,
        None,
    );
}

fn draw_centered(
    canvas: &mut Canvas,
    fonts: &Fonts,
    rect: Rect,
    text: &str,
    size: f32,
    color: Color,
    bold: bool,
) {
    let w = fonts.measure(text, size, bold);
    let x = rect.x as f32 + (rect.w as f32 - w) / 2.0;
    let baseline = rect.y as f32 + rect.h as f32 / 2.0 + size * 0.36;
    fonts.draw_text(canvas, text, x, baseline, size, color, bold, None);
}

fn single_line_scroll(edit: &TextEdit, avail: f32, fonts: &Fonts, size: f32) -> f32 {
    let cursor = edit.cursor.min(edit.text.len());
    let cx = fonts.measure(&edit.text[..cursor], size, false);
    if cx > avail {
        cx - avail + size * 0.8
    } else {
        0.0
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_single_line(
    canvas: &mut Canvas,
    fonts: &Fonts,
    rect: Rect,
    edit: &TextEdit,
    focused: bool,
    placeholder: &str,
    disabled: bool,
    scale: f32,
    hovered: bool,
) {
    let s = scale;
    let radius = (10.0 * s) as i32;
    let bw = if focused {
        (2.0 * s).max(2.0) as i32
    } else {
        1
    };
    let border = if disabled {
        CARD_BORDER
    } else if focused {
        ACCENT
    } else if hovered {
        rgb(0x3d4764)
    } else {
        FIELD_BORDER
    };
    let bg = if disabled {
        FIELD_DISABLED
    } else if hovered && !focused {
        FIELD_HOVER
    } else {
        FIELD
    };
    draw_card(canvas, rect, radius, border, bg, bw);
    let pad_x = (14.0 * s) as i32;
    let inner = Rect::new(
        rect.x + pad_x,
        rect.y + (4.0 * s) as i32,
        rect.w - pad_x * 2,
        rect.h - (8.0 * s) as i32,
    );
    if inner.w <= 0 || inner.h <= 0 {
        return;
    }
    let font_size = 16.0 * s;
    let text_color = if disabled { DISABLED_TEXT } else { TEXT };
    let baseline = rect.y as f32 + rect.h as f32 / 2.0 + font_size * 0.34;
    let avail = inner.w as f32;
    let scroll = if focused {
        single_line_scroll(edit, avail, fonts, font_size)
    } else {
        0.0
    };
    if focused && !disabled {
        if let Some((a, b)) = edit.selection_range() {
            let x0 = inner.x as f32 - scroll + fonts.measure(&edit.text[..a], font_size, false);
            let x1 = inner.x as f32 - scroll + fonts.measure(&edit.text[..b], font_size, false);
            let cx0 = (x0.round() as i32).max(inner.x);
            let cx1 = (x1.round() as i32).min(inner.x + inner.w);
            if cx1 > cx0 {
                canvas.fill_rect(Rect::new(cx0, inner.y, cx1 - cx0, inner.h), SELECTION_BG);
            }
        }
    }
    if edit.text.is_empty() {
        if !placeholder.is_empty() {
            fonts.draw_text(
                canvas,
                placeholder,
                inner.x as f32,
                baseline,
                font_size,
                if disabled { DISABLED_TEXT } else { PLACEHOLDER },
                false,
                Some(inner),
            );
        }
    } else {
        fonts.draw_text(
            canvas,
            &edit.text,
            inner.x as f32 - scroll,
            baseline,
            font_size,
            text_color,
            false,
            Some(inner),
        );
    }
    if focused && !disabled && !edit.has_selection() {
        let cx = fonts.measure(
            &edit.text[..edit.cursor.min(edit.text.len())],
            font_size,
            false,
        );
        let caret_x = inner.x as f32 + cx - scroll;
        if caret_x >= inner.x as f32 - 1.0 && caret_x <= (inner.x + inner.w) as f32 {
            let cw = (2.0 * s).max(2.0) as i32;
            let ch = inner.h;
            canvas.fill_rect(
                Rect::new(caret_x.round() as i32, inner.y, cw, ch),
                rgb(0xdfe6ff),
            );
        }
    }
}

fn prompt_wrap(fonts: &Fonts, text: &str, font_size: f32, avail: f32) -> Vec<WrapLine> {
    let advance = |ch: char| fonts.char_advance(ch, font_size, false);
    wrap_lines_advances(text, avail.max(1.0), &advance)
}

fn ensure_prompt_cursor_visible(state: &mut FormState, view: &View) {
    let s = view.scale;
    let font_size = 16.0 * s;
    let pad = (14.0 * s) as i32;
    let inner_w = (view.layout.prompt_input.w - pad * 2).max(1) as f32;
    let inner_h = (view.layout.prompt_input.h - (16.0 * s) as i32).max(1) as f32;
    let line_h = font_size * 1.36;
    let visible = ((inner_h / line_h).floor() as usize).max(1);
    let cursor = state.prompt.cursor;
    let (caret_line, max_scroll) =
        view.with_prompt_lines(state.prompt.text(), font_size, inner_w, |lines| {
            let caret_line = wrap_line_index(lines, cursor);
            let max_scroll = lines.len().saturating_sub(visible);
            (caret_line, max_scroll)
        });
    let mut scroll = state.prompt_scroll.min(max_scroll);
    if caret_line < scroll {
        scroll = caret_line;
    } else if caret_line >= scroll + visible {
        scroll = caret_line + 1 - visible;
    }
    state.prompt_scroll = scroll.min(max_scroll);
}

fn draw_prompt(canvas: &mut Canvas, view: &View, state: &FormState, focused: bool) {
    let s = view.scale;
    let rect = view.layout.prompt_input;
    let radius = (10.0 * s) as i32;
    let bw = if focused {
        (2.0 * s).max(2.0) as i32
    } else {
        1
    };
    let border = if focused { ACCENT } else { FIELD_BORDER };
    let bg = if state.hover == Hover::Widget(Widget::PromptInput) && !focused {
        FIELD_HOVER
    } else {
        FIELD
    };
    draw_card(canvas, rect, radius, border, bg, bw);
    let pad = (14.0 * s) as i32;
    let inner = Rect::new(
        rect.x + pad,
        rect.y + (8.0 * s) as i32,
        rect.w - pad * 2,
        rect.h - (16.0 * s) as i32,
    );
    if inner.w <= 0 || inner.h <= 0 {
        return;
    }
    let font_size = 16.0 * s;
    let line_h = font_size * 1.36;
    let visible = ((inner.h as f32 / line_h).floor() as usize).max(1);
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    view.with_prompt_lines(state.prompt.text(), font_size, inner.w as f32, |lines| {
        let max_scroll = lines.len().saturating_sub(visible);
        let scroll = state.prompt_scroll.min(max_scroll);
        if state.prompt.text.is_empty() {
            let baseline = inner.y as f32 + font_size * 0.9;
            view.fonts.draw_text(
                canvas,
                "Опишите баг или задачу…",
                inner.x as f32,
                baseline,
                font_size,
                PLACEHOLDER,
                false,
                Some(inner),
            );
        } else {
            if focused {
                if let Some((sel_a, sel_b)) = state.prompt.selection_range() {
                    for vis_i in 0..visible.min(lines.len().saturating_sub(scroll)) {
                        let line = lines[scroll + vis_i];
                        let a = sel_a.max(line.start);
                        let b = sel_b.min(line.end);
                        if a < b {
                            let x0 = inner.x as f32
                                + advance_width(&state.prompt.text[line.start..a], &advance);
                            let x1 = inner.x as f32
                                + advance_width(&state.prompt.text[line.start..b], &advance);
                            let cx0 = (x0.round() as i32).max(inner.x);
                            let cx1 = (x1.round() as i32).min(inner.x + inner.w);
                            let cy = inner.y as f32 + vis_i as f32 * line_h + 2.0 * s;
                            let ch = (line_h - 4.0 * s).max(4.0) as i32;
                            if cx1 > cx0 {
                                canvas.fill_rect(
                                    Rect::new(cx0, cy.round() as i32, cx1 - cx0, ch),
                                    SELECTION_BG,
                                );
                            }
                        }
                    }
                }
            }
            for (vis_i, line_idx) in (scroll..lines.len()).take(visible).enumerate() {
                let line = lines[line_idx];
                let text = &state.prompt.text[line.start..line.end];
                let baseline = inner.y as f32 + vis_i as f32 * line_h + font_size * 0.95;
                if !text.is_empty() {
                    view.fonts.draw_text(
                        canvas,
                        text,
                        inner.x as f32,
                        baseline,
                        font_size,
                        TEXT,
                        false,
                        Some(inner),
                    );
                }
            }
        }
        if focused && !state.prompt.has_selection() {
            let caret_line = wrap_line_index(lines, state.prompt.cursor);
            if caret_line >= scroll && caret_line < scroll + visible {
                let line = lines[caret_line];
                let end = state.prompt.cursor.min(line.end);
                let cx = advance_width(&state.prompt.text[line.start..end], &advance);
                let cx = inner.x as f32 + cx;
                let cy = inner.y as f32 + (caret_line - scroll) as f32 * line_h + 2.0 * s;
                let ch = (line_h - 4.0 * s).max(4.0) as i32;
                if cx >= inner.x as f32 - 1.0 && cx <= (inner.x + inner.w) as f32 {
                    canvas.fill_rect(
                        Rect::new(
                            cx.round() as i32,
                            cy.round() as i32,
                            (2.0 * s).max(2.0) as i32,
                            ch,
                        ),
                        rgb(0xdfe6ff),
                    );
                }
            }
        }
    });
}

fn draw_button(
    canvas: &mut Canvas,
    fonts: &Fonts,
    rect: Rect,
    label: &str,
    hovered: bool,
    primary: bool,
    scale: f32,
) {
    let s = scale;
    let (bg, color) = if primary {
        (if hovered { ACCENT_HOVER } else { ACCENT }, rgb(0xffffff))
    } else {
        (if hovered { BUTTON_HOVER } else { BUTTON }, rgb(0xdfe4f2))
    };
    canvas.fill_rounded_rect(rect, (10.0 * s) as i32, bg);
    draw_centered(canvas, fonts, rect, label, 16.0 * s, color, true);
}

fn fit_with_ellipsis(fonts: &Fonts, text: &str, size: f32, max_w: f32) -> String {
    let ellipsis = "…";
    let ell_w = fonts.measure(ellipsis, size, false);
    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        if fonts.measure(&candidate, size, false) + ell_w > max_w {
            break;
        }
        out = candidate;
    }
    out.push('…');
    out
}

fn status_lines(fonts: &Fonts, msg: &str, size: f32, width: f32, max_lines: usize) -> Vec<String> {
    let wrapped = prompt_wrap(fonts, msg, size, width);
    let mut out = Vec::new();
    let total = wrapped.len();
    for (i, line) in wrapped.iter().take(max_lines).enumerate() {
        let text = &msg[line.start..line.end];
        if (i + 1 == max_lines && total > max_lines) || fonts.measure(text, size, false) > width {
            out.push(fit_with_ellipsis(fonts, text, size, width));
        } else {
            out.push(text.to_string());
        }
    }
    out
}

fn draw_field(canvas: &mut Canvas, view: &View, state: &FormState, f: Field) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let popup_open = state.dir_picker.is_some() || state.dropdown.is_some();
    let hov = |w: Widget| !popup_open && state.hover == Hover::Widget(w);
    match f {
        Field::Project => draw_single_line(
            canvas,
            fonts,
            l.project_input,
            &state.project,
            state.focus == Some(Field::Project),
            "Название проекта",
            false,
            s,
            hov(Widget::ProjectInput),
        ),
        Field::Folder => draw_single_line(
            canvas,
            fonts,
            l.folder_input,
            &state.folder,
            state.focus == Some(Field::Folder),
            "/путь/к/репозиторию",
            false,
            s,
            hov(Widget::FolderInput),
        ),
        Field::Prompt => draw_prompt(canvas, view, state, state.focus == Some(Field::Prompt)),
        Field::Agent => draw_single_line(
            canvas,
            fonts,
            l.agent_input,
            &state.agent,
            state.focus == Some(Field::Agent),
            "claude",
            false,
            s,
            hov(Widget::AgentInput),
        ),
        Field::Template => draw_single_line(
            canvas,
            fonts,
            l.template_input,
            &state.template,
            state.focus == Some(Field::Template),
            "команда запуска",
            false,
            s,
            hov(Widget::TemplateInput),
        ),
    }
}

fn widget_rect(l: &Layout, w: Widget) -> Option<Rect> {
    match w {
        Widget::ProjectInput => Some(l.project_input),
        Widget::ProjectBtn => Some(l.project_btn),
        Widget::FolderInput => Some(l.folder_input),
        Widget::FolderBtn => Some(l.folder_btn),
        Widget::PromptInput => Some(l.prompt_input),
        Widget::AgentInput => Some(l.agent_input),
        Widget::TemplateInput => Some(l.template_input),
        Widget::CancelBtn => Some(l.cancel_btn),
        Widget::StartBtn => Some(l.start_btn),
    }
}

fn draw_widget_button(canvas: &mut Canvas, view: &View, state: &FormState, w: Widget) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let popup_open = state.dir_picker.is_some() || state.dropdown.is_some();
    let hov = |w: Widget| !popup_open && state.hover == Hover::Widget(w);
    match w {
        Widget::ProjectBtn => {
            let r = l.project_btn;
            let bg = if hov(Widget::ProjectBtn) {
                BUTTON_HOVER
            } else {
                BUTTON
            };
            canvas.fill_rounded_rect(r, (10.0 * s) as i32, bg);
            draw_centered(canvas, fonts, r, "▾", 18.0 * s, rgb(0xdfe4f2), true);
        }
        Widget::FolderBtn => {
            let r = l.folder_btn;
            let bg = if hov(Widget::FolderBtn) {
                BUTTON_HOVER
            } else {
                BUTTON
            };
            canvas.fill_rounded_rect(r, (10.0 * s) as i32, bg);
            draw_centered(canvas, fonts, r, "…", 22.0 * s, rgb(0xdfe4f2), true);
        }
        Widget::CancelBtn => draw_button(
            canvas,
            fonts,
            l.cancel_btn,
            "Отмена",
            hov(Widget::CancelBtn),
            false,
            s,
        ),
        Widget::StartBtn => draw_button(
            canvas,
            fonts,
            l.start_btn,
            "Начать",
            hov(Widget::StartBtn),
            true,
            s,
        ),
        _ => {}
    }
}

fn draw_region(canvas: &mut Canvas, view: &View, state: &FormState, region: Rect) {
    let l = &view.layout;
    for f in field_order() {
        if field_rect(l, f).intersects(region) {
            draw_field(canvas, view, state, f);
        }
    }
    for w in [
        Widget::ProjectBtn,
        Widget::FolderBtn,
        Widget::CancelBtn,
        Widget::StartBtn,
    ] {
        if widget_rect(l, w).is_some_and(|r| r.intersects(region)) {
            draw_widget_button(canvas, view, state, w);
        }
    }
}

fn draw_form(canvas: &mut Canvas, view: &View, state: &FormState, config: &Config) {
    let s = view.scale;
    let l = &view.layout;
    let fonts = view.fonts;
    canvas.fill_rect(
        Rect::new(0, 0, canvas.width as i32, canvas.height as i32),
        BG,
    );

    // Header.
    fonts.draw_text(
        canvas,
        "send-to-claude",
        28.0 * s,
        44.0 * s,
        22.0 * s,
        TEXT,
        true,
        None,
    );
    let header_hint = "Esc — отмена  ·  Ctrl+Enter — начать";
    let hw = fonts.measure(header_hint, 14.0 * s, false);
    fonts.draw_text(
        canvas,
        header_hint,
        (l.win_w as f32 - 28.0 * s) - hw,
        44.0 * s,
        14.0 * s,
        MUTED,
        false,
        None,
    );

    // Cards.
    draw_card(canvas, l.left_card, (16.0 * s) as i32, CARD_BORDER, CARD, 1);
    draw_card(
        canvas,
        l.right_card,
        (16.0 * s) as i32,
        CARD_BORDER,
        CARD,
        1,
    );

    // Left: screenshot preview.
    draw_label(
        canvas,
        fonts,
        "Скриншот",
        l.left_card.x + (20.0 * s) as i32,
        (104.0 * s) as i32,
        15.0 * s,
        TEXT,
    );
    let dw = fonts.measure(&view.dims_text, 13.0 * s, false);
    fonts.draw_text(
        canvas,
        &view.dims_text,
        (l.left_card.x + l.left_card.w - (20.0 * s) as i32) as f32 - dw,
        104.0 * s,
        13.0 * s,
        MUTED,
        false,
        None,
    );
    draw_card(
        canvas,
        l.preview_area,
        (12.0 * s) as i32,
        rgb(0x22283a),
        rgb(0x0b0d14),
        1,
    );
    let pw = view.preview.width as i32;
    let ph = view.preview.height as i32;
    let px = l.preview_area.x + (l.preview_area.w - pw) / 2;
    let py = l.preview_area.y + (l.preview_area.h - ph) / 2;
    canvas.blit_image(&view.preview, px, py);

    // Right: labels and fields.
    draw_label(
        canvas,
        fonts,
        "Проект",
        l.project_input.x,
        l.project_input.y - (8.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Папка",
        l.folder_input.x,
        l.folder_input.y - (8.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Промпт",
        l.prompt_input.x,
        l.prompt_input.y - (8.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Агент",
        l.agent_input.x,
        l.agent_input.y - (8.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Шаблон запуска",
        l.template_input.x,
        l.template_input.y - (8.0 * s) as i32,
        14.0 * s,
        MUTED,
    );

    for f in field_order() {
        draw_field(canvas, view, state, f);
    }
    draw_widget_button(canvas, view, state, Widget::ProjectBtn);
    draw_widget_button(canvas, view, state, Widget::FolderBtn);

    // Template placeholders hint.
    for (i, line) in [
        "Плейсхолдеры: $folder $project $title $prompt $problem_title $branch_name $image",
        "JSON (внутри '...'): $folder_json $project_json $title_json $prompt_json $problem_title_json $branch_name_json $image_json",
        "Обычные — shell-экранированы; JSON — без внешних кавычек, внутри одинарных кавычек shell.",
    ]
    .iter()
    .enumerate()
    {
        fonts.draw_text(
            canvas,
            line,
            l.template_hint.x as f32,
            l.template_hint.y as f32 + (14.0 + i as f32 * 19.0) * s,
            12.5 * s,
            MUTED,
            false,
            Some(l.template_hint),
        );
    }

    // Status / error area: three lines (with descenders), clipped with ellipsis.
    if let Some((msg, is_error)) = &state.message {
        let lines = status_lines(fonts, msg, 14.5 * s, l.status_rect.w as f32, 3);
        let color = if *is_error { ERROR } else { INFO };
        for (i, text) in lines.iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            fonts.draw_text(
                canvas,
                text,
                l.status_rect.x as f32,
                l.status_rect.y as f32 + (17.0 + i as f32 * 20.0) * s,
                14.5 * s,
                color,
                false,
                Some(l.status_rect),
            );
        }
    }

    // Buttons.
    draw_widget_button(canvas, view, state, Widget::CancelBtn);
    draw_widget_button(canvas, view, state, Widget::StartBtn);

    // Popups: translucent full-window scrim first so background fields do
    // not compete with the modal panel/list.
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    if let Some(dp) = &state.dir_picker {
        canvas.fill_rect(full, [5, 6, 10, 185]);
        draw_dir_picker(canvas, view, state, dp);
    } else if let Some(dd) = &state.dropdown {
        canvas.fill_rect(full, [5, 6, 10, 90]);
        draw_dropdown(canvas, view, state, dd, config);
    }
}

fn dropdown_geometry(layout: &Layout, config: &Config) -> (Rect, i32, usize) {
    let s = layout.scale;
    let row_h = (34.0 * s) as i32;
    let max_visible = 7usize;
    let count = config.projects.len();
    let visible = count.min(max_visible);
    let pad = (6.0 * s) as i32;
    let x = layout.project_input.x;
    let right = layout.project_btn.x + layout.project_btn.w;
    let w = right - x;
    let y = layout.project_input.y + layout.project_input.h + (6.0 * s) as i32;
    let h = if count == 0 {
        (40.0 * s) as i32
    } else {
        visible as i32 * row_h + pad * 2
    };
    (Rect::new(x, y, w, h), row_h, visible.max(1))
}

fn scrollbar(
    canvas: &mut Canvas,
    track: Rect,
    total: usize,
    visible: usize,
    scroll: usize,
    scale: f32,
) {
    if total <= visible || total == 0 {
        return;
    }
    let s = scale;
    let w = (4.0 * s) as i32;
    let x = track.x + track.w - w;
    canvas.fill_rounded_rect(
        Rect::new(x, track.y, w, track.h),
        (2.0 * s) as i32,
        rgb(0x22283a),
    );
    let thumb_h = ((track.h as f32) * visible as f32 / total as f32).max(18.0 * s) as i32;
    let max_scroll = total.saturating_sub(visible);
    let travel = (track.h - thumb_h).max(1);
    let ty = track.y
        + if max_scroll > 0 {
            (travel as f32 * scroll as f32 / max_scroll as f32).round() as i32
        } else {
            0
        };
    canvas.fill_rounded_rect(
        Rect::new(x, ty, w, thumb_h),
        (2.0 * s) as i32,
        rgb(0x4a5373),
    );
}

fn draw_dropdown(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    dd: &Dropdown,
    config: &Config,
) {
    let s = view.scale;
    let fonts = view.fonts;
    let (rect, row_h, visible) = dropdown_geometry(&view.layout, config);
    draw_card(
        canvas,
        rect,
        (10.0 * s) as i32,
        rgb(0x3a4360),
        rgb(0x1b1f2c),
        1,
    );
    if config.projects.is_empty() {
        draw_centered(
            canvas,
            fonts,
            rect,
            "Нет сохранённых проектов",
            14.0 * s,
            MUTED,
            false,
        );
        return;
    }
    let pad = (6.0 * s) as i32;
    let list = rect.inset(pad);
    let max_scroll = config.projects.len().saturating_sub(visible);
    let scroll = dd.scroll.min(max_scroll);
    for vis_i in 0..visible {
        let idx = scroll + vis_i;
        let Some(project) = config.projects.get(idx) else {
            break;
        };
        let name = &project.name;
        let folder = &project.folder;
        let row = Rect::new(
            list.x,
            list.y + vis_i as i32 * row_h,
            list.w - (8.0 * s) as i32,
            row_h,
        );
        if state.hover == Hover::DropdownRow(idx) {
            canvas.fill_rounded_rect(row, (6.0 * s) as i32, ROW_HOVER);
        }
        let baseline = row.y as f32 + row.h as f32 / 2.0 + 15.0 * s * 0.36;
        let name_w = (fonts.measure(name, 15.0 * s, false) + 24.0 * s).min(row.w as f32 * 0.45);
        fonts.draw_text(
            canvas,
            name,
            (row.x + (10.0 * s) as i32) as f32,
            baseline,
            15.0 * s,
            TEXT,
            false,
            Some(Rect::new(row.x, row.y, name_w as i32, row.h)),
        );
        let folder_x = row.x + name_w as i32 + (8.0 * s) as i32;
        fonts.draw_text(
            canvas,
            folder,
            folder_x as f32,
            baseline,
            13.0 * s,
            MUTED,
            false,
            Some(Rect::new(folder_x, row.y, row.x + row.w - folder_x, row.h)),
        );
    }
    if config.projects.len() > visible {
        scrollbar(
            canvas,
            Rect::new(
                list.x + list.w - (8.0 * s) as i32,
                list.y,
                (8.0 * s) as i32,
                list.h,
            ),
            config.projects.len(),
            visible,
            scroll,
            s,
        );
    }
}

fn dir_visible_rows(layout: &Layout) -> usize {
    let row_h = (38.0 * layout.scale) as i32;
    ((layout.dir_list.h - (8.0 * layout.scale) as i32) / row_h).max(1) as usize
}

fn dir_row_at(
    inner: Rect,
    row_h: i32,
    visible: usize,
    scroll: usize,
    total: usize,
    mx: i32,
    my: i32,
) -> Option<usize> {
    if row_h <= 0
        || visible == 0
        || mx < inner.x
        || mx >= inner.x + inner.w
        || my < inner.y
        || my >= inner.y + inner.h
    {
        return None;
    }
    let rel = (my - inner.y) / row_h;
    if rel < 0 || rel as usize >= visible {
        return None;
    }
    let idx = scroll + rel as usize;
    if idx < total {
        Some(idx)
    } else {
        None
    }
}

fn draw_dir_picker(canvas: &mut Canvas, view: &View, state: &FormState, dp: &DirPicker) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    // Slight dim over the whole form (cheap solid translucent rects on the
    // cards are skipped; panel draws with a border/shadow instead).
    draw_card(
        canvas,
        l.dir_panel,
        (16.0 * s) as i32,
        rgb(0x3a4360),
        CARD,
        1,
    );
    draw_label(
        canvas,
        fonts,
        "Выберите папку",
        l.dir_panel.x + (24.0 * s) as i32,
        l.dir_panel.y + (42.0 * s) as i32,
        18.0 * s,
        TEXT,
    );
    fonts.draw_text(
        canvas,
        &dp.current.display().to_string(),
        (l.dir_panel.x + (24.0 * s) as i32) as f32,
        l.dir_panel.y as f32 + 70.0 * s,
        13.0 * s,
        MUTED,
        false,
        Some(Rect::new(
            l.dir_panel.x + (24.0 * s) as i32,
            l.dir_panel.y + (50.0 * s) as i32,
            l.dir_panel.w - (48.0 * s) as i32,
            (30.0 * s) as i32,
        )),
    );
    draw_card(
        canvas,
        l.dir_list,
        (10.0 * s) as i32,
        FIELD_BORDER,
        FIELD,
        1,
    );
    let row_h = (38.0 * s) as i32;
    let visible = dir_visible_rows(l);
    let max_scroll = dp.rows.len().saturating_sub(visible);
    let scroll = dp.scroll.min(max_scroll);
    let inner = l.dir_list.inset((6.0 * s) as i32);
    if let Some(err) = &dp.error {
        fonts.draw_text(
            canvas,
            err,
            inner.x as f32 + 10.0 * s,
            inner.y as f32 + 24.0 * s,
            14.0 * s,
            ERROR,
            false,
            Some(inner),
        );
    }
    for vis_i in 0..visible {
        let idx = scroll + vis_i;
        let Some(row_data) = dp.rows.get(idx) else {
            break;
        };
        let row = Rect::new(
            inner.x,
            inner.y + vis_i as i32 * row_h,
            inner.w - (10.0 * s) as i32,
            row_h,
        );
        if state.hover == Hover::DirRow(idx) {
            canvas.fill_rounded_rect(row, (6.0 * s) as i32, ROW_HOVER);
        }
        let is_parent = row_data.name == "..";
        let baseline = row.y as f32 + row.h as f32 / 2.0 + 15.0 * s * 0.36;
        let label = if is_parent {
            "..  (наверх)".to_string()
        } else {
            row_data.name.clone()
        };
        fonts.draw_text(
            canvas,
            &label,
            (row.x + (12.0 * s) as i32) as f32,
            baseline,
            15.0 * s,
            if is_parent { MUTED } else { TEXT },
            false,
            Some(row),
        );
    }
    if !dp.rows.is_empty() {
        scrollbar(
            canvas,
            Rect::new(
                inner.x + inner.w - (10.0 * s) as i32,
                inner.y,
                (10.0 * s) as i32,
                inner.h,
            ),
            dp.rows.len(),
            visible,
            scroll,
            s,
        );
    }
    draw_button(
        canvas,
        fonts,
        l.dir_cancel_btn,
        "Отмена",
        state.hover == Hover::DirCancel,
        false,
        s,
    );
    draw_button(
        canvas,
        fonts,
        l.dir_select_btn,
        "Выбрать папку",
        state.hover == Hover::DirSelect,
        true,
        s,
    );
}

// ---------- Event helpers ----------

fn redraw(
    x11: &X11,
    res: &WindowRes,
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
) -> Result<(), String> {
    draw_form(canvas, view, state, config);
    // Upload into the hidden backing pixmap, then atomically present it.
    x11.blit_canvas(res, canvas, 0, 0)?;
    x11.present_full(res);
    Ok(())
}

fn redraw_region(
    x11: &X11,
    res: &WindowRes,
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    region: Rect,
) -> Result<(), String> {
    let clipped = Rect::new(region.x, region.y, region.w, region.h);
    let x0 = clipped.x.max(0);
    let y0 = clipped.y.max(0);
    let x1 = (clipped.x + clipped.w).min(canvas.width as i32);
    let y1 = (clipped.y + clipped.h).min(canvas.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let region = Rect::new(x0, y0, x1 - x0, y1 - y0);
    draw_region(canvas, view, state, region);
    x11.blit_canvas_to_back(res, canvas, region)?;
    x11.copy_back_to_window(res, region);
    x11.flush();
    Ok(())
}

#[derive(Default)]
struct RedrawSpec {
    full: bool,
    rect: Option<Rect>,
}

impl RedrawSpec {
    fn full(&mut self) {
        self.full = true;
        self.rect = None;
    }

    fn region(&mut self, rect: Rect) {
        if self.full || rect.w <= 0 || rect.h <= 0 {
            return;
        }
        self.rect = Some(match self.rect {
            Some(existing) => existing.union(rect),
            None => rect,
        });
    }
}

fn prompt_metrics(view: &View) -> (Rect, f32, f32, usize) {
    let s = view.scale;
    let font_size = 16.0 * s;
    let line_h = font_size * 1.36;
    let pad = (14.0 * s) as i32;
    let inner = Rect::new(
        view.layout.prompt_input.x + pad,
        view.layout.prompt_input.y + (8.0 * s) as i32,
        view.layout.prompt_input.w - pad * 2,
        view.layout.prompt_input.h - (16.0 * s) as i32,
    );
    let visible = ((inner.h as f32 / line_h).floor() as usize).max(1);
    (inner, font_size, line_h, visible)
}

fn single_line_cursor_at(
    edit: &TextEdit,
    rect: Rect,
    click_x: i32,
    scroll: f32,
    fonts: &Fonts,
    scale: f32,
) -> usize {
    let pad = (14.0 * scale) as i32;
    let font_size = 16.0 * scale;
    let rel = click_x as f32 - (rect.x + pad) as f32 + scroll;
    let advance = |ch: char| fonts.char_advance(ch, font_size, false);
    nearest_boundary_advances(&edit.text, rel, &advance)
}

#[allow(clippy::too_many_arguments)]
fn prompt_cursor_at_lines(
    text: &str,
    lines: &[WrapLine],
    inner: Rect,
    line_h: f32,
    visible: usize,
    click_x: i32,
    click_y: i32,
    scroll: usize,
    advance: &impl Fn(char) -> f32,
) -> usize {
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    let rel_y = (click_y - inner.y).max(0) as f32;
    let line_idx = (scroll + (rel_y / line_h).floor() as usize).min(lines.len().saturating_sub(1));
    let line = lines[line_idx];
    let rel_x = (click_x - inner.x) as f32;
    let local = nearest_boundary_advances(&text[line.start..line.end], rel_x, advance);
    line.start + local
}

fn prompt_cursor_at(text: &str, view: &View, click_x: i32, click_y: i32, scroll: usize) -> usize {
    let (inner, font_size, line_h, visible) = prompt_metrics(view);
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    view.with_prompt_lines(text, font_size, inner.w.max(1) as f32, |lines| {
        prompt_cursor_at_lines(
            text, lines, inner, line_h, visible, click_x, click_y, scroll, &advance,
        )
    })
}

fn cursor_at_point(state: &FormState, view: &View, f: Field, mx: i32, my: i32) -> usize {
    match f {
        Field::Prompt => prompt_cursor_at(state.prompt.text(), view, mx, my, state.prompt_scroll),
        _ => {
            let rect = field_rect(&view.layout, f);
            let s = view.scale;
            let pad = (14.0 * s) as i32;
            let inner_w = (rect.w - pad * 2).max(1) as f32;
            let font_size = 16.0 * s;
            let edit = state.field(f);
            let scroll = if state.focus == Some(f) {
                single_line_scroll(edit, inner_w, view.fonts, font_size)
            } else {
                0.0
            };
            single_line_cursor_at(edit, rect, mx, scroll, view.fonts, s)
        }
    }
}

fn update_prompt_drag(state: &mut FormState, view: &View, mx: i32, my: i32) {
    let (inner, font_size, line_h, visible) = prompt_metrics(view);
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    let (scroll, idx) = view.with_prompt_lines(
        state.prompt.text(),
        font_size,
        inner.w.max(1) as f32,
        |lines| {
            let max_scroll = lines.len().saturating_sub(visible);
            let mut scroll = state.prompt_scroll.min(max_scroll);
            if my < inner.y {
                scroll = scroll.saturating_sub(1);
            } else if my >= inner.y + inner.h && scroll < max_scroll {
                scroll += 1;
            }
            let clamped_y = my.clamp(inner.y, (inner.y + inner.h - 1).max(inner.y));
            let idx = prompt_cursor_at_lines(
                state.prompt.text(),
                lines,
                inner,
                line_h,
                visible,
                mx,
                clamped_y,
                scroll,
                &advance,
            );
            (scroll, idx)
        },
    );
    state.prompt_scroll = scroll;
    state.prompt.set_cursor(idx, true);
    state.vertical_goal = None;
}

fn move_prompt_vertical(
    state: &mut FormState,
    view: &View,
    dir: i32,
    steps: usize,
    extend: bool,
) -> bool {
    let (inner, font_size, _line_h, _visible) = prompt_metrics(view);
    let cursor = state.prompt.cursor;
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    let mut goal = state.vertical_goal;
    let target = view.with_prompt_lines(
        state.prompt.text(),
        font_size,
        inner.w.max(1) as f32,
        |lines| {
            if lines.is_empty() {
                return None;
            }
            let idx = wrap_line_index(lines, cursor);
            let cur = lines[idx];
            let x = match goal {
                Some(x) => x,
                None => {
                    let local = cursor.clamp(cur.start, cur.end);
                    let x = advance_width(&state.prompt.text[cur.start..local], &advance);
                    goal = Some(x);
                    x
                }
            };
            let delta = dir * steps.max(1) as i32;
            let target = (idx as i32 + delta).clamp(0, lines.len() as i32 - 1) as usize;
            if target == idx {
                return None;
            }
            let tl = lines[target];
            let local =
                nearest_boundary_advances(&state.prompt.text[tl.start..tl.end], x, &advance);
            Some(tl.start + local)
        },
    );
    state.vertical_goal = goal;
    if let Some(new_cursor) = target {
        state.prompt.set_cursor(new_cursor, extend);
        true
    } else {
        false
    }
}

fn drag_field_to(state: &mut FormState, view: &View, df: Field, mx: i32, my: i32) -> bool {
    if df == Field::Prompt {
        let old_cursor = state.prompt.cursor;
        let old_anchor = state.prompt.anchor;
        let old_scroll = state.prompt_scroll;
        update_prompt_drag(state, view, mx, my);
        state.prompt.cursor != old_cursor
            || state.prompt.anchor != old_anchor
            || state.prompt_scroll != old_scroll
    } else {
        let old_cursor = state.field(df).cursor;
        let old_anchor = state.field(df).anchor;
        let idx = cursor_at_point(state, view, df, mx, my);
        state.field_mut(df).set_cursor(idx, true);
        state.vertical_goal = None;
        state.field(df).cursor != old_cursor || state.field(df).anchor != old_anchor
    }
}

fn hover_widget_rect(layout: &Layout, hover: Hover) -> Option<Rect> {
    match hover {
        Hover::Widget(w) => widget_rect(layout, w),
        _ => None,
    }
}

fn handle_field_press(state: &mut FormState, view: &View, f: Field, mx: i32, my: i32, shift: bool) {
    let now = Instant::now();
    let was_focused = state.focus == Some(f);
    let click_idx = cursor_at_point(state, view, f, mx, my);
    let is_double = !shift
        && state
            .last_click
            .map(|(t, lf, lx, ly)| {
                lf == f
                    && now.duration_since(t) <= Duration::from_millis(400)
                    && (mx - lx).abs() <= 6
                    && (my - ly).abs() <= 6
            })
            .unwrap_or(false);
    state.focus = Some(f);
    state.vertical_goal = None;
    if is_double {
        state.field_mut(f).select_word_at(click_idx);
        state.last_click = None;
    } else {
        let extend = shift && was_focused;
        state.field_mut(f).set_cursor(click_idx, extend);
        state.last_click = Some((now, f, mx, my));
    }
    state.dragging = Some(f);
    if f == Field::Prompt {
        ensure_prompt_cursor_visible(state, view);
    }
}

fn apply_folder_selection(state: &mut FormState, folder: PathBuf) {
    let path_str = folder.display().to_string();
    state.folder.set_text(path_str);
    let derived = basename_of(&folder);
    if state.project.text().trim().is_empty() || state.auto_project {
        state.project.set_text(derived);
        state.auto_project = true;
    }
}

enum StartResult {
    Launched,
    Stay,
}

#[allow(clippy::too_many_arguments)]
fn attempt_start(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    x11: &X11,
    res: &WindowRes,
    canvas: &mut Canvas,
    view: &View,
    cropped: &RgbaImage,
) -> Result<StartResult, String> {
    state.clear_message();
    let folder = expand_folder(state.folder.text());
    if folder.is_empty() {
        state.set_message_error("Укажите папку проекта.");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }
    let folder_path = PathBuf::from(&folder);
    match fs::metadata(&folder_path) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => {
            state.set_message_error(format!("Это не папка: {folder}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
        Err(_) => {
            state.set_message_error(format!("Папка не найдена: {folder}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    }

    let mut project = state.project.text().trim().to_string();
    if project.is_empty() {
        project = basename_of(&folder_path);
        state.project.set_text(project.clone());
        state.auto_project = true;
    }
    if let Err(e) = validate_project_name(&project) {
        state.set_message_error(format!("Некорректное имя проекта: {e}"));
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }
    let mut template = state.template.text().trim().to_string();
    if template.is_empty() {
        template = state.agent.text().trim().to_string();
    }
    if template.is_empty() {
        state.set_message_error("Укажите команду профиля агента.");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }
    let image_path = match save_shot(cropped) {
        Ok(p) => p,
        Err(e) => {
            state.set_message_error(format!("Не удалось сохранить скриншот: {e}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    };
    let image_str = image_path.display().to_string();

    let prompt = render_prompt(state.prompt.text(), &image_str);
    let project_title = config
        .get_project(&project)
        .map(|p| p.title.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| project.clone());
    let ctx = LaunchContext {
        project: project.clone(),
        folder: folder.clone(),
        title: project_title.clone(),
        prompt,
        problem_title: String::new(),
        branch_name: String::new(),
        image: image_str,
    };
    if let Err(e) = expand_template(&template, &ctx) {
        state.set_message_error(e);
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }

    let agent_name = config
        .selected_agent()
        .map(|a| a.name.clone())
        .unwrap_or_default();
    if !agent_name.is_empty() {
        config.upsert_agent(&agent_name, &template);
        config.set_last_agent(&agent_name);
    }
    config.upsert_project(&project, &folder, &project_title);
    config.set_last_project(&project);
    if let Err(e) = config.save(cfg_path) {
        eprintln!("warning: failed to save config {}: {e}", cfg_path.display());
    }

    match launch(&ctx, &template) {
        Ok(_child) => Ok(StartResult::Launched),
        Err(e) => {
            state.set_message_error(format!("Не удалось запустить: {e}"));
            redraw(x11, res, canvas, view, state, config)?;
            Ok(StartResult::Stay)
        }
    }
}

pub enum FormOutcome {
    Launched,
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
pub fn run_form(
    x11: &X11,
    fonts: &Fonts,
    cropped: RgbaImage,
    cfg_path: &Path,
    cursors: &Cursors,
    backdrop: Option<WindowRes>,
) -> Result<FormOutcome, String> {
    let mut scale = x11.scale();
    // Ensure the logical 1600x900 window always fits on screen.
    let max_scale = (x11.width as f32 / 1600.0).min(x11.height as f32 / 900.0);
    if max_scale > 0.0 && scale > max_scale {
        scale = max_scale;
    }
    let win_w = (1600.0 * scale).round() as u16;
    let win_h = (900.0 * scale).round() as u16;
    let wx = ((x11.width as i32 - win_w as i32) / 2).max(0) as i16;
    let wy = ((x11.height as i32 - win_h as i32) / 2).max(0) as i16;

    let res = x11.create_window(
        wx,
        wy,
        win_w,
        win_h,
        EventMask::EXPOSURE
            | EventMask::KEY_PRESS
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::FOCUS_CHANGE,
        cursors.arrow,
        false,
        "send-to-claude",
    )?;
    let keymap = x11.keymap()?;
    let layout = Layout::new(win_w as i32, win_h as i32, scale);

    // Scale preview with bilinear filtering to fit the left card.
    let area = layout.preview_area;
    let max_w = (area.w - (24.0 * scale) as i32).max(1) as u32;
    let max_h = (area.h - (24.0 * scale) as i32).max(1) as u32;
    let preview = if cropped.width == 0 || cropped.height == 0 {
        RgbaImage::new(1, 1)
    } else {
        let cw = cropped.width as f32;
        let ch = cropped.height as f32;
        let ratio = (max_w as f32 / cw).min(max_h as f32 / ch);
        let pw = ((cw * ratio).round() as u32).clamp(1, max_w);
        let ph = ((ch * ratio).round() as u32).clamp(1, max_h);
        scale_bilinear(&cropped, pw, ph)
    };
    let view = View {
        fonts,
        layout,
        preview,
        dims_text: format!("{} × {} px", cropped.width, cropped.height),
        scale,
        prompt_cache: RefCell::new(PromptCache::new()),
    };

    let mut config = Config::load(cfg_path);
    let initial_project = config.selected_project().cloned();
    let initial_agent_command = config
        .selected_agent()
        .map(|a| a.command.clone())
        .unwrap_or_default();
    let mut state = FormState {
        project: TextEdit::new(
            initial_project
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_default(),
        ),
        folder: TextEdit::new(
            initial_project
                .as_ref()
                .map(|p| p.folder.clone())
                .unwrap_or_default(),
        ),
        prompt: TextEdit::new(""),
        agent: TextEdit::new(initial_agent_command.clone()),
        template: TextEdit::new(initial_agent_command),
        auto_project: initial_project.is_none(),
        focus: Some(Field::Prompt),
        hover: Hover::None,
        message: None,
        prompt_scroll: 0,
        dropdown: None,
        dir_picker: None,
        vertical_goal: None,
        dragging: None,
        last_click: None,
    };
    ensure_prompt_cursor_visible(&mut state, &view);

    let mut canvas = Canvas::new(win_w as u32, win_h as u32, BG);
    // Draw the complete first frame into the hidden backing pixmap before the
    // window is mapped, then keep the selection overlay behind it until the
    // form is on screen and focused.
    draw_form(&mut canvas, &view, &state, &config);
    x11.blit_canvas(&res, &canvas, 0, 0)?;
    x11.present_and_focus(&res);
    let debug_keys = env::var_os("S2C_DEBUG_KEYS").is_some();
    let debug_timing = env::var_os("S2C_DEBUG_TIMING").is_some();

    let mut pending: VecDeque<Event> = VecDeque::new();
    if let Some(bd) = backdrop {
        // Wait until the WM has actually mapped the form so removing the
        // fullscreen backdrop cannot reveal the desktop for a frame.
        let deadline = Instant::now() + Duration::from_millis(750);
        let mut mapped = false;
        while !mapped && Instant::now() < deadline {
            match x11.conn.poll_for_event() {
                Ok(Some(Event::MapNotify(e))) if e.window == res.win => {
                    mapped = true;
                }
                Ok(Some(other)) => pending.push_back(other),
                Ok(None) => thread::sleep(Duration::from_millis(2)),
                Err(_) => break,
            }
        }
        x11.present_full(&res);
        if mapped {
            x11.focus(res.win);
        }
        x11.destroy_window(bd);
        if mapped {
            x11.focus(res.win);
        }
    }

    let mut current_cursor = cursors.arrow;
    let mut drag_press_pos: Option<(i32, i32)> = None;
    let mut drag_moved = false;
    let outcome = 'main: loop {
        let first = if let Some(e) = pending.pop_front() {
            e
        } else {
            match x11.conn.wait_for_event() {
                Ok(e) => e,
                Err(e) => {
                    x11.destroy_window(res);
                    return Err(format!("X11 event error: {e}"));
                }
            }
        };
        let mut batch = vec![first];
        while let Some(e) = pending.pop_front() {
            batch.push(e);
        }
        while let Ok(Some(e)) = x11.conn.poll_for_event() {
            batch.push(e);
        }
        // Collapse consecutive pointer-motion events to the latest position,
        // preserving order of all button/key events.
        let events = coalesce_consecutive(batch, |ev| matches!(ev, Event::MotionNotify(_)));
        let batch_len = events.len();
        let mut redraw_spec = RedrawSpec::default();
        let mut start_requested = false;

        for ev in events {
            match ev {
                Event::SelectionRequest(e) => {
                    x11.respond_selection_request(&e);
                }
                Event::SelectionClear(e) => {
                    x11.handle_selection_clear(&e);
                }
                Event::Expose(e) if e.window == res.win => {
                    x11.present_full(&res);
                }
                Event::MapNotify(e) if e.window == res.win => {
                    x11.focus(res.win);
                }
                Event::ClientMessage(e)
                    if e.window == res.win
                        && e.type_ == x11.atom_wm_protocols
                        && e.data.as_data32()[0] == x11.atom_wm_delete =>
                {
                    break 'main FormOutcome::Cancelled;
                }
                Event::KeyPress(KeyPressEvent {
                    detail,
                    state: km_state,
                    ..
                }) => {
                    let xkb = x11.key_state();
                    let st = KeyState {
                        shift: xkb.shift || (u16::from(km_state) & 1) != 0,
                        caps: xkb.caps || (u16::from(km_state) & 2) != 0,
                        ctrl: xkb.ctrl || (u16::from(km_state) & 4) != 0,
                        group: xkb.group,
                        alt: xkb.alt || (u16::from(km_state) & 8) != 0,
                        super_key: xkb.super_key || (u16::from(km_state) & 64) != 0,
                    };
                    let shift = st.shift;
                    let ctrl = st.ctrl;
                    let keysym = keymap.keysym_with(detail, st);
                    if debug_keys {
                        eprintln!(
                        "S2C_DEBUG_KEYS form keycode={} state={:#x} shift={} caps={} ctrl={} alt={} super={} group={} keysym={:#x} char={:?}",
                        detail,
                        u16::from(km_state),
                        st.shift,
                        st.caps,
                        st.ctrl,
                        st.alt,
                        st.super_key,
                        st.group,
                        keysym,
                        keysym_to_char(keysym)
                    );
                    }
                    let multiline = state.focus == Some(Field::Prompt);
                    let action = key_action(keysym, ctrl, shift, st.alt, st.super_key, multiline);
                    let popup_open = state.dir_picker.is_some() || state.dropdown.is_some();
                    if popup_open {
                        // Modal popup/list: only Esc closes and Ctrl+Enter starts;
                        // all other keys must not edit the fields behind it.
                        match action {
                            KeyAction::Escape => {
                                if state.dir_picker.is_some() {
                                    state.dir_picker = None;
                                } else {
                                    state.dropdown = None;
                                }
                                state.hover = Hover::None;
                                redraw_spec.full();
                            }
                            KeyAction::Start => {
                                start_requested = true;
                            }
                            _ => {}
                        }
                    } else {
                        if !matches!(
                            action,
                            KeyAction::MoveUp { .. }
                                | KeyAction::MoveDown { .. }
                                | KeyAction::PageUp { .. }
                                | KeyAction::PageDown { .. }
                        ) {
                            state.vertical_goal = None;
                        }
                        match action {
                            KeyAction::None => {}
                            KeyAction::Escape => {
                                break 'main FormOutcome::Cancelled;
                            }
                            KeyAction::Start => {
                                start_requested = true;
                            }
                            KeyAction::NextField => {
                                let old = state.focus;
                                state.focus = Some(cycle_focus(state.focus, true));
                                if let Some(f) = old {
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                                if let Some(f) = state.focus {
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                                if state.focus == Some(Field::Prompt) {
                                    ensure_prompt_cursor_visible(&mut state, &view);
                                }
                            }
                            KeyAction::PrevField => {
                                let old = state.focus;
                                state.focus = Some(cycle_focus(state.focus, false));
                                if let Some(f) = old {
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                                if let Some(f) = state.focus {
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                                if state.focus == Some(Field::Prompt) {
                                    ensure_prompt_cursor_visible(&mut state, &view);
                                }
                            }
                            KeyAction::Newline => {
                                if let Some(f) = state.focus {
                                    if f == Field::Prompt && state.prompt.insert_char('\n') {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                        redraw_spec.region(field_rect(&view.layout, f));
                                    }
                                }
                            }
                            KeyAction::Insert(ch) => {
                                if let Some(f) = state.focus {
                                    let changed = state.field_mut(f).insert_char(ch);
                                    if changed {
                                        if f == Field::Project {
                                            state.auto_project = false;
                                        }
                                        if f == Field::Prompt {
                                            ensure_prompt_cursor_visible(&mut state, &view);
                                        }
                                        redraw_spec.region(field_rect(&view.layout, f));
                                    }
                                }
                            }
                            KeyAction::Backspace
                            | KeyAction::Delete
                            | KeyAction::DeleteWordBackward
                            | KeyAction::DeleteWordForward => {
                                if let Some(f) = state.focus {
                                    let changed = match action {
                                        KeyAction::Backspace => state.field_mut(f).backspace(),
                                        KeyAction::Delete => state.field_mut(f).delete_forward(),
                                        KeyAction::DeleteWordBackward => {
                                            state.field_mut(f).delete_word_backward()
                                        }
                                        KeyAction::DeleteWordForward => {
                                            state.field_mut(f).delete_word_forward()
                                        }
                                        _ => false,
                                    };
                                    if changed {
                                        if f == Field::Project {
                                            state.auto_project = false;
                                        }
                                        if f == Field::Prompt {
                                            ensure_prompt_cursor_visible(&mut state, &view);
                                        }
                                        redraw_spec.region(field_rect(&view.layout, f));
                                    }
                                }
                            }
                            KeyAction::MoveLeft { extend } => {
                                if let Some(f) = state.focus {
                                    state.field_mut(f).move_left_ext(extend);
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::MoveRight { extend } => {
                                if let Some(f) = state.focus {
                                    state.field_mut(f).move_right_ext(extend);
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::WordLeft { extend } => {
                                if let Some(f) = state.focus {
                                    state.field_mut(f).move_word_left_ext(extend);
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::WordRight { extend } => {
                                if let Some(f) = state.focus {
                                    state.field_mut(f).move_word_right_ext(extend);
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::Home { extend, buffer } => {
                                if let Some(f) = state.focus {
                                    if buffer {
                                        state.field_mut(f).move_buffer_start_ext(extend);
                                    } else {
                                        state.field_mut(f).move_home_ext(extend);
                                    }
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::End { extend, buffer } => {
                                if let Some(f) = state.focus {
                                    if buffer {
                                        state.field_mut(f).move_buffer_end_ext(extend);
                                    } else {
                                        state.field_mut(f).move_end_ext(extend);
                                    }
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::MoveUp { extend } | KeyAction::MoveDown { extend } => {
                                if state.focus == Some(Field::Prompt) {
                                    let dir = if matches!(action, KeyAction::MoveUp { .. }) {
                                        -1
                                    } else {
                                        1
                                    };
                                    if move_prompt_vertical(&mut state, &view, dir, 1, extend) {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                        redraw_spec.region(field_rect(&view.layout, Field::Prompt));
                                    }
                                }
                            }
                            KeyAction::PageUp { extend } | KeyAction::PageDown { extend } => {
                                if state.focus == Some(Field::Prompt) {
                                    let steps = prompt_metrics(&view).3;
                                    let dir = if matches!(action, KeyAction::PageUp { .. }) {
                                        -1
                                    } else {
                                        1
                                    };
                                    if move_prompt_vertical(&mut state, &view, dir, steps, extend) {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                        redraw_spec.region(field_rect(&view.layout, Field::Prompt));
                                    }
                                }
                            }
                            KeyAction::SelectAll => {
                                if let Some(f) = state.focus {
                                    state.field_mut(f).select_all();
                                    if f == Field::Prompt {
                                        ensure_prompt_cursor_visible(&mut state, &view);
                                    }
                                    redraw_spec.region(field_rect(&view.layout, f));
                                }
                            }
                            KeyAction::Copy => {
                                if let Some(f) = state.focus {
                                    if let Some(text) =
                                        state.field(f).selection_text().map(str::to_string)
                                    {
                                        let _ = x11.set_clipboard(res.win, &text);
                                    }
                                }
                            }
                            KeyAction::Cut => {
                                if let Some(f) = state.focus {
                                    if let Some(text) =
                                        state.field(f).selection_text().map(str::to_string)
                                    {
                                        if x11.set_clipboard(res.win, &text).is_ok() {
                                            let changed = state.field_mut(f).delete_selection();
                                            if changed {
                                                if f == Field::Project {
                                                    state.auto_project = false;
                                                }
                                                if f == Field::Prompt {
                                                    ensure_prompt_cursor_visible(&mut state, &view);
                                                }
                                                redraw_spec.region(field_rect(&view.layout, f));
                                            }
                                        }
                                    }
                                }
                            }
                            KeyAction::Paste => {
                                if let Some(f) = state.focus {
                                    if let Some(text) = x11.request_clipboard(res.win, &mut pending)
                                    {
                                        let allow_newlines = f == Field::Prompt;
                                        let changed =
                                            state.field_mut(f).insert_text(&text, allow_newlines);
                                        if changed {
                                            if f == Field::Project {
                                                state.auto_project = false;
                                            }
                                            if f == Field::Prompt {
                                                ensure_prompt_cursor_visible(&mut state, &view);
                                            }
                                            redraw_spec.region(field_rect(&view.layout, f));
                                        }
                                    }
                                }
                            }
                            KeyAction::Undo => {
                                if let Some(f) = state.focus {
                                    let changed = state.field_mut(f).undo();
                                    if changed {
                                        if f == Field::Project {
                                            state.auto_project = false;
                                        }
                                        if f == Field::Prompt {
                                            ensure_prompt_cursor_visible(&mut state, &view);
                                        }
                                        redraw_spec.region(field_rect(&view.layout, f));
                                    }
                                }
                            }
                            KeyAction::Redo => {
                                if let Some(f) = state.focus {
                                    let changed = state.field_mut(f).redo();
                                    if changed {
                                        if f == Field::Project {
                                            state.auto_project = false;
                                        }
                                        if f == Field::Prompt {
                                            ensure_prompt_cursor_visible(&mut state, &view);
                                        }
                                        redraw_spec.region(field_rect(&view.layout, f));
                                    }
                                }
                            }
                        }
                    }
                }
                Event::ButtonPress(ButtonPressEvent {
                    detail,
                    event_x,
                    event_y,
                    state: btn_state,
                    ..
                }) => {
                    let shift_click = (u16::from(btn_state) & 1) != 0;
                    x11.focus(res.win);
                    let mx = event_x as i32;
                    let my = event_y as i32;
                    if detail == 1 {
                        state.dragging = None;
                        drag_press_pos = None;
                        drag_moved = false;
                    }
                    match detail {
                        4 | 5 => {
                            state.vertical_goal = None;
                            let down = detail == 5;
                            let delta = if down { 1i32 } else { -1i32 };
                            if let Some(dp) = state.dir_picker.as_mut() {
                                let visible = dir_visible_rows(&view.layout);
                                let max_scroll = dp.rows.len().saturating_sub(visible);
                                let n = (dp.scroll as i32 + delta * 2).clamp(0, max_scroll as i32)
                                    as usize;
                                if n != dp.scroll {
                                    dp.scroll = n;
                                    redraw_spec.full();
                                }
                            } else if let Some(dd) = state.dropdown.as_mut() {
                                let (_, _, visible) = dropdown_geometry(&view.layout, &config);
                                let max_scroll = config.projects.len().saturating_sub(visible);
                                let n =
                                    (dd.scroll as i32 + delta).clamp(0, max_scroll as i32) as usize;
                                if n != dd.scroll {
                                    dd.scroll = n;
                                    redraw_spec.full();
                                }
                            } else if view.layout.prompt_input.contains(mx as f32, my as f32) {
                                let (_inner, font_size, _line_h, visible) = prompt_metrics(&view);
                                let inner_w = (view.layout.prompt_input.w
                                    - ((14.0 * view.scale) as i32) * 2)
                                    .max(1) as f32;
                                let total = view.with_prompt_lines(
                                    state.prompt.text(),
                                    font_size,
                                    inner_w,
                                    |lines| lines.len(),
                                );
                                let max_scroll = total.saturating_sub(visible);
                                let n = (state.prompt_scroll as i32 + delta * 3)
                                    .clamp(0, max_scroll as i32)
                                    as usize;
                                if n != state.prompt_scroll {
                                    state.prompt_scroll = n;
                                    redraw_spec.region(field_rect(&view.layout, Field::Prompt));
                                }
                            }
                        }
                        1 => {
                            if let Some(dp) = state.dir_picker.as_ref() {
                                let l = &view.layout;
                                if l.dir_select_btn.contains(mx as f32, my as f32) {
                                    let path = dp.current.clone();
                                    state.dir_picker = None;
                                    apply_folder_selection(&mut state, path);
                                    state.hover = Hover::None;
                                } else if l.dir_cancel_btn.contains(mx as f32, my as f32) {
                                    state.dir_picker = None;
                                    state.hover = Hover::None;
                                } else if l.dir_list.contains(mx as f32, my as f32) {
                                    let row_h = (38.0 * view.scale) as i32;
                                    let inner = l.dir_list.inset((6.0 * view.scale) as i32);
                                    let visible = dir_visible_rows(l);
                                    let max_scroll = dp.rows.len().saturating_sub(visible);
                                    let scroll = dp.scroll.min(max_scroll);
                                    if let Some(idx) = dir_row_at(
                                        inner,
                                        row_h,
                                        visible,
                                        scroll,
                                        dp.rows.len(),
                                        mx,
                                        my,
                                    ) {
                                        let path = dp.rows[idx].path.clone();
                                        if let Some(dpm) = state.dir_picker.as_mut() {
                                            dpm.navigate(path);
                                        }
                                        state.hover = Hover::None;
                                    }
                                } else if !l.dir_panel.contains(mx as f32, my as f32) {
                                    state.dir_picker = None;
                                    state.hover = Hover::None;
                                }
                                redraw_spec.full();
                            } else if let Some(dd) = state.dropdown.as_ref() {
                                let (rect, row_h, visible) =
                                    dropdown_geometry(&view.layout, &config);
                                let scroll =
                                    dd.scroll.min(config.projects.len().saturating_sub(visible));
                                if rect.contains(mx as f32, my as f32)
                                    && !config.projects.is_empty()
                                {
                                    let pad = (6.0 * view.scale) as i32;
                                    let list_y = rect.y + pad;
                                    let rel = (my - list_y) / row_h;
                                    if rel >= 0 && (rel as usize) < visible {
                                        let idx = scroll + rel as usize;
                                        if let Some(project) = config.projects.get(idx).cloned() {
                                            state.project.set_text(project.name);
                                            state.folder.set_text(project.folder);
                                            state.auto_project = false;
                                            state.focus = Some(Field::Project);
                                        }
                                    }
                                }
                                state.dropdown = None;
                                state.hover = Hover::None;
                                redraw_spec.full();
                            } else {
                                state.dragging = None;
                                match view.layout.hit(mx, my) {
                                    Some(w) if widget_field(w).is_some() => {
                                        if let Some(f) = widget_field(w) {
                                            let old_focus = state.focus;
                                            handle_field_press(
                                                &mut state,
                                                &view,
                                                f,
                                                mx,
                                                my,
                                                shift_click,
                                            );
                                            drag_press_pos = Some((mx, my));
                                            drag_moved = false;
                                            if let Some(old) = old_focus {
                                                redraw_spec.region(field_rect(&view.layout, old));
                                            }
                                            redraw_spec.region(field_rect(&view.layout, f));
                                        }
                                    }
                                    Some(Widget::ProjectBtn) => {
                                        state.last_click = None;
                                        state.dropdown = Some(Dropdown { scroll: 0 });
                                        state.hover = Hover::None;
                                        redraw_spec.full();
                                    }
                                    Some(Widget::FolderBtn) => {
                                        state.last_click = None;
                                        let start = {
                                            let f = expand_folder(state.folder.text());
                                            let p = PathBuf::from(&f);
                                            if !f.is_empty() && p.is_dir() {
                                                p
                                            } else {
                                                env::current_dir()
                                                    .unwrap_or_else(|_| PathBuf::from("/"))
                                            }
                                        };
                                        state.dir_picker = Some(DirPicker::open(start));
                                        state.hover = Hover::None;
                                        redraw_spec.full();
                                    }
                                    Some(Widget::CancelBtn) => {
                                        break 'main FormOutcome::Cancelled;
                                    }
                                    Some(Widget::StartBtn) => {
                                        state.last_click = None;
                                        start_requested = true;
                                    }
                                    None => {
                                        state.last_click = None;
                                        if let Some(old) = state.focus.take() {
                                            redraw_spec.region(field_rect(&view.layout, old));
                                        }
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Event::MotionNotify(MotionNotifyEvent {
                    event,
                    event_x,
                    event_y,
                    ..
                }) if event == res.win => {
                    let mx = event_x as i32;
                    let my = event_y as i32;
                    if let Some(df) = state.dragging {
                        drag_moved = true;
                        if drag_field_to(&mut state, &view, df, mx, my) {
                            redraw_spec.region(field_rect(&view.layout, df));
                        }
                    }
                    let new_hover = if let Some(dp) = state.dir_picker.as_ref() {
                        let l = &view.layout;
                        if l.dir_select_btn.contains(mx as f32, my as f32) {
                            Hover::DirSelect
                        } else if l.dir_cancel_btn.contains(mx as f32, my as f32) {
                            Hover::DirCancel
                        } else if l.dir_list.contains(mx as f32, my as f32) {
                            let row_h = (38.0 * view.scale) as i32;
                            let inner = l.dir_list.inset((6.0 * view.scale) as i32);
                            let visible = dir_visible_rows(l);
                            let scroll = dp.scroll.min(dp.rows.len().saturating_sub(visible));
                            match dir_row_at(inner, row_h, visible, scroll, dp.rows.len(), mx, my) {
                                Some(idx) => Hover::DirRow(idx),
                                None => Hover::None,
                            }
                        } else {
                            Hover::None
                        }
                    } else if let Some(dd) = state.dropdown.as_ref() {
                        let (rect, row_h, visible) = dropdown_geometry(&view.layout, &config);
                        if rect.contains(mx as f32, my as f32) && !config.projects.is_empty() {
                            let pad = (6.0 * view.scale) as i32;
                            let rel = (my - (rect.y + pad)) / row_h;
                            let scroll =
                                dd.scroll.min(config.projects.len().saturating_sub(visible));
                            if rel >= 0 && (rel as usize) < visible {
                                let idx = scroll + rel as usize;
                                if idx < config.projects.len() {
                                    Hover::DropdownRow(idx)
                                } else {
                                    Hover::None
                                }
                            } else {
                                Hover::None
                            }
                        } else {
                            Hover::None
                        }
                    } else {
                        match view.layout.hit(mx, my) {
                            Some(w) => Hover::Widget(w),
                            None => Hover::None,
                        }
                    };
                    if new_hover != state.hover {
                        let old_hover = state.hover;
                        state.hover = new_hover;
                        let popup_hover = matches!(
                            old_hover,
                            Hover::DropdownRow(_)
                                | Hover::DirRow(_)
                                | Hover::DirSelect
                                | Hover::DirCancel
                        ) || matches!(
                            new_hover,
                            Hover::DropdownRow(_)
                                | Hover::DirRow(_)
                                | Hover::DirSelect
                                | Hover::DirCancel
                        );
                        if popup_hover || state.dir_picker.is_some() || state.dropdown.is_some() {
                            redraw_spec.full();
                        } else {
                            if let Some(r) = hover_widget_rect(&view.layout, old_hover) {
                                redraw_spec.region(r);
                            }
                            if let Some(r) = hover_widget_rect(&view.layout, new_hover) {
                                redraw_spec.region(r);
                            }
                        }
                        // Cursor shape: ibeam over text inputs.
                        let want_ibeam = matches!(
                            state.hover,
                            Hover::Widget(w) if Layout::is_text_field(w)
                        );
                        let want_cursor = if want_ibeam {
                            cursors.ibeam
                        } else {
                            cursors.arrow
                        };
                        if want_cursor != current_cursor {
                            x11.set_cursor(res.win, want_cursor);
                            current_cursor = want_cursor;
                        }
                    }
                }
                Event::ButtonRelease(ButtonReleaseEvent {
                    detail,
                    event_x,
                    event_y,
                    ..
                }) => {
                    if detail == 1 {
                        if let Some(df) = state.dragging.take() {
                            let ex = event_x as i32;
                            let ey = event_y as i32;
                            let should_update = drag_moved
                                || drag_press_pos.is_some_and(|(px, py)| (px, py) != (ex, ey));
                            drag_moved = false;
                            drag_press_pos = None;
                            if should_update && drag_field_to(&mut state, &view, df, ex, ey) {
                                redraw_spec.region(field_rect(&view.layout, df));
                            }
                        }
                    }
                }
                Event::Error(e) => eprintln!("X11 error (form): {e:?}"),
                _ => {}
            }
        }

        if start_requested {
            match attempt_start(
                &mut state,
                &mut config,
                cfg_path,
                x11,
                &res,
                &mut canvas,
                &view,
                &cropped,
            )? {
                StartResult::Launched => break FormOutcome::Launched,
                StartResult::Stay => {}
            }
        }
        if redraw_spec.full
            || (redraw_spec.rect.is_some()
                && (state.dir_picker.is_some() || state.dropdown.is_some()))
        {
            let started = Instant::now();
            redraw(x11, &res, &mut canvas, &view, &state, &config)?;
            if debug_timing {
                eprintln!(
                    "S2C_DEBUG_TIMING form events={batch_len} mode=full elapsed_us={}",
                    started.elapsed().as_micros()
                );
            }
        } else if let Some(rect) = redraw_spec.rect {
            let started = Instant::now();
            redraw_region(x11, &res, &mut canvas, &view, &state, rect)?;
            if debug_timing {
                eprintln!(
                    "S2C_DEBUG_TIMING form events={batch_len} mode=region rect={},{},{}x{} elapsed_us={}",
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    started.elapsed().as_micros()
                );
            }
        } else if debug_timing {
            eprintln!("S2C_DEBUG_TIMING form events={batch_len} mode=none elapsed_us=0");
        }
    };

    x11.destroy_window(res);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_cycles_all_fields() {
        assert_eq!(cycle_focus(None, true), Field::Prompt);
        assert_eq!(cycle_focus(None, false), Field::Template);
        assert_eq!(cycle_focus(Some(Field::Prompt), true), Field::Agent);
        assert_eq!(cycle_focus(Some(Field::Template), true), Field::Project);
        assert_eq!(cycle_focus(Some(Field::Project), false), Field::Template);
        assert_eq!(cycle_focus(Some(Field::Folder), true), Field::Prompt);
        assert_eq!(cycle_focus(Some(Field::Prompt), false), Field::Folder);
    }

    #[test]
    fn layout_hit_testing() {
        let l = Layout::new(1600, 900, 1.0);
        assert_eq!(l.hit(600, 120), Some(Widget::ProjectInput));
        assert_eq!(l.hit(1520, 130), Some(Widget::ProjectBtn));
        assert_eq!(l.hit(1520, 200), Some(Widget::FolderBtn));
        // Lower right-card row is now part of the prompt field.
        assert_eq!(l.hit(600, 250), None);
        assert_eq!(l.hit(600, 320), Some(Widget::PromptInput));
        assert_eq!(l.hit(600, 450), Some(Widget::PromptInput));
        assert_eq!(l.hit(1400, 850), Some(Widget::StartBtn));
        assert_eq!(l.hit(1250, 850), Some(Widget::CancelBtn));
        assert_eq!(l.hit(30, 30), None);
    }

    #[test]
    fn folder_expansion_and_basename() {
        let home = env::var("HOME").unwrap_or_default();
        assert_eq!(expand_folder("  /tmp  "), "/tmp");
        if !home.is_empty() {
            assert_eq!(expand_folder("~/x"), format!("{home}/x"));
            assert_eq!(expand_folder("~"), home);
        }
        assert_eq!(basename_of(Path::new("/a/b/proj")), "proj");
    }

    #[test]
    fn dir_row_hit_bounds_ignore_padding_and_require_visible() {
        let inner = Rect::new(10, 20, 100, 110);
        let row_h = 40;
        let visible = 2;
        let total = 5;
        // Padding above the first row is not a hit (previously integer
        // division truncated a negative delta to row 0).
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 19), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 20), Some(0));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 59), Some(0));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 60), Some(1));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 99), Some(1));
        // Bottom padding / beyond visible rows is not a hit.
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 100), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 129), None);
        // Outside horizontally is not a hit.
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 9, 30), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 110, 30), None);
        // Scrolled view clamps to existing rows only.
        assert_eq!(dir_row_at(inner, row_h, visible, 4, total, 20, 20), Some(4));
        assert_eq!(dir_row_at(inner, row_h, visible, 4, total, 20, 60), None);
    }

    #[test]
    fn dir_picker_lists_symlinked_directories() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = env::temp_dir().join(format!("stc-dirpick-{}-{nanos}", std::process::id()));
        let real = base.join("real");
        let target = base.join("target-dir");
        let file_target = base.join("target-file");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(&file_target, "x").unwrap();
        std::os::unix::fs::symlink(&target, real.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(&file_target, real.join("linked-file")).unwrap();
        let picker = DirPicker::open(real);
        let names: Vec<&str> = picker.rows.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"linked-dir"), "{names:?}");
        assert!(!names.contains(&"linked-file"), "{names:?}");
        assert!(names.contains(&".."), "{names:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prompt_cache_recomputes_on_text_width_and_font_changes() {
        let mut cache = PromptCache::new();
        let a = |_ch: char| 10.0f32;
        let lines1 = cache.lines("aaaa", 16.0, 100.0, a).to_vec();
        assert_eq!(lines1.len(), 1);
        // Same key reuses cached layout.
        let lines2 = cache.lines("aaaa", 16.0, 100.0, a).to_vec();
        assert_eq!(lines1, lines2);
        // Width change invalidates.
        let narrow = cache.lines("aaaa", 16.0, 25.0, a).to_vec();
        assert!(narrow.len() > 1, "{narrow:?}");
        // Content change invalidates.
        let more = cache.lines("aaaa bbbb", 16.0, 100.0, a).to_vec();
        assert_eq!(more.len(), 1);
        assert_ne!(more, lines1);
        // Font-size change invalidates even with same width/text.
        let wide_adv = |_ch: char| 20.0f32;
        let big = cache.lines("aaaa bbbb", 20.0, 100.0, wide_adv).to_vec();
        assert!(big.len() > 1, "{big:?}");
        // Multi-line/newline and empty text stay correct.
        let multi = cache.lines("a\n\nb", 16.0, 100.0, a).to_vec();
        assert_eq!(multi.len(), 3);
        let empty = cache.lines("", 16.0, 100.0, a).to_vec();
        assert_eq!(empty.len(), 1);
        assert_eq!((empty[0].start, empty[0].end), (0, 0));
    }

    #[test]
    fn redraw_spec_unions_regions_and_full_overrides() {
        let mut spec = RedrawSpec::default();
        assert!(!spec.full);
        assert_eq!(spec.rect, None);
        spec.region(Rect::new(10, 10, 20, 20));
        spec.region(Rect::new(50, 40, 10, 10));
        assert_eq!(spec.rect, Some(Rect::new(10, 10, 50, 40)));
        spec.full();
        assert!(spec.full);
        assert_eq!(spec.rect, None);
        spec.region(Rect::new(0, 0, 5, 5));
        assert_eq!(spec.rect, None);
    }

    #[test]
    fn status_lines_are_bounded_and_ellipsized() {
        let Ok(fonts) = Fonts::load() else {
            return;
        };
        let msg = "launch failed: a very long error message that should wrap and be ellipsized after three lines\nline two\nline three\nline four";
        let lines = status_lines(&fonts, msg, 14.5, 500.0, 3);
        assert!(lines.len() <= 3);
        assert_eq!(lines.len(), 3);
        assert!(lines[2].ends_with('…'), "{:?}", lines);
        for line in &lines {
            assert!(
                fonts.measure(line, 14.5, false) <= 500.0 + 1.0,
                "line too wide: {line:?}"
            );
        }
    }
}
