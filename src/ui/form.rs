//! Form window: preview, project/folder, worktree, prompt, agent, template.

use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ButtonPressEvent, ButtonReleaseEvent, EventMask, KeyPressEvent, MotionNotifyEvent,
};
use x11rb::protocol::Event;

use send_to_claude::config::{validate_project_name, Config};
use send_to_claude::image::{save_shot, scale_bilinear, RgbaImage};
use send_to_claude::template::{expand_template, launch, render_prompt, LaunchContext};
use send_to_claude::worktree::{create_worktree, default_branch, validate_branch, worktree_path};

use crate::ui::gfx::{rgb, Canvas, Color, Fonts, Rect};
use crate::ui::keys::{
    keysym_to_char, move_cursor_vertical, wrap_lines, TextEdit, WrapLine, XK_BACKSPACE, XK_DELETE,
    XK_DOWN, XK_END, XK_ESCAPE, XK_HOME, XK_KP_ENTER, XK_LEFT, XK_NEXT, XK_PRIOR, XK_RETURN,
    XK_RIGHT, XK_TAB, XK_UP,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Project,
    Folder,
    Branch,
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
    WorktreeCheck,
    BranchInput,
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
    worktree_box: Rect,
    worktree_row: Rect,
    branch_input: Rect,
    path_preview: Rect,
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
        let worktree_box = r(584.0, 244.0, 20.0, 20.0);
        let worktree_row = r(578.0, 236.0, 460.0, 36.0);
        let branch_input = r(584.0, 305.0, 964.0, 42.0);
        let path_preview = r(584.0, 352.0, 964.0, 24.0);
        let prompt_input = r(584.0, 410.0, 964.0, 170.0);
        let agent_input = r(584.0, 624.0, 964.0, 42.0);
        let template_input = r(584.0, 708.0, 964.0, 42.0);
        let template_hint = r(584.0, 756.0, 964.0, 44.0);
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
            worktree_box,
            worktree_row,
            branch_input,
            path_preview,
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

    fn hit(&self, x: i32, y: i32, worktree_enabled: bool) -> Option<Widget> {
        let xf = x as f32;
        let yf = y as f32;
        let checks: &[(Rect, Widget)] = &[
            (self.project_input, Widget::ProjectInput),
            (self.project_btn, Widget::ProjectBtn),
            (self.folder_input, Widget::FolderInput),
            (self.folder_btn, Widget::FolderBtn),
            (self.worktree_row, Widget::WorktreeCheck),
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
        if worktree_enabled && self.branch_input.contains(xf, yf) {
            return Some(Widget::BranchInput);
        }
        None
    }

    fn is_text_field(w: Widget) -> bool {
        matches!(
            w,
            Widget::ProjectInput
                | Widget::FolderInput
                | Widget::BranchInput
                | Widget::PromptInput
                | Widget::AgentInput
                | Widget::TemplateInput
        )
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
    branch: TextEdit,
    prompt: TextEdit,
    agent: TextEdit,
    template: TextEdit,
    worktree: bool,
    auto_project: bool,
    focus: Option<Field>,
    hover: Hover,
    message: Option<(String, bool)>, // (text, is_error)
    prompt_scroll: usize,
    dropdown: Option<Dropdown>,
    dir_picker: Option<DirPicker>,
}

impl FormState {
    fn field_mut(&mut self, f: Field) -> &mut TextEdit {
        match f {
            Field::Project => &mut self.project,
            Field::Folder => &mut self.folder,
            Field::Branch => &mut self.branch,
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

fn field_order(worktree: bool) -> Vec<Field> {
    let mut v = vec![Field::Project, Field::Folder];
    if worktree {
        v.push(Field::Branch);
    }
    v.extend([Field::Prompt, Field::Agent, Field::Template]);
    v
}

fn cycle_focus(cur: Option<Field>, forward: bool, worktree: bool) -> Field {
    let order = field_order(worktree);
    if order.is_empty() {
        return Field::Prompt;
    }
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
            } else {
                // Current focus was disabled (e.g. Branch while worktree off).
                if forward {
                    Field::Prompt
                } else {
                    Field::Folder
                }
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

struct View<'a> {
    fonts: &'a Fonts,
    layout: Layout,
    preview: RgbaImage,
    dims_text: String,
    scale: f32,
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
    if focused && !disabled {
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
    let measure = |s: &str| fonts.measure(s, font_size, false);
    wrap_lines(text, avail.max(1.0), &measure)
}

fn cursor_line_index(lines: &[WrapLine], cursor: usize) -> usize {
    for (i, l) in lines.iter().enumerate() {
        if cursor >= l.start && cursor <= l.end {
            return i;
        }
    }
    lines.len().saturating_sub(1)
}

fn ensure_prompt_cursor_visible(state: &mut FormState, view: &View) {
    let s = view.scale;
    let font_size = 16.0 * s;
    let pad = (14.0 * s) as i32;
    let inner_w = (view.layout.prompt_input.w - pad * 2).max(1) as f32;
    let inner_h = (view.layout.prompt_input.h - (16.0 * s) as i32).max(1) as f32;
    let line_h = font_size * 1.36;
    let visible = ((inner_h / line_h).floor() as usize).max(1);
    let lines = prompt_wrap(view.fonts, state.prompt.text(), font_size, inner_w);
    let caret_line = cursor_line_index(&lines, state.prompt.cursor);
    let max_scroll = lines.len().saturating_sub(visible);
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
    let lines = prompt_wrap(view.fonts, state.prompt.text(), font_size, inner.w as f32);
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
    if focused {
        let caret_line = cursor_line_index(&lines, state.prompt.cursor);
        if caret_line >= scroll && caret_line < scroll + visible {
            let line = lines[caret_line];
            let end = state.prompt.cursor.min(line.end);
            let cx = view
                .fonts
                .measure(&state.prompt.text[line.start..end], font_size, false);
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
}

fn draw_checkbox(canvas: &mut Canvas, view: &View, state: &FormState) {
    let s = view.scale;
    let l = &view.layout;
    let box_r = l.worktree_box;
    let hovered = state.hover == Hover::Widget(Widget::WorktreeCheck);
    let border = if hovered { rgb(0x4a587e) } else { FIELD_BORDER };
    if state.worktree {
        canvas.fill_rounded_rect(box_r, (5.0 * s) as i32, ACCENT);
        draw_centered(
            canvas,
            view.fonts,
            box_r,
            "✓",
            14.0 * s,
            rgb(0xffffff),
            true,
        );
    } else {
        draw_card(
            canvas,
            box_r,
            (5.0 * s) as i32,
            border,
            if hovered { FIELD_HOVER } else { FIELD },
            1,
        );
    }
    let font_size = 15.0 * s;
    let baseline = box_r.y as f32 + box_r.h as f32 / 2.0 + font_size * 0.36;
    view.fonts.draw_text(
        canvas,
        "Создать worktree",
        (box_r.x + box_r.w + (10.0 * s) as i32) as f32,
        baseline,
        font_size,
        TEXT,
        false,
        None,
    );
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
        "Ветка",
        l.branch_input.x,
        l.branch_input.y - (8.0 * s) as i32,
        14.0 * s,
        if state.worktree { MUTED } else { DISABLED_TEXT },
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

    let popup_open = state.dir_picker.is_some() || state.dropdown.is_some();
    let hov = |w: Widget| !popup_open && state.hover == Hover::Widget(w);
    draw_single_line(
        canvas,
        fonts,
        l.project_input,
        &state.project,
        state.focus == Some(Field::Project),
        "Название проекта",
        false,
        s,
        hov(Widget::ProjectInput),
    );
    draw_single_line(
        canvas,
        fonts,
        l.folder_input,
        &state.folder,
        state.focus == Some(Field::Folder),
        "/путь/к/репозиторию",
        false,
        s,
        hov(Widget::FolderInput),
    );
    draw_single_line(
        canvas,
        fonts,
        l.branch_input,
        &state.branch,
        state.focus == Some(Field::Branch),
        "send-…",
        !state.worktree,
        s,
        hov(Widget::BranchInput),
    );
    draw_prompt(canvas, view, state, state.focus == Some(Field::Prompt));
    draw_single_line(
        canvas,
        fonts,
        l.agent_input,
        &state.agent,
        state.focus == Some(Field::Agent),
        "claude",
        false,
        s,
        hov(Widget::AgentInput),
    );
    draw_single_line(
        canvas,
        fonts,
        l.template_input,
        &state.template,
        state.focus == Some(Field::Template),
        "команда запуска",
        false,
        s,
        hov(Widget::TemplateInput),
    );

    // Project dropdown button.
    {
        let r = l.project_btn;
        let bg = if hov(Widget::ProjectBtn) {
            BUTTON_HOVER
        } else {
            BUTTON
        };
        canvas.fill_rounded_rect(r, (10.0 * s) as i32, bg);
        draw_centered(canvas, fonts, r, "▾", 18.0 * s, rgb(0xdfe4f2), true);
    }
    // Folder browse button.
    {
        let r = l.folder_btn;
        let bg = if hov(Widget::FolderBtn) {
            BUTTON_HOVER
        } else {
            BUTTON
        };
        canvas.fill_rounded_rect(r, (10.0 * s) as i32, bg);
        draw_centered(canvas, fonts, r, "…", 22.0 * s, rgb(0xdfe4f2), true);
    }

    draw_checkbox(canvas, view, state);

    // Worktree path preview.
    let folder_exp = expand_folder(state.folder.text());
    let preview_text = if folder_exp.is_empty() {
        "Worktree: —".to_string()
    } else {
        let project_name = if state.project.text().trim().is_empty() {
            basename_of(Path::new(&folder_exp))
        } else {
            state.project.text().trim().to_string()
        };
        let branch = state.branch.text().trim();
        let p = worktree_path(
            Path::new(&folder_exp),
            &config.worktree_pattern,
            branch,
            &project_name,
        );
        format!("Worktree: {}", p.display())
    };
    fonts.draw_text(
        canvas,
        &preview_text,
        l.path_preview.x as f32,
        l.path_preview.y as f32 + 16.0 * s,
        13.0 * s,
        if state.worktree { MUTED } else { DISABLED_TEXT },
        false,
        Some(l.path_preview),
    );

    // Template placeholders hint.
    fonts.draw_text(
        canvas,
        "Плейсхолдеры: $folder $project $prompt $agent $worktree $branch $title $image",
        l.template_hint.x as f32,
        l.template_hint.y as f32 + 14.0 * s,
        12.5 * s,
        MUTED,
        false,
        Some(l.template_hint),
    );
    fonts.draw_text(
        canvas,
        "Значения shell-экранируются (кавычки не нужны), $agent вставляется как есть.",
        l.template_hint.x as f32,
        l.template_hint.y as f32 + 33.0 * s,
        12.5 * s,
        MUTED,
        false,
        Some(l.template_hint),
    );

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
    draw_button(
        canvas,
        fonts,
        l.cancel_btn,
        "Отмена",
        hov(Widget::CancelBtn),
        false,
        s,
    );
    draw_button(
        canvas,
        fonts,
        l.start_btn,
        "Начать",
        hov(Widget::StartBtn),
        true,
        s,
    );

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
        let Some((name, folder)) = config.projects.get(idx) else {
            break;
        };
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

fn state_shift(state: x11rb::protocol::xproto::KeyButMask) -> bool {
    (u16::from(state) & 1) != 0
}

fn state_ctrl(state: x11rb::protocol::xproto::KeyButMask) -> bool {
    (u16::from(state) & 4) != 0
}

fn keymap_shift(km_state: x11rb::protocol::xproto::KeyButMask) -> bool {
    state_shift(km_state)
}

fn redraw(
    x11: &X11,
    res: &WindowRes,
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
) -> Result<(), String> {
    draw_form(canvas, view, state, config);
    x11.blit_canvas(res, canvas, 0, 0)
}

fn set_cursor_from_x_single(
    edit: &mut TextEdit,
    rect: Rect,
    click_x: i32,
    fonts: &Fonts,
    scale: f32,
    was_focused: bool,
) {
    let s = scale;
    let pad = (14.0 * s) as i32;
    let inner_w = (rect.w - pad * 2).max(1) as f32;
    let font_size = 16.0 * s;
    let scroll = if was_focused {
        single_line_scroll(edit, inner_w, fonts, font_size)
    } else {
        0.0
    };
    let rel = click_x as f32 - (rect.x + pad) as f32 + scroll;
    let mut best = 0usize;
    let mut best_dist = f32::MAX;
    for (idx, _) in edit.text.char_indices() {
        let w = fonts.measure(&edit.text[..idx], font_size, false);
        let d = (w - rel).abs();
        if d < best_dist {
            best_dist = d;
            best = idx;
        }
    }
    let end_w = fonts.measure(&edit.text, font_size, false);
    if (end_w - rel).abs() < best_dist {
        best = edit.text.len();
    }
    edit.cursor = best;
}

fn set_cursor_from_click_prompt(state: &mut FormState, view: &View, click_x: i32, click_y: i32) {
    let s = view.scale;
    let l = &view.layout;
    let font_size = 16.0 * s;
    let line_h = font_size * 1.36;
    let pad = (14.0 * s) as i32;
    let inner = Rect::new(
        l.prompt_input.x + pad,
        l.prompt_input.y + (8.0 * s) as i32,
        l.prompt_input.w - pad * 2,
        l.prompt_input.h - (16.0 * s) as i32,
    );
    let lines = prompt_wrap(view.fonts, state.prompt.text(), font_size, inner.w as f32);
    let visible = ((inner.h as f32 / line_h).floor() as usize).max(1);
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = state.prompt_scroll.min(max_scroll);
    let rel_y = (click_y - inner.y).max(0) as f32;
    let line_idx = (scroll + (rel_y / line_h).floor() as usize).min(lines.len().saturating_sub(1));
    let line = lines[line_idx];
    let rel_x = (click_x - inner.x) as f32;
    let mut best = line.start;
    let mut best_dist = f32::MAX;
    for (rel, _) in state.prompt.text[line.start..line.end].char_indices() {
        let abs = line.start + rel;
        let w = view
            .fonts
            .measure(&state.prompt.text[line.start..abs], font_size, false);
        let d = (w - rel_x).abs();
        if d < best_dist {
            best_dist = d;
            best = abs;
        }
    }
    let end_w = view
        .fonts
        .measure(&state.prompt.text[line.start..line.end], font_size, false);
    if (end_w - rel_x).abs() < best_dist {
        best = line.end;
    }
    state.prompt.cursor = best;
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
    let agent = state.agent.text().trim().to_string();
    if agent.is_empty() {
        state.set_message_error("Укажите команду агента.");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }
    let template = state.template.text().trim().to_string();
    if template.is_empty() {
        state.set_message_error("Укажите шаблон запуска.");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }
    let mut branch = state.branch.text().trim().to_string();
    if state.worktree {
        if let Err(e) = validate_branch(&branch) {
            state.set_message_error(format!("Некорректная ветка: {e}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    } else if branch.is_empty() {
        branch = default_branch();
    }

    let mut effective_worktree = folder.clone();
    if state.worktree {
        let wt_path = worktree_path(&folder_path, &config.worktree_pattern, &branch, &project);
        state.message = Some(("Создаю worktree…".to_string(), false));
        redraw(x11, res, canvas, view, state, config)?;
        x11.flush();
        match create_worktree(&folder_path, &wt_path, &branch) {
            Ok(created) => {
                effective_worktree = created.display().to_string();
            }
            Err(e) => {
                state.set_message_error(format!("Ошибка создания worktree: {e}"));
                redraw(x11, res, canvas, view, state, config)?;
                return Ok(StartResult::Stay);
            }
        }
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
    let ctx = LaunchContext {
        project: project.clone(),
        folder: folder.clone(),
        prompt,
        agent: agent.clone(),
        worktree: effective_worktree,
        branch: branch.clone(),
        title: format!("send-to-claude: {project}"),
        image: image_str,
    };
    if let Err(e) = expand_template(&template, &ctx) {
        state.set_message_error(e);
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }

    config.agent = agent;
    config.template = template.clone();
    config.worktree = state.worktree;
    config.upsert_project(&project, &folder);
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
            | EventMask::STRUCTURE_NOTIFY,
        cursors.arrow,
    )?;
    x11.map_and_focus(&res);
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
    };

    let mut config = Config::load(cfg_path);
    let mut state = FormState {
        project: TextEdit::new(""),
        folder: TextEdit::new(""),
        branch: TextEdit::new(default_branch()),
        prompt: TextEdit::new(""),
        agent: TextEdit::new(config.agent.clone()),
        template: TextEdit::new(config.template.clone()),
        worktree: config.worktree,
        auto_project: true,
        focus: Some(Field::Prompt),
        hover: Hover::None,
        message: None,
        prompt_scroll: 0,
        dropdown: None,
        dir_picker: None,
    };
    ensure_prompt_cursor_visible(&mut state, &view);

    let mut canvas = Canvas::new(win_w as u32, win_h as u32, BG);
    redraw(x11, &res, &mut canvas, &view, &state, &config)?;

    let mut pending: VecDeque<Event> = VecDeque::new();

    let outcome = loop {
        let ev = if let Some(e) = pending.pop_front() {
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
        let mut need_redraw = false;
        let mut start_requested = false;

        match ev {
            Event::Expose(e) if e.window == res.win => {
                need_redraw = true;
            }
            Event::KeyPress(KeyPressEvent {
                detail,
                state: km_state,
                ..
            }) => {
                let shift = keymap_shift(km_state);
                let ctrl = state_ctrl(km_state);
                let keysym = keymap.keysym(detail, shift);
                match keysym {
                    XK_ESCAPE => {
                        if state.dir_picker.is_some() {
                            state.dir_picker = None;
                            state.hover = Hover::None;
                            need_redraw = true;
                        } else if state.dropdown.is_some() {
                            state.dropdown = None;
                            state.hover = Hover::None;
                            need_redraw = true;
                        } else {
                            break FormOutcome::Cancelled;
                        }
                    }
                    XK_TAB => {
                        state.focus = Some(cycle_focus(state.focus, !shift, state.worktree));
                        if state.focus == Some(Field::Prompt) {
                            ensure_prompt_cursor_visible(&mut state, &view);
                        }
                        need_redraw = true;
                    }
                    XK_RETURN | XK_KP_ENTER if ctrl => {
                        start_requested = true;
                    }
                    XK_RETURN | XK_KP_ENTER => {
                        if state.focus == Some(Field::Prompt) {
                            state.prompt.insert_char('\n');
                            ensure_prompt_cursor_visible(&mut state, &view);
                            need_redraw = true;
                        }
                    }
                    XK_BACKSPACE => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).backspace();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_DELETE => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).delete_forward();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_LEFT => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).move_left();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_RIGHT => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).move_right();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_HOME => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).move_home();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_END => {
                        if let Some(f) = state.focus {
                            state.field_mut(f).move_end();
                            if f == Field::Prompt {
                                ensure_prompt_cursor_visible(&mut state, &view);
                            }
                            need_redraw = true;
                        }
                    }
                    XK_UP | XK_DOWN => {
                        if state.focus == Some(Field::Prompt) {
                            let s = view.scale;
                            let font_size = 16.0 * s;
                            let pad = (14.0 * s) as i32;
                            let avail = (view.layout.prompt_input.w - pad * 2).max(1) as f32;
                            let measure = |txt: &str| view.fonts.measure(txt, font_size, false);
                            let dir = if keysym == XK_UP { -1 } else { 1 };
                            if move_cursor_vertical(&mut state.prompt, dir, avail, &measure) {
                                ensure_prompt_cursor_visible(&mut state, &view);
                                need_redraw = true;
                            }
                        }
                    }
                    XK_PRIOR | XK_NEXT => {
                        if state.focus == Some(Field::Prompt) {
                            let delta = if keysym == XK_PRIOR { -3i32 } else { 3i32 };
                            let new_scroll = (state.prompt_scroll as i32 + delta).max(0) as usize;
                            state.prompt_scroll = new_scroll;
                            let s = view.scale;
                            let font_size = 16.0 * s;
                            let pad = (14.0 * s) as i32;
                            let inner_w = (view.layout.prompt_input.w - pad * 2).max(1) as f32;
                            let inner_h =
                                (view.layout.prompt_input.h - (16.0 * s) as i32).max(1) as f32;
                            let visible = ((inner_h / (font_size * 1.36)).floor() as usize).max(1);
                            let lines =
                                prompt_wrap(view.fonts, state.prompt.text(), font_size, inner_w);
                            state.prompt_scroll =
                                state.prompt_scroll.min(lines.len().saturating_sub(visible));
                            need_redraw = true;
                        }
                    }
                    _ => {
                        // Ctrl+V paste.
                        if ctrl && (keysym == 0x76 || keysym == 0x56) {
                            if let Some(text) = x11.request_clipboard(res.win, &mut pending) {
                                if let Some(f) = state.focus {
                                    if !(f == Field::Branch && !state.worktree) {
                                        let allow_nl = f == Field::Prompt;
                                        state.field_mut(f).insert_text(&text, allow_nl);
                                        if f == Field::Project {
                                            state.auto_project = false;
                                        }
                                        if f == Field::Prompt {
                                            ensure_prompt_cursor_visible(&mut state, &view);
                                        }
                                        need_redraw = true;
                                    }
                                }
                            }
                        } else if !ctrl {
                            if let Some(ch) = keysym_to_char(keysym) {
                                if !ch.is_control() {
                                    if let Some(f) = state.focus {
                                        if f == Field::Branch && !state.worktree {
                                            // disabled
                                        } else {
                                            state.field_mut(f).insert_char(ch);
                                            if f == Field::Project {
                                                state.auto_project = false;
                                            }
                                            if f == Field::Prompt {
                                                ensure_prompt_cursor_visible(&mut state, &view);
                                            }
                                            need_redraw = true;
                                        }
                                    }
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
                ..
            }) => {
                x11.focus(res.win);
                let mx = event_x as i32;
                let my = event_y as i32;
                match detail {
                    4 | 5 => {
                        let down = detail == 5;
                        let delta = if down { 1i32 } else { -1i32 };
                        if let Some(dp) = state.dir_picker.as_mut() {
                            let visible = dir_visible_rows(&view.layout);
                            let max_scroll = dp.rows.len().saturating_sub(visible);
                            let n =
                                (dp.scroll as i32 + delta * 2).clamp(0, max_scroll as i32) as usize;
                            if n != dp.scroll {
                                dp.scroll = n;
                                need_redraw = true;
                            }
                        } else if let Some(dd) = state.dropdown.as_mut() {
                            let (_, _, visible) = dropdown_geometry(&view.layout, &config);
                            let max_scroll = config.projects.len().saturating_sub(visible);
                            let n = (dd.scroll as i32 + delta).clamp(0, max_scroll as i32) as usize;
                            if n != dd.scroll {
                                dd.scroll = n;
                                need_redraw = true;
                            }
                        } else if view.layout.prompt_input.contains(mx as f32, my as f32) {
                            let s = view.scale;
                            let font_size = 16.0 * s;
                            let pad = (14.0 * s) as i32;
                            let inner_w = (view.layout.prompt_input.w - pad * 2).max(1) as f32;
                            let inner_h =
                                (view.layout.prompt_input.h - (16.0 * s) as i32).max(1) as f32;
                            let visible = ((inner_h / (font_size * 1.36)).floor() as usize).max(1);
                            let lines =
                                prompt_wrap(view.fonts, state.prompt.text(), font_size, inner_w);
                            let max_scroll = lines.len().saturating_sub(visible);
                            let n = (state.prompt_scroll as i32 + delta * 3)
                                .clamp(0, max_scroll as i32)
                                as usize;
                            if n != state.prompt_scroll {
                                state.prompt_scroll = n;
                                need_redraw = true;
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
                                if let Some(idx) =
                                    dir_row_at(inner, row_h, visible, scroll, dp.rows.len(), mx, my)
                                {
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
                            need_redraw = true;
                        } else if let Some(dd) = state.dropdown.as_ref() {
                            let (rect, row_h, visible) = dropdown_geometry(&view.layout, &config);
                            let scroll =
                                dd.scroll.min(config.projects.len().saturating_sub(visible));
                            if rect.contains(mx as f32, my as f32) && !config.projects.is_empty() {
                                let pad = (6.0 * view.scale) as i32;
                                let list_y = rect.y + pad;
                                let rel = (my - list_y) / row_h;
                                if rel >= 0 && (rel as usize) < visible {
                                    let idx = scroll + rel as usize;
                                    if let Some((name, folder)) = config.projects.get(idx).cloned()
                                    {
                                        state.project.set_text(name);
                                        state.folder.set_text(folder);
                                        state.auto_project = false;
                                        state.focus = Some(Field::Project);
                                    }
                                }
                            }
                            state.dropdown = None;
                            state.hover = Hover::None;
                            need_redraw = true;
                        } else {
                            match view.layout.hit(mx, my, state.worktree) {
                                Some(Widget::ProjectInput) => {
                                    let was_focused = state.focus == Some(Field::Project);
                                    state.focus = Some(Field::Project);
                                    set_cursor_from_x_single(
                                        &mut state.project,
                                        view.layout.project_input,
                                        mx,
                                        view.fonts,
                                        view.scale,
                                        was_focused,
                                    );
                                    need_redraw = true;
                                }
                                Some(Widget::ProjectBtn) => {
                                    state.dropdown = Some(Dropdown { scroll: 0 });
                                    state.hover = Hover::None;
                                    need_redraw = true;
                                }
                                Some(Widget::FolderInput) => {
                                    let was_focused = state.focus == Some(Field::Folder);
                                    state.focus = Some(Field::Folder);
                                    set_cursor_from_x_single(
                                        &mut state.folder,
                                        view.layout.folder_input,
                                        mx,
                                        view.fonts,
                                        view.scale,
                                        was_focused,
                                    );
                                    need_redraw = true;
                                }
                                Some(Widget::FolderBtn) => {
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
                                    need_redraw = true;
                                }
                                Some(Widget::WorktreeCheck) => {
                                    state.worktree = !state.worktree;
                                    if !state.worktree && state.focus == Some(Field::Branch) {
                                        state.focus = Some(Field::Prompt);
                                    }
                                    need_redraw = true;
                                }
                                Some(Widget::BranchInput) => {
                                    if state.worktree {
                                        let was_focused = state.focus == Some(Field::Branch);
                                        state.focus = Some(Field::Branch);
                                        set_cursor_from_x_single(
                                            &mut state.branch,
                                            view.layout.branch_input,
                                            mx,
                                            view.fonts,
                                            view.scale,
                                            was_focused,
                                        );
                                        need_redraw = true;
                                    }
                                }
                                Some(Widget::PromptInput) => {
                                    state.focus = Some(Field::Prompt);
                                    set_cursor_from_click_prompt(&mut state, &view, mx, my);
                                    ensure_prompt_cursor_visible(&mut state, &view);
                                    need_redraw = true;
                                }
                                Some(Widget::AgentInput) => {
                                    let was_focused = state.focus == Some(Field::Agent);
                                    state.focus = Some(Field::Agent);
                                    set_cursor_from_x_single(
                                        &mut state.agent,
                                        view.layout.agent_input,
                                        mx,
                                        view.fonts,
                                        view.scale,
                                        was_focused,
                                    );
                                    need_redraw = true;
                                }
                                Some(Widget::TemplateInput) => {
                                    let was_focused = state.focus == Some(Field::Template);
                                    state.focus = Some(Field::Template);
                                    set_cursor_from_x_single(
                                        &mut state.template,
                                        view.layout.template_input,
                                        mx,
                                        view.fonts,
                                        view.scale,
                                        was_focused,
                                    );
                                    need_redraw = true;
                                }
                                Some(Widget::CancelBtn) => {
                                    break FormOutcome::Cancelled;
                                }
                                Some(Widget::StartBtn) => {
                                    start_requested = true;
                                }
                                None => {
                                    if state.focus.is_some() {
                                        state.focus = None;
                                        need_redraw = true;
                                    }
                                }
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
                        let scroll = dd.scroll.min(config.projects.len().saturating_sub(visible));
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
                    match view.layout.hit(mx, my, state.worktree) {
                        Some(w) => Hover::Widget(w),
                        None => Hover::None,
                    }
                };
                if new_hover != state.hover {
                    state.hover = new_hover;
                    // Cursor shape: ibeam over text inputs.
                    let want_ibeam = matches!(
                        state.hover,
                        Hover::Widget(w) if Layout::is_text_field(w)
                    );
                    x11.set_cursor(
                        res.win,
                        if want_ibeam {
                            cursors.ibeam
                        } else {
                            cursors.arrow
                        },
                    );
                    need_redraw = true;
                }
            }
            Event::ButtonRelease(ButtonReleaseEvent { .. }) => {}
            Event::Error(e) => eprintln!("X11 error (form): {e:?}"),
            _ => {}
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
                StartResult::Stay => {
                    need_redraw = true;
                }
            }
        }
        if need_redraw {
            redraw(x11, &res, &mut canvas, &view, &state, &config)?;
        }
    };

    x11.destroy_window(res);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_cycles_and_skips_disabled_branch() {
        assert_eq!(cycle_focus(None, true, true), Field::Prompt);
        assert_eq!(cycle_focus(Some(Field::Prompt), true, true), Field::Agent);
        assert_eq!(
            cycle_focus(Some(Field::Template), true, true),
            Field::Project
        );
        assert_eq!(
            cycle_focus(Some(Field::Project), false, true),
            Field::Template
        );
        assert_eq!(cycle_focus(Some(Field::Folder), true, true), Field::Branch);
        assert_eq!(cycle_focus(Some(Field::Folder), true, false), Field::Prompt);
        assert_eq!(
            cycle_focus(Some(Field::Prompt), false, false),
            Field::Folder
        );
        assert_eq!(cycle_focus(Some(Field::Branch), true, false), Field::Prompt);
    }

    #[test]
    fn layout_hit_testing() {
        let l = Layout::new(1600, 900, 1.0);
        assert_eq!(l.hit(600, 120, true), Some(Widget::ProjectInput));
        assert_eq!(l.hit(1520, 130, true), Some(Widget::ProjectBtn));
        assert_eq!(l.hit(1520, 200, true), Some(Widget::FolderBtn));
        assert_eq!(l.hit(600, 250, true), Some(Widget::WorktreeCheck));
        assert_eq!(l.hit(600, 320, true), Some(Widget::BranchInput));
        assert_eq!(l.hit(600, 320, false), None);
        assert_eq!(l.hit(600, 450, true), Some(Widget::PromptInput));
        assert_eq!(l.hit(1400, 850, true), Some(Widget::StartBtn));
        assert_eq!(l.hit(1250, 850, true), Some(Widget::CancelBtn));
        assert_eq!(l.hit(30, 30, true), None);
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
    fn status_lines_are_bounded_and_ellipsized() {
        let Ok(fonts) = Fonts::load() else {
            return;
        };
        let msg = "git worktree add failed: fatal: a branch named 'send-test' already exists and something very long follows here\nline two\nline three\nline four";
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
