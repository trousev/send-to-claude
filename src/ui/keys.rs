//! Keysym -> Unicode mapping and UTF-8 text editing state.

use crate::ui::keysym_cyrillic::CYRILLIC_KEYSYMS;

pub const XK_BACKSPACE: u32 = 0xff08;
pub const XK_TAB: u32 = 0xff09;
pub const XK_RETURN: u32 = 0xff0d;
pub const XK_ESCAPE: u32 = 0xff1b;
pub const XK_DELETE: u32 = 0xff9f;
pub const XK_HOME: u32 = 0xff50;
pub const XK_LEFT: u32 = 0xff51;
pub const XK_UP: u32 = 0xff52;
pub const XK_RIGHT: u32 = 0xff53;
pub const XK_DOWN: u32 = 0xff54;
pub const XK_PRIOR: u32 = 0xff55;
pub const XK_NEXT: u32 = 0xff56;
pub const XK_END: u32 = 0xff57;
pub const XK_KP_ENTER: u32 = 0xff8d;

/// Map an X11 keysym to a Unicode character, if it represents printable text.
pub fn keysym_to_char(keysym: u32) -> Option<char> {
    if keysym == 0 {
        return None;
    }
    // Unicode keysyms: 0x01000000 + codepoint.
    if (0x0100_0000..=0x0110_ffff).contains(&keysym) {
        return char::from_u32(keysym - 0x0100_0000);
    }
    if (0x20..=0x7e).contains(&keysym) || (0xa0..=0xff).contains(&keysym) {
        return char::from_u32(keysym);
    }
    if keysym == 0x20ac {
        return Some('€');
    }
    if let Ok(idx) = CYRILLIC_KEYSYMS.binary_search_by_key(&keysym, |(k, _)| *k) {
        return char::from_u32(CYRILLIC_KEYSYMS[idx].1);
    }
    None
}

/// Effective keyboard state used to resolve keysyms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyState {
    pub shift: bool,
    pub caps: bool,
    pub ctrl: bool,
    /// Effective XKB layout group (0-based).
    pub group: usize,
}

/// Keyboard mapping table fetched from the X server.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    pub min_keycode: u8,
    pub per_keycode: usize,
    pub syms: Vec<u32>,
}

fn is_letter_keysym(keysym: u32) -> bool {
    keysym_to_char(keysym)
        .map(|c| c.is_alphabetic())
        .unwrap_or(false)
}

impl Keymap {
    pub fn from_reply(min_keycode: u8, per_keycode: usize, keysyms: &[u32]) -> Self {
        Self {
            min_keycode,
            per_keycode,
            syms: keysyms.to_vec(),
        }
    }

    /// Keysym for `keycode` given the Shift state only (group 0, no CapsLock).
    #[cfg(test)]
    pub fn keysym(&self, keycode: u8, shift: bool) -> u32 {
        self.keysym_with(
            keycode,
            KeyState {
                shift,
                ..KeyState::default()
            },
        )
    }

    /// Resolve `keycode` for a full keyboard state (layout group, Shift,
    /// CapsLock). The core keyboard mapping lays out groups with two columns
    /// (base + shifted) each; extra columns (e.g. levels/actions exposed by
    /// XGetKeyboardMapping with per_keycode=10) do not shift group boundaries.
    pub fn keysym_with(&self, keycode: u8, state: KeyState) -> u32 {
        if self.per_keycode == 0 || keycode < self.min_keycode {
            return 0;
        }
        let base = (keycode - self.min_keycode) as usize * self.per_keycode;
        if base >= self.syms.len() {
            return 0;
        }
        let end = (base + self.per_keycode).min(self.syms.len());
        let row = &self.syms[base..end];
        if row.is_empty() {
            return 0;
        }
        let per_group = if self.per_keycode >= 2 { 2 } else { 1 };
        let groups = (self.per_keycode / per_group).max(1);
        let group = state.group.min(groups - 1);
        let col = (group * per_group).min(row.len() - 1);
        let sym_base = row[col];
        let sym_shift = if per_group > 1 && col + 1 < row.len() {
            row[col + 1]
        } else {
            0
        };
        // CapsLock acts like Shift on alphabetic keys (XKB type-2 keys) but
        // must not turn digits/punctuation into their shifted symbols.
        let caps_shift = state.caps
            && is_letter_keysym(sym_base)
            && (sym_shift == 0 || is_letter_keysym(sym_shift));
        let level = if state.shift ^ caps_shift { 1 } else { 0 };
        if level == 1 {
            if sym_shift != 0 {
                return sym_shift;
            }
            if sym_base != 0 {
                return sym_base;
            }
        } else if sym_base != 0 {
            return sym_base;
        }
        // Fallback: try upper level, then group 0 base/shift if NoSymbol.
        if sym_shift != 0 {
            return sym_shift;
        }
        if group != 0 {
            let g0_base = row[0];
            if state.shift && per_group > 1 && row.len() > 1 && row[1] != 0 {
                return row[1];
            }
            if g0_base != 0 {
                return g0_base;
            }
        }
        0
    }
}

/// Simple UTF-8 text buffer with a byte-offset cursor (always on a char boundary).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    /// Cursor byte index in `text`.
    pub cursor: usize,
}

impl TextEdit {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self { text, cursor }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.len();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn clamp_cursor(&mut self) {
        if self.cursor > self.text.len() {
            self.cursor = self.text.len();
        }
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        self.clamp_cursor();
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    /// Insert pasted text. Normalizes line endings and strips control chars
    /// other than newline and tab.
    pub fn insert_text(&mut self, s: &str, allow_newlines: bool) {
        self.clamp_cursor();
        let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
        let mut clean = String::new();
        for c in normalized.chars() {
            if c == '\n' && !allow_newlines {
                clean.push(' ');
            } else if c == '\t' {
                clean.push_str("    ");
            } else if c == '\n' || !c.is_control() {
                clean.push(c);
            }
        }
        if clean.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    pub fn backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor == 0 {
            return;
        }
        let prev = self.prev_boundary(self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
    }

    pub fn delete_forward(&mut self) {
        self.clamp_cursor();
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..next, "");
    }

    pub fn move_left(&mut self) {
        self.clamp_cursor();
        if self.cursor > 0 {
            self.cursor = self.prev_boundary(self.cursor);
        }
    }

    pub fn move_right(&mut self) {
        self.clamp_cursor();
        if self.cursor < self.text.len() {
            self.cursor = self.next_boundary(self.cursor);
        }
    }

    pub fn move_home(&mut self) {
        self.clamp_cursor();
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor = line_start;
    }

    pub fn move_end(&mut self) {
        self.clamp_cursor();
        let line_end = self.text[self.cursor..]
            .find('\n')
            .map(|i| self.cursor + i)
            .unwrap_or(self.text.len());
        self.cursor = line_end;
    }

    fn prev_boundary(&self, idx: usize) -> usize {
        let mut i = idx.saturating_sub(1);
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn next_boundary(&self, idx: usize) -> usize {
        let mut i = idx + 1;
        while i < self.text.len() && !self.text.is_char_boundary(i) {
            i += 1;
        }
        i.min(self.text.len())
    }
}

/// A visual wrapped line: byte range `[start, end)` in the original text
/// (excluding the newline character). Empty lines have `start == end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapLine {
    pub start: usize,
    pub end: usize,
}

/// Soft-wrap `text` to `max_width` using `measure` for string widths.
/// Explicit `\n` always starts a new visual line.
pub fn wrap_lines<F: Fn(&str) -> f32>(text: &str, max_width: f32, measure: &F) -> Vec<WrapLine> {
    let mut lines = Vec::new();
    let mut para_start = 0usize;
    for para in text.split('\n') {
        let para_end = para_start + para.len();
        if para.is_empty() || max_width <= 0.0 {
            lines.push(WrapLine {
                start: para_start,
                end: para_end,
            });
            para_start = para_end + 1;
            continue;
        }
        let mut line_start = para_start;
        let mut last_space: Option<(usize, usize)> = None; // (space byte, after space)
        for (rel, ch) in para.char_indices() {
            let abs = para_start + rel;
            let next = abs + ch.len_utf8();
            if measure(&text[line_start..next]) > max_width {
                if let Some((sp, sp_end)) = last_space {
                    if sp > line_start {
                        lines.push(WrapLine {
                            start: line_start,
                            end: sp,
                        });
                        line_start = sp_end;
                        last_space = None;
                    }
                }
                if abs > line_start && measure(&text[line_start..next]) > max_width {
                    lines.push(WrapLine {
                        start: line_start,
                        end: abs,
                    });
                    line_start = if ch == ' ' { next } else { abs };
                    last_space = None;
                    continue;
                }
            }
            if ch == ' ' {
                last_space = Some((abs, next));
            }
        }
        let end = para_end.max(line_start);
        lines.push(WrapLine {
            start: line_start,
            end,
        });
        para_start = para_end + 1;
    }
    lines
}

/// Move the cursor one visual line up or down, preserving the approximate
/// horizontal offset. Returns true if the cursor moved.
pub fn move_cursor_vertical<F: Fn(&str) -> f32>(
    edit: &mut TextEdit,
    dir: i32,
    max_width: f32,
    measure: &F,
) -> bool {
    edit.clamp_cursor();
    let lines = wrap_lines(&edit.text, max_width, measure);
    if lines.is_empty() {
        return false;
    }
    let mut idx = lines.len() - 1;
    for (i, l) in lines.iter().enumerate() {
        // A cursor right after a wrap boundary belongs to the end of the
        // earlier line unless it is at a newline / start of the next.
        if edit.cursor >= l.start && edit.cursor <= l.end {
            idx = i;
            break;
        }
    }
    let cur = lines[idx];
    let x = measure(&edit.text[cur.start..edit.cursor.min(cur.end)]);
    let target = idx as i32 + dir;
    if target < 0 || target as usize >= lines.len() {
        return false;
    }
    let tl = lines[target as usize];
    // Find the char boundary in the target line closest to x.
    let mut best = tl.start;
    let mut best_dist = f32::MAX;
    for (rel, _) in edit.text[tl.start..tl.end].char_indices() {
        let abs = tl.start + rel;
        let w = measure(&edit.text[tl.start..abs]);
        let d = (w - x).abs();
        if d < best_dist {
            best_dist = d;
            best = abs;
        }
    }
    let end_w = measure(&edit.text[tl.start..tl.end]);
    if (end_w - x).abs() < best_dist {
        best = tl.end;
    }
    edit.cursor = best;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysym_ascii_unicode_and_cyrillic() {
        assert_eq!(keysym_to_char(0x61), Some('a'));
        assert_eq!(keysym_to_char(0x41), Some('A'));
        assert_eq!(keysym_to_char(0x20), Some(' '));
        assert_eq!(keysym_to_char(0x0100_0416), Some('Ж'));
        assert_eq!(keysym_to_char(0x0100_044f), Some('я'));
        // Legacy Cyrillic keysyms from keysymdef.h.
        assert_eq!(keysym_to_char(0x06c0), Some('ю'));
        assert_eq!(keysym_to_char(0x06c1), Some('а'));
        assert_eq!(keysym_to_char(0x06e1), Some('А'));
        assert_eq!(keysym_to_char(0x06d1), Some('я'));
        assert_eq!(keysym_to_char(0x06f1), Some('Я'));
        assert_eq!(keysym_to_char(0xff0d), None);
        assert_eq!(keysym_to_char(0), None);
    }

    #[test]
    fn keymap_shift_fallback() {
        // keycode 38: a / A, keycode 39 Cyrillic а / А, keycode 40 empty
        let km = Keymap::from_reply(38, 2, &[0x61, 0x41, 0x06c1, 0x06e1, 0, 0]);
        assert_eq!(km.keysym(38, false), 0x61);
        assert_eq!(km.keysym(38, true), 0x41);
        assert_eq!(km.keysym(39, false), 0x06c1);
        assert_eq!(km.keysym(39, true), 0x06e1);
        assert_eq!(km.keysym(40, true), 0);
        assert_eq!(km.keysym(240, false), 0);
    }

    #[test]
    fn keymap_two_layout_groups_shift_caps() {
        // Real us,ru matrix shape: keycode 38 = a A Cyrillic_ef Cyrillic_EF,
        // keycode 39 = 1 exclam 1 exclam (min keycode 38 for compactness).
        let km = Keymap::from_reply(
            38,
            4,
            &[
                0x61, 0x41, 0x06c6, 0x06e6, // keycode 38
                0x31, 0x21, 0x31, 0x21, // keycode 39 (digit)
                0, 0, 0, 0, // keycode 40
            ],
        );
        let st = |shift, caps, group| KeyState {
            shift,
            caps,
            ctrl: false,
            group,
        };
        assert_eq!(km.keysym_with(38, st(false, false, 0)), 0x61);
        assert_eq!(km.keysym_with(38, st(true, false, 0)), 0x41);
        assert_eq!(km.keysym_with(38, st(false, false, 1)), 0x06c6);
        assert_eq!(km.keysym_with(38, st(true, false, 1)), 0x06e6);
        // CapsLock toggles alphabetic keys in both groups.
        assert_eq!(km.keysym_with(38, st(false, true, 0)), 0x41);
        assert_eq!(km.keysym_with(38, st(true, true, 0)), 0x61);
        assert_eq!(km.keysym_with(38, st(false, true, 1)), 0x06e6);
        assert_eq!(km.keysym_with(38, st(true, true, 1)), 0x06c6);
        // CapsLock does not shift digits/punctuation.
        assert_eq!(km.keysym_with(39, st(false, true, 0)), 0x31);
        assert_eq!(km.keysym_with(39, st(true, false, 0)), 0x21);
        // Cyrillic keysyms map to characters.
        assert_eq!(keysym_to_char(0x06c6), Some('ф'));
        assert_eq!(keysym_to_char(0x06e6), Some('Ф'));
        // Group out of range clamps to the last available group.
        assert_eq!(km.keysym_with(38, st(false, false, 99)), 0x06c6);
    }

    #[test]
    fn keymap_wide_matrix_real_shape() {
        // XGetKeyboardMapping on GNOME us,ru returns per_keycode=10 with the
        // two 2-column groups at columns 0..4; later columns are unused/extra.
        let mut syms = vec![0u32; 10 * 3];
        let row = 10; // keycode = min 37 + 1 = 38
        syms[row..row + 4].copy_from_slice(&[0x61, 0x41, 0x06c6, 0x06e6]);
        let km = Keymap::from_reply(37, 10, &syms);
        let st = |shift, group| KeyState {
            shift,
            group,
            ..KeyState::default()
        };
        assert_eq!(km.keysym_with(38, st(false, 0)), 0x61);
        assert_eq!(km.keysym_with(38, st(true, 0)), 0x41);
        assert_eq!(km.keysym_with(38, st(false, 1)), 0x06c6);
        assert_eq!(km.keysym_with(38, st(true, 1)), 0x06e6);
    }

    #[test]
    fn text_editing_utf8() {
        let mut e = TextEdit::new("Привет");
        e.insert_char('!');
        assert_eq!(e.text(), "Привет!");
        e.move_left();
        assert_eq!(e.cursor, "Привет".len());
        e.insert_text(" мир", false);
        assert_eq!(e.text(), "Привет мир!");
        e.backspace();
        assert_eq!(e.text(), "Привет ми!");
        e.move_home();
        assert_eq!(e.cursor, 0);
        e.delete_forward();
        assert_eq!(e.text(), "ривет ми!");
        e.move_end();
        assert_eq!(e.cursor, e.text().len());
        e.backspace();
        assert_eq!(e.text(), "ривет ми");
        e.insert_text("a\r\nb", false);
        assert_eq!(e.text(), "ривет миa b");
        e.insert_text("a\r\nb", true);
        assert_eq!(e.text(), "ривет миa ba\nb");
    }

    #[test]
    fn wrapping_and_vertical_navigation() {
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        let lines = wrap_lines("abcdef ghijkl", 60.0, &measure);
        assert_eq!(lines.len(), 2);
        assert_eq!(&"abcdef ghijkl"[lines[0].start..lines[0].end], "abcdef");
        assert_eq!(&"abcdef ghijkl"[lines[1].start..lines[1].end], "ghijkl");
        let lines2 = wrap_lines("one\n\ntwo", 100.0, &measure);
        assert_eq!(lines2.len(), 3);
        assert_eq!((lines2[1].start, lines2[1].end), (4, 4));
        let mut e = TextEdit::new("abcdef ghijkl");
        e.move_home();
        e.move_right();
        e.move_right();
        assert!(move_cursor_vertical(&mut e, 1, 60.0, &measure));
        // Second line starts at "ghijkl" (offset 7); 2 chars in => offset 9.
        assert_eq!(&e.text()[e.cursor..], "ijkl");
        assert!(!move_cursor_vertical(&mut e, 1, 60.0, &measure));
        assert!(move_cursor_vertical(&mut e, -1, 60.0, &measure));
        assert_eq!(e.cursor, 2);
    }
}
