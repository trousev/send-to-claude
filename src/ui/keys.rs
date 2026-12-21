//! Keysym -> Unicode mapping and UTF-8 text editing state.

use crate::ui::keysym_cyrillic::CYRILLIC_KEYSYMS;

pub const XK_BACKSPACE: u32 = 0xff08;
pub const XK_TAB: u32 = 0xff09;
pub const XK_RETURN: u32 = 0xff0d;
pub const XK_ESCAPE: u32 = 0xff1b;
pub const XK_DELETE: u32 = 0xffff;
pub const XK_KP_DELETE: u32 = 0xff9f;
pub const XK_HOME: u32 = 0xff50;
pub const XK_LEFT: u32 = 0xff51;
pub const XK_UP: u32 = 0xff52;
pub const XK_RIGHT: u32 = 0xff53;
pub const XK_DOWN: u32 = 0xff54;
pub const XK_PRIOR: u32 = 0xff55;
pub const XK_NEXT: u32 = 0xff56;
pub const XK_END: u32 = 0xff57;
pub const XK_INSERT: u32 = 0xff63;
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

/// High-level editing action derived from a keysym and modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    None,
    Insert(char),
    Backspace,
    Delete,
    DeleteWordBackward,
    DeleteWordForward,
    MoveLeft { extend: bool },
    MoveRight { extend: bool },
    WordLeft { extend: bool },
    WordRight { extend: bool },
    MoveUp { extend: bool },
    MoveDown { extend: bool },
    Home { extend: bool, buffer: bool },
    End { extend: bool, buffer: bool },
    PageUp { extend: bool },
    PageDown { extend: bool },
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    Newline,
    NextField,
    PrevField,
    Escape,
    Start,
}

/// Map Ctrl+letter for both Latin and Russian layout letters to a Latin
/// shortcut key, so Ctrl+C works on the Russian layout too.
fn shortcut_letter(keysym: u32) -> Option<char> {
    let c = keysym_to_char(keysym)?.to_lowercase().next()?;
    let latin = match c {
        'a' | 'ф' => 'a',
        'c' | 'с' => 'c',
        'v' | 'м' => 'v',
        'x' | 'ч' => 'x',
        'y' | 'н' => 'y',
        'z' | 'я' => 'z',
        'b' | 'и' => 'b',
        'd' | 'в' => 'd',
        'e' | 'у' => 'e',
        'f' | 'а' => 'f',
        'g' | 'п' => 'g',
        'h' | 'р' => 'h',
        'i' | 'ш' => 'i',
        'j' | 'о' => 'j',
        'k' | 'л' => 'k',
        'l' | 'д' => 'l',
        'm' | 'ь' => 'm',
        'n' | 'т' => 'n',
        'o' | 'щ' => 'o',
        'p' | 'з' => 'p',
        'q' | 'й' => 'q',
        'r' | 'к' => 'r',
        's' | 'ы' => 's',
        't' | 'е' => 't',
        'u' | 'г' => 'u',
        'w' | 'ц' => 'w',
        _ => return Some(c),
    };
    Some(latin)
}

/// Pure key mapping: keysym + modifiers + field kind -> editing action.
/// Printable insertion only happens without Ctrl/Alt/Super; unknown Ctrl/Alt
/// combinations return `None` and never leak letters into the text.
pub fn key_action(
    keysym: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
    super_key: bool,
    multiline: bool,
) -> KeyAction {
    if keysym == XK_ESCAPE {
        return KeyAction::Escape;
    }
    if alt || super_key {
        return KeyAction::None;
    }
    if keysym == XK_TAB {
        return if shift {
            KeyAction::PrevField
        } else {
            KeyAction::NextField
        };
    }
    if matches!(keysym, XK_RETURN | XK_KP_ENTER) {
        if ctrl {
            return KeyAction::Start;
        }
        return if multiline {
            KeyAction::Newline
        } else {
            KeyAction::NextField
        };
    }
    if ctrl {
        if keysym == XK_INSERT {
            return KeyAction::Copy;
        }
        if keysym == XK_LEFT {
            return KeyAction::WordLeft { extend: shift };
        }
        if keysym == XK_RIGHT {
            return KeyAction::WordRight { extend: shift };
        }
        if keysym == XK_HOME {
            return KeyAction::Home {
                extend: shift,
                buffer: true,
            };
        }
        if keysym == XK_END {
            return KeyAction::End {
                extend: shift,
                buffer: true,
            };
        }
        if keysym == XK_BACKSPACE {
            return KeyAction::DeleteWordBackward;
        }
        if matches!(keysym, XK_DELETE | XK_KP_DELETE) {
            return KeyAction::DeleteWordForward;
        }
        if let Some(letter) = shortcut_letter(keysym) {
            return match letter {
                'a' => KeyAction::SelectAll,
                'c' => KeyAction::Copy,
                'x' => KeyAction::Cut,
                'v' => KeyAction::Paste,
                'z' => {
                    if shift {
                        KeyAction::Redo
                    } else {
                        KeyAction::Undo
                    }
                }
                'y' => KeyAction::Redo,
                _ => KeyAction::None,
            };
        }
        return KeyAction::None;
    }
    // Shift+Insert / Shift+Delete aliases (without Ctrl).
    if shift && keysym == XK_INSERT {
        return KeyAction::Paste;
    }
    if shift && matches!(keysym, XK_DELETE | XK_KP_DELETE) {
        return KeyAction::Cut;
    }
    match keysym {
        XK_BACKSPACE => KeyAction::Backspace,
        XK_DELETE | XK_KP_DELETE => KeyAction::Delete,
        XK_LEFT => KeyAction::MoveLeft { extend: shift },
        XK_RIGHT => KeyAction::MoveRight { extend: shift },
        XK_HOME => KeyAction::Home {
            extend: shift,
            buffer: false,
        },
        XK_END => KeyAction::End {
            extend: shift,
            buffer: false,
        },
        XK_UP if multiline => KeyAction::MoveUp { extend: shift },
        XK_DOWN if multiline => KeyAction::MoveDown { extend: shift },
        XK_PRIOR if multiline => KeyAction::PageUp { extend: shift },
        XK_NEXT if multiline => KeyAction::PageDown { extend: shift },
        _ => match keysym_to_char(keysym) {
            Some(ch) if !ch.is_control() => KeyAction::Insert(ch),
            _ => KeyAction::None,
        },
    }
}

/// Effective keyboard state used to resolve keysyms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyState {
    pub shift: bool,
    pub caps: bool,
    pub ctrl: bool,
    /// Effective XKB layout group (0-based).
    pub group: usize,
    pub alt: bool,
    pub super_key: bool,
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

/// Convert an X11 key press into a canonical GNOME accelerator.
///
/// The key name is resolved from layout group 0 (physical Latin key) with
/// Shift/Caps ignored, so the current Russian/other layout does not affect the
/// result; modifiers come from the raw X11 state mask.
pub fn hotkey_from_keypress(
    keymap: &Keymap,
    keycode: u8,
    x11_state: u16,
) -> Result<Option<String>, String> {
    let state = KeyState {
        shift: false,
        caps: false,
        ctrl: false,
        group: 0,
        alt: false,
        super_key: false,
    };
    let keysym = keymap.keysym_with(keycode, state);
    send_to_claude::hotkey::hotkey_from_keysym(keysym, x11_state)
}

/// Simple UTF-8 text buffer with a byte-offset cursor and selection anchor
/// (always on char boundaries), plus bounded undo/redo history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    pub text: String,
    /// Active cursor byte index in `text`.
    pub cursor: usize,
    /// Selection anchor byte index in `text`; selection is anchor..cursor.
    pub anchor: usize,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    coalesce_typing: bool,
}

pub const MAX_UNDO: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

fn clamp_index(text: &str, idx: usize) -> usize {
    let mut i = idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn prev_boundary_in(text: &str, idx: usize) -> usize {
    let mut i = clamp_index(text, idx).saturating_sub(1);
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_boundary_in(text: &str, idx: usize) -> usize {
    let i = clamp_index(text, idx);
    let mut j = i + 1;
    while j < text.len() && !text.is_char_boundary(j) {
        j += 1;
    }
    j.min(text.len())
}

fn char_before(text: &str, idx: usize) -> Option<(usize, char)> {
    let i = clamp_index(text, idx);
    if i == 0 {
        return None;
    }
    let p = prev_boundary_in(text, i);
    text[p..i].chars().next().map(|c| (p, c))
}

fn char_at(text: &str, idx: usize) -> Option<char> {
    let i = clamp_index(text, idx);
    text[i..].chars().next()
}

/// Word characters: Unicode letters/digits and underscore (includes Cyrillic).
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte offset of the nearest char boundary in `text` to horizontal position
/// `x` measured from the start of `text`.
pub fn nearest_boundary<F: Fn(&str) -> f32>(text: &str, x: f32, measure: &F) -> usize {
    let mut best = 0usize;
    let mut best_dist = f32::MAX;
    for (idx, _) in text.char_indices() {
        let d = (measure(&text[..idx]) - x).abs();
        if d < best_dist {
            best_dist = d;
            best = idx;
        }
    }
    let end_w = measure(text);
    if (end_w - x).abs() < best_dist {
        best = text.len();
    }
    best
}

/// O(n) equivalent of `nearest_boundary` using per-character advances.
/// Font drawing advances glyph-by-glyph, so cumulative advances match rendered
/// positions and avoid re-measuring every prefix (O(n^2)).
pub fn nearest_boundary_advances<F: Fn(char) -> f32>(text: &str, x: f32, advance: &F) -> usize {
    let mut best = 0usize;
    let mut best_dist = (0.0 - x).abs();
    let mut cursor_x = 0.0f32;
    for (idx, ch) in text.char_indices() {
        cursor_x += advance(ch);
        let d = (cursor_x - x).abs();
        if d < best_dist {
            best_dist = d;
            best = idx + ch.len_utf8();
        }
    }
    best
}

/// Cumulative advance width of `text` using per-character advances.
pub fn advance_width<F: Fn(char) -> f32>(text: &str, advance: &F) -> f32 {
    text.chars().map(advance).sum()
}

/// Collapse consecutive items matching `is_coalesced` to the last item in each
/// run, preserving the order of all other events.
pub fn coalesce_consecutive<T>(batch: Vec<T>, is_coalesced: impl Fn(&T) -> bool) -> Vec<T> {
    let mut events: Vec<T> = Vec::with_capacity(batch.len());
    for ev in batch {
        if is_coalesced(&ev) && events.last().is_some_and(&is_coalesced) {
            if let Some(last) = events.last_mut() {
                *last = ev;
            }
        } else {
            events.push(ev);
        }
    }
    events
}

/// Word range containing `idx` (or immediately preceding it). Returns None
/// when the click is not on/adjacent to a word character.
pub fn word_range_at(text: &str, idx: usize) -> Option<(usize, usize)> {
    let idx = clamp_index(text, idx);
    let mut pos = None;
    if let Some(c) = char_at(text, idx) {
        if is_word_char(c) {
            pos = Some((idx, c.len_utf8()));
        }
    }
    if pos.is_none() {
        if let Some((p, c)) = char_before(text, idx) {
            if is_word_char(c) {
                pos = Some((p, c.len_utf8()));
            }
        }
    }
    let (pos, len) = pos?;
    let mut start = pos;
    while let Some((p, c)) = char_before(text, start) {
        if is_word_char(c) {
            start = p;
        } else {
            break;
        }
    }
    let mut end = pos + len;
    while let Some(c) = char_at(text, end) {
        if is_word_char(c) {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    Some((start, end))
}

/// Start of the previous (or current) word for Ctrl+Left / Ctrl+Backspace.
pub fn word_left_boundary(text: &str, idx: usize) -> usize {
    let mut i = clamp_index(text, idx);
    while let Some((p, c)) = char_before(text, i) {
        if !is_word_char(c) {
            i = p;
        } else {
            break;
        }
    }
    while let Some((p, c)) = char_before(text, i) {
        if is_word_char(c) {
            i = p;
        } else {
            break;
        }
    }
    i
}

/// End of the next (or current) word for Ctrl+Right / Ctrl+Delete.
pub fn word_right_boundary(text: &str, idx: usize) -> usize {
    let mut i = clamp_index(text, idx);
    while let Some(c) = char_at(text, i) {
        if !is_word_char(c) {
            i += c.len_utf8();
        } else {
            break;
        }
    }
    while let Some(c) = char_at(text, i) {
        if is_word_char(c) {
            i += c.len_utf8();
        } else {
            break;
        }
    }
    i
}

fn line_start_at(text: &str, idx: usize) -> usize {
    let i = clamp_index(text, idx);
    text[..i].rfind('\n').map(|p| p + 1).unwrap_or(0)
}

fn line_end_at(text: &str, idx: usize) -> usize {
    let i = clamp_index(text, idx);
    text[i..].find('\n').map(|p| i + p).unwrap_or(text.len())
}

impl TextEdit {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            anchor: cursor,
            undo: Vec::new(),
            redo: Vec::new(),
            coalesce_typing: false,
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.undo.clear();
        self.redo.clear();
        self.coalesce_typing = false;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn clamp_cursor(&mut self) {
        self.cursor = clamp_index(&self.text, self.cursor);
        self.anchor = clamp_index(&self.text, self.anchor);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, snap: Snapshot) {
        self.text = snap.text;
        self.cursor = snap.cursor;
        self.anchor = snap.anchor;
        self.clamp_cursor();
    }

    fn push_undo(&mut self) {
        self.clamp_cursor();
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(self.snapshot());
        self.redo.clear();
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let a = clamp_index(&self.text, self.anchor);
        let c = clamp_index(&self.text, self.cursor);
        if a < c {
            Some((a, c))
        } else if c < a {
            Some((c, a))
        } else {
            None
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    pub fn selection_text(&self) -> Option<&str> {
        let (a, b) = self.selection_range()?;
        Some(&self.text[a..b])
    }

    pub fn select_all(&mut self) {
        self.clamp_cursor();
        self.anchor = 0;
        self.cursor = self.text.len();
        self.coalesce_typing = false;
    }

    #[allow(dead_code)]
    pub fn clear_selection(&mut self) {
        self.clamp_cursor();
        self.anchor = self.cursor;
        self.coalesce_typing = false;
    }

    /// Set the active cursor. With `extend`, the existing anchor is kept
    /// (Shift+click / drag); otherwise selection is cleared.
    pub fn set_cursor(&mut self, idx: usize, extend: bool) {
        self.clamp_cursor();
        let idx = clamp_index(&self.text, idx);
        self.cursor = idx;
        if !extend {
            self.anchor = idx;
        }
        self.coalesce_typing = false;
    }

    pub fn select_word_at(&mut self, idx: usize) -> bool {
        self.clamp_cursor();
        let idx = clamp_index(&self.text, idx);
        self.coalesce_typing = false;
        if let Some((a, b)) = word_range_at(&self.text, idx) {
            self.anchor = a;
            self.cursor = b;
            true
        } else {
            self.cursor = idx;
            self.anchor = idx;
            false
        }
    }

    fn delete_selection_raw(&mut self) -> bool {
        if let Some((a, b)) = self.selection_range() {
            self.text.replace_range(a..b, "");
            self.cursor = a;
            self.anchor = a;
            true
        } else {
            false
        }
    }

    /// Delete the current selection as one undoable action.
    pub fn delete_selection(&mut self) -> bool {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if !self.has_selection() {
            return false;
        }
        self.push_undo();
        self.delete_selection_raw()
    }

    pub fn insert_char(&mut self, ch: char) -> bool {
        self.clamp_cursor();
        let had_sel = self.has_selection();
        if had_sel || !self.coalesce_typing {
            self.push_undo();
        }
        if had_sel {
            self.delete_selection_raw();
        }
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.anchor = self.cursor;
        self.coalesce_typing = true;
        true
    }

    /// Insert pasted text. Normalizes line endings and strips control chars
    /// other than newline and tab. Single-line fields get spaces for newlines.
    pub fn insert_text(&mut self, s: &str, allow_newlines: bool) -> bool {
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
            return false;
        }
        self.push_undo();
        self.delete_selection_raw();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
        self.anchor = self.cursor;
        self.coalesce_typing = false;
        true
    }

    pub fn backspace(&mut self) -> bool {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_raw();
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = prev_boundary_in(&self.text, self.cursor);
        self.push_undo();
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_raw();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = next_boundary_in(&self.text, self.cursor);
        self.push_undo();
        self.text.replace_range(self.cursor..next, "");
        true
    }

    pub fn delete_word_backward(&mut self) -> bool {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_raw();
        }
        let target = word_left_boundary(&self.text, self.cursor);
        if target == self.cursor {
            return false;
        }
        self.push_undo();
        self.text.replace_range(target..self.cursor, "");
        self.cursor = target;
        self.anchor = target;
        true
    }

    pub fn delete_word_forward(&mut self) -> bool {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_raw();
        }
        let target = word_right_boundary(&self.text, self.cursor);
        if target == self.cursor {
            return false;
        }
        self.push_undo();
        self.text.replace_range(self.cursor..target, "");
        true
    }

    pub fn undo(&mut self) -> bool {
        self.coalesce_typing = false;
        let Some(snap) = self.undo.pop() else {
            return false;
        };
        let cur = self.snapshot();
        if self.redo.len() >= MAX_UNDO {
            self.redo.remove(0);
        }
        self.redo.push(cur);
        self.restore(snap);
        true
    }

    pub fn redo(&mut self) -> bool {
        self.coalesce_typing = false;
        let Some(snap) = self.redo.pop() else {
            return false;
        };
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(self.snapshot());
        self.restore(snap);
        true
    }

    #[allow(dead_code)]
    pub fn move_left(&mut self) {
        self.move_left_ext(false);
    }

    pub fn move_left_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if !extend {
            if let Some((a, _)) = self.selection_range() {
                self.cursor = a;
                self.anchor = a;
                return;
            }
            if self.cursor > 0 {
                self.cursor = prev_boundary_in(&self.text, self.cursor);
            }
            self.anchor = self.cursor;
        } else if self.cursor > 0 {
            self.cursor = prev_boundary_in(&self.text, self.cursor);
        }
    }

    #[allow(dead_code)]
    pub fn move_right(&mut self) {
        self.move_right_ext(false);
    }

    pub fn move_right_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if !extend {
            if let Some((_, b)) = self.selection_range() {
                self.cursor = b;
                self.anchor = b;
                return;
            }
            if self.cursor < self.text.len() {
                self.cursor = next_boundary_in(&self.text, self.cursor);
            }
            self.anchor = self.cursor;
        } else if self.cursor < self.text.len() {
            self.cursor = next_boundary_in(&self.text, self.cursor);
        }
    }

    pub fn move_word_left_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if !extend {
            if let Some((a, _)) = self.selection_range() {
                self.cursor = a;
                self.anchor = a;
                return;
            }
            self.cursor = word_left_boundary(&self.text, self.cursor);
            self.anchor = self.cursor;
        } else {
            self.cursor = word_left_boundary(&self.text, self.cursor);
        }
    }

    pub fn move_word_right_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        if !extend {
            if let Some((_, b)) = self.selection_range() {
                self.cursor = b;
                self.anchor = b;
                return;
            }
            self.cursor = word_right_boundary(&self.text, self.cursor);
            self.anchor = self.cursor;
        } else {
            self.cursor = word_right_boundary(&self.text, self.cursor);
        }
    }

    #[allow(dead_code)]
    pub fn move_home(&mut self) {
        self.move_home_ext(false);
    }

    pub fn move_home_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        let target = line_start_at(&self.text, self.cursor);
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
    }

    #[allow(dead_code)]
    pub fn move_end(&mut self) {
        self.move_end_ext(false);
    }

    pub fn move_end_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        let target = line_end_at(&self.text, self.cursor);
        self.cursor = target;
        if !extend {
            self.anchor = target;
        }
    }

    pub fn move_buffer_start_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        self.cursor = 0;
        if !extend {
            self.anchor = 0;
        }
    }

    pub fn move_buffer_end_ext(&mut self, extend: bool) {
        self.clamp_cursor();
        self.coalesce_typing = false;
        self.cursor = self.text.len();
        if !extend {
            self.anchor = self.cursor;
        }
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

/// O(n) soft-wrap using per-character advances. Produces the same byte-range
/// lines as `wrap_lines` when advances are additive (as in `Fonts::measure`).
pub fn wrap_lines_advances<F: Fn(char) -> f32>(
    text: &str,
    max_width: f32,
    advance: &F,
) -> Vec<WrapLine> {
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
        let chars: Vec<(usize, char)> = para.char_indices().collect();
        let n = chars.len();
        let mut prefix = Vec::with_capacity(n + 1);
        prefix.push(0.0f32);
        for &(_, ch) in &chars {
            let prev = *prefix.last().unwrap_or(&0.0);
            prefix.push(prev + advance(ch));
        }
        let mut line_start_ci = 0usize;
        let mut line_start_byte = para_start;
        let mut last_space: Option<(usize, usize)> = None;
        for ci in 0..n {
            let (rel, ch) = chars[ci];
            let abs = para_start + rel;
            let next = abs + ch.len_utf8();
            if prefix[ci + 1] - prefix[line_start_ci] > max_width {
                if let Some((sp_i, sp_next)) = last_space {
                    let sp_abs = para_start + chars[sp_i].0;
                    if sp_abs > line_start_byte {
                        lines.push(WrapLine {
                            start: line_start_byte,
                            end: sp_abs,
                        });
                        line_start_ci = sp_next;
                        line_start_byte = if sp_next < n {
                            para_start + chars[sp_next].0
                        } else {
                            para_end
                        };
                        last_space = None;
                    }
                }
                if abs > line_start_byte && prefix[ci + 1] - prefix[line_start_ci] > max_width {
                    lines.push(WrapLine {
                        start: line_start_byte,
                        end: abs,
                    });
                    if ch == ' ' {
                        line_start_ci = ci + 1;
                        line_start_byte = next;
                    } else {
                        line_start_ci = ci;
                        line_start_byte = abs;
                    }
                    last_space = None;
                    continue;
                }
            }
            if ch == ' ' {
                last_space = Some((ci, ci + 1));
            }
        }
        let end = para_end.max(line_start_byte);
        lines.push(WrapLine {
            start: line_start_byte,
            end,
        });
        para_start = para_end + 1;
    }
    lines
}

/// Index of the wrapped line containing `cursor` (cursor at the end of a
/// line stays on that line; gap positions map to the following line).
pub fn wrap_line_index(lines: &[WrapLine], cursor: usize) -> usize {
    for (i, l) in lines.iter().enumerate() {
        if cursor <= l.end {
            return i;
        }
    }
    lines.len().saturating_sub(1)
}

/// Move the cursor vertically by `steps` visual lines, preserving the desired
/// horizontal column in `goal` across consecutive moves for soft-wrapped text.
/// `extend` keeps the selection anchor.
pub fn move_cursor_vertical_steps<F: Fn(&str) -> f32>(
    edit: &mut TextEdit,
    dir: i32,
    steps: usize,
    max_width: f32,
    measure: &F,
    goal: &mut Option<f32>,
    extend: bool,
) -> bool {
    edit.clamp_cursor();
    let lines = wrap_lines(&edit.text, max_width, measure);
    if lines.is_empty() {
        return false;
    }
    let idx = wrap_line_index(&lines, edit.cursor);
    let cur = lines[idx];
    let x = match *goal {
        Some(x) => x,
        None => {
            let local = edit.cursor.clamp(cur.start, cur.end);
            let x = measure(&edit.text[cur.start..local]);
            *goal = Some(x);
            x
        }
    };
    let delta = dir * steps.max(1) as i32;
    let target = (idx as i32 + delta).clamp(0, lines.len() as i32 - 1) as usize;
    if target == idx {
        return false;
    }
    let tl = lines[target];
    let local = nearest_boundary(&edit.text[tl.start..tl.end], x, measure);
    let new_cursor = tl.start + local;
    edit.cursor = new_cursor;
    if !extend {
        edit.anchor = new_cursor;
    }
    edit.coalesce_typing = false;
    true
}

/// Move the cursor one visual line up or down, preserving the approximate
/// horizontal offset. Returns true if the cursor moved.
#[allow(dead_code)]
pub fn move_cursor_vertical<F: Fn(&str) -> f32>(
    edit: &mut TextEdit,
    dir: i32,
    max_width: f32,
    measure: &F,
) -> bool {
    let mut goal = None;
    move_cursor_vertical_steps(edit, dir, 1, max_width, measure, &mut goal, false)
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
            ..KeyState::default()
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
    fn hotkey_conversion_uses_group_zero_and_raw_masks() {
        let mut syms = vec![0u32; 10 * 3];
        let row = 10; // keycode 38 with min 37
        syms[row..row + 4].copy_from_slice(&[0x61, 0x41, 0x06c6, 0x06e6]);
        let km = Keymap::from_reply(37, 10, &syms);
        // Even with Russian group active in XKB, group 0 key 'a' is used.
        assert_eq!(
            hotkey_from_keypress(&km, 38, 64 | 1).unwrap(),
            Some("<Shift><Super>a".to_string())
        );
        // Ctrl+Alt punctuation/digit physical key.
        assert_eq!(
            hotkey_from_keypress(&km, 38, 4 | 8).unwrap(),
            Some("<Control><Alt>a".to_string())
        );
        // Shift-only is rejected; modifier-only keycode (no symbol) waits.
        assert!(hotkey_from_keypress(&km, 38, 1).is_err());
        assert_eq!(hotkey_from_keypress(&km, 40, 64).unwrap(), None);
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

    fn key(ks: u32, ctrl: bool, shift: bool, multi: bool) -> KeyAction {
        key_action(ks, ctrl, shift, false, false, multi)
    }

    #[test]
    fn selection_and_editing_replace() {
        let mut e = TextEdit::new("hello world");
        e.set_cursor(2, false);
        e.set_cursor(5, true);
        assert_eq!(e.selection_range(), Some((2, 5)));
        assert_eq!(e.selection_text(), Some("llo"));
        assert!(e.insert_char('X'));
        assert_eq!(e.text(), "heX world");
        assert_eq!(e.cursor, 3);
        assert!(!e.has_selection());

        e.select_all();
        assert_eq!(e.selection_text(), Some("heX world"));
        assert!(e.backspace());
        assert_eq!(e.text(), "");
        assert_eq!(e.cursor, 0);

        e.insert_text("abcdef", true);
        e.set_cursor(1, false);
        e.set_cursor(4, true);
        assert!(e.delete_forward());
        assert_eq!(e.text(), "aef");
        assert_eq!(e.cursor, 1);

        e.set_cursor(0, false);
        e.set_cursor(3, true);
        assert!(e.delete_selection());
        assert_eq!(e.text(), "");
        // No selection: cut/delete is a no-op and does not push undo.
        assert!(!e.delete_selection());
        assert!(e.undo());
        assert_eq!(e.text(), "aef");
    }

    #[test]
    fn shift_selection_movement_and_collapse() {
        let mut e = TextEdit::new("one two");
        e.set_cursor(4, false); // before 't'
        e.move_left_ext(true);
        assert_eq!(e.selection_text(), Some(" "));
        e.move_left_ext(true);
        assert_eq!(e.selection_text(), Some("e "));
        e.move_right_ext(false); // collapse to selection end, no extra move
        assert_eq!(e.cursor, 4);
        assert!(!e.has_selection());

        e.move_right();
        assert_eq!(e.cursor, 5);
        e.move_home_ext(true);
        assert_eq!(e.selection_text(), Some("one t"));
        e.move_end_ext(false);
        assert_eq!(e.cursor, 7);
        assert!(!e.has_selection());

        e.move_buffer_start_ext(true);
        assert_eq!(e.selection_text(), Some("one two"));
        e.move_buffer_start_ext(false);
        assert_eq!(e.cursor, 0);
        assert!(!e.has_selection());
    }

    #[test]
    fn word_movement_and_deletion_unicode() {
        let mut e = TextEdit::new("foo_bar, привет мир!");
        e.set_cursor(0, false);
        e.move_word_right_ext(false);
        assert_eq!(e.cursor, 7); // after foo_bar
        assert_eq!(&e.text()[e.cursor..], ", привет мир!");
        e.move_word_right_ext(false);
        assert_eq!(&e.text()[e.cursor..], " мир!");
        e.move_word_right_ext(false);
        assert_eq!(&e.text()[e.cursor..], "!");
        e.move_word_left_ext(false);
        assert_eq!(&e.text()[e.cursor..], "мир!");
        e.move_word_left_ext(false);
        assert_eq!(&e.text()[e.cursor..], "привет мир!");
        e.move_word_left_ext(false);
        assert_eq!(e.cursor, 0);
        e.set_cursor(7, false);
        e.move_word_left_ext(true);
        assert_eq!(e.selection_text(), Some("foo_bar"));
        e.move_word_left_ext(false); // collapse to selection start
        assert_eq!(e.cursor, 0);

        let mut d = TextEdit::new("one two three");
        d.set_cursor(d.text().len(), false);
        assert!(d.delete_word_backward());
        assert_eq!(d.text(), "one two ");
        assert!(d.delete_word_backward());
        assert_eq!(d.text(), "one ");
        d.set_cursor(0, false);
        assert!(d.delete_word_forward());
        assert_eq!(d.text(), " ");

        let mut c = TextEdit::new("Привет_мир, тест");
        c.set_cursor(0, false);
        assert!(c.delete_word_forward());
        assert_eq!(c.text(), ", тест");
    }

    #[test]
    fn home_end_line_vs_buffer() {
        let mut e = TextEdit::new("one\ntwo\nthree");
        let len = e.text().len();
        e.set_cursor(len, false);
        e.move_home_ext(false);
        assert_eq!(e.cursor, 8);
        e.move_end_ext(false);
        assert_eq!(e.cursor, len);
        e.move_buffer_start_ext(false);
        assert_eq!(e.cursor, 0);
        e.move_end_ext(false);
        assert_eq!(e.cursor, 3);
        e.move_buffer_end_ext(false);
        assert_eq!(e.cursor, len);
    }

    #[test]
    fn double_click_word_range() {
        assert_eq!(word_range_at("foo_bar, привет", 2), Some((0, 7)));
        assert_eq!(word_range_at("foo_bar, привет", 7), Some((0, 7)));
        assert_eq!(word_range_at("foo_bar, привет", 9), Some((9, 21)));
        assert_eq!(word_range_at("foo  bar", 4), None);
        let mut e = TextEdit::new("hello мир!");
        assert!(e.select_word_at(7));
        assert_eq!(e.selection_text(), Some("мир"));
    }

    #[test]
    fn nearest_boundary_uses_actual_measure() {
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        assert_eq!(nearest_boundary("abcdef", -50.0, &measure), 0);
        assert_eq!(nearest_boundary("abcdef", 4.0, &measure), 0);
        assert_eq!(nearest_boundary("abcdef", 6.0, &measure), 1);
        assert_eq!(nearest_boundary("abcdef", 29.0, &measure), 3);
        assert_eq!(nearest_boundary("abcdef", 100.0, &measure), 6);
    }

    #[test]
    fn coalesce_preserves_non_motion_order() {
        let is_motion = |v: &u32| *v >= 100;
        let out = coalesce_consecutive(vec![1, 100, 101, 102, 2, 3, 200, 201, 4], is_motion);
        assert_eq!(out, vec![1, 102, 2, 3, 201, 4]);
        assert_eq!(coalesce_consecutive(vec![100, 101], is_motion), vec![101]);
        assert_eq!(coalesce_consecutive(Vec::<u32>::new(), is_motion), vec![]);
    }

    #[test]
    fn fast_measure_helpers_match_quadratic_versions() {
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        let advance = |_ch: char| 10.0f32;
        for sample in ["abcdef", "привет мир", "a  b   c", "", "abc\ndef"] {
            for x in [-100.0, -5.0, 0.0, 4.0, 6.0, 25.0, 29.0, 60.0, 200.0] {
                assert_eq!(
                    nearest_boundary_advances(sample, x, &advance),
                    nearest_boundary(sample, x, &measure),
                    "sample={sample:?} x={x}"
                );
            }
        }
        let samples = [
            "abcdef ghijkl",
            "one\n\ntwo",
            "aaa bbb ccc ddd eee fff ggg",
            "  leading and   multiple   spaces  ",
            "привет мир тест длинная строка",
            "a\n\n\nb c",
            "supercalifragilistic",
        ];
        for text in samples {
            for width in [0.0, 20.0, 45.0, 60.0, 100.0, 1000.0] {
                assert_eq!(
                    wrap_lines_advances(text, width, &advance),
                    wrap_lines(text, width, &measure),
                    "text={text:?} width={width}"
                );
            }
        }
    }

    #[test]
    fn vertical_movement_preserves_desired_column() {
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        let mut e = TextEdit::new("abcdef\nab\nabcdef");
        e.set_cursor(5, false);
        let mut goal = None;
        assert!(move_cursor_vertical_steps(
            &mut e, 1, 1, 100.0, &measure, &mut goal, false
        ));
        assert_eq!(e.cursor, 9); // clamped to end of short line "ab"
        assert!(move_cursor_vertical_steps(
            &mut e, 1, 1, 100.0, &measure, &mut goal, false
        ));
        assert_eq!(e.cursor, 15); // column 5 restored on "abcdef"
        assert!(move_cursor_vertical_steps(
            &mut e, -1, 1, 100.0, &measure, &mut goal, false
        ));
        assert_eq!(e.cursor, 9);
        assert!(move_cursor_vertical_steps(
            &mut e, -1, 1, 100.0, &measure, &mut goal, false
        ));
        assert_eq!(e.cursor, 5);
        // Extension keeps the anchor.
        e.set_cursor(2, false);
        let mut goal2 = None;
        assert!(move_cursor_vertical_steps(
            &mut e, 1, 1, 100.0, &measure, &mut goal2, true
        ));
        assert_eq!(e.selection_range(), Some((2, 9)));
        // Page steps move multiple lines and clamp to bounds.
        let mut p = TextEdit::new("a\nb\nc\nd\ne");
        p.set_cursor(0, false);
        let mut g = None;
        assert!(move_cursor_vertical_steps(
            &mut p, 1, 3, 100.0, &measure, &mut g, false
        ));
        assert_eq!(p.cursor, 6); // line "d" start
        let mut g2 = None;
        assert!(move_cursor_vertical_steps(
            &mut p, 1, 10, 100.0, &measure, &mut g2, false
        ));
        assert_eq!(p.cursor, 8); // last line "e"
    }

    #[test]
    fn undo_redo_restores_text_and_selection() {
        let mut e = TextEdit::new("");
        e.insert_char('a');
        e.insert_char('b');
        assert_eq!(e.text(), "ab");
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(e.redo());
        assert_eq!(e.text(), "ab");
        assert!(!e.redo());

        e.insert_text("cd", true); // separate paste step
        assert_eq!(e.text(), "abcd");
        e.set_cursor(1, false);
        e.set_cursor(3, true); // "bc"
        assert_eq!(e.selection_text(), Some("bc"));
        e.insert_char('X');
        assert_eq!(e.text(), "aXd");
        assert!(e.undo());
        assert_eq!(e.text(), "abcd");
        assert_eq!(e.cursor, 3);
        assert_eq!(e.anchor, 1);
        assert_eq!(e.selection_text(), Some("bc"));
        assert!(e.redo());
        assert_eq!(e.text(), "aXd");

        // Selection-only actions and copy-like reads do not push undo.
        e.select_all();
        e.move_left();
        assert!(e.undo());
        assert_eq!(e.text(), "abcd");

        // Undo stack is bounded to MAX_UNDO.
        let mut b = TextEdit::new("");
        for i in 0..(MAX_UNDO + 5) {
            b.insert_text(&format!("{}", i % 10), true);
        }
        let mut undos = 0;
        while b.undo() {
            undos += 1;
        }
        assert_eq!(undos, MAX_UNDO);
    }

    #[test]
    fn key_action_shortcuts_and_modifiers() {
        // Ctrl+A/C/X/V/Z/Y and aliases.
        assert_eq!(key(0x61, true, false, false), KeyAction::SelectAll);
        assert_eq!(key(0x63, true, false, false), KeyAction::Copy);
        assert_eq!(key(0x78, true, false, false), KeyAction::Cut);
        assert_eq!(key(0x76, true, false, false), KeyAction::Paste);
        assert_eq!(key(0x7a, true, false, false), KeyAction::Undo);
        assert_eq!(key(0x7a, true, true, false), KeyAction::Redo);
        assert_eq!(key(0x79, true, false, false), KeyAction::Redo);
        assert_eq!(key(0xff63, true, false, false), KeyAction::Copy);
        assert_eq!(key(0xff63, false, true, false), KeyAction::Paste);
        assert_eq!(key(0xffff, false, true, false), KeyAction::Cut);
        // Russian layout Ctrl+С/Ч/М/Я/Н map to the same shortcuts.
        assert_eq!(key(0x0100_0441, true, false, false), KeyAction::Copy);
        assert_eq!(key(0x0100_0447, true, false, false), KeyAction::Cut);
        assert_eq!(key(0x0100_043c, true, false, false), KeyAction::Paste);
        assert_eq!(key(0x0100_044f, true, false, false), KeyAction::Undo);
        assert_eq!(key(0x0100_043d, true, false, false), KeyAction::Redo);
        // Unhandled Ctrl/Alt/Super combos never insert printable letters.
        assert_eq!(key(0x62, true, false, false), KeyAction::None);
        assert_eq!(
            key_action(0x63, false, false, true, false, false),
            KeyAction::None
        );
        assert_eq!(
            key_action(0x63, false, false, false, true, false),
            KeyAction::None
        );
        assert_eq!(
            key_action(0x63, true, false, true, false, false),
            KeyAction::None
        );
        // Plain typing and shifted typing.
        assert_eq!(key(0x61, false, false, false), KeyAction::Insert('a'));
        assert_eq!(key(0x41, false, true, false), KeyAction::Insert('A'));
        // Navigation and selection.
        assert_eq!(
            key(0xff51, false, false, false),
            KeyAction::MoveLeft { extend: false }
        );
        assert_eq!(
            key(0xff51, false, true, false),
            KeyAction::MoveLeft { extend: true }
        );
        assert_eq!(
            key(0xff51, true, false, false),
            KeyAction::WordLeft { extend: false }
        );
        assert_eq!(
            key(0xff53, true, true, false),
            KeyAction::WordRight { extend: true }
        );
        assert_eq!(
            key(0xff50, false, false, false),
            KeyAction::Home {
                extend: false,
                buffer: false
            }
        );
        assert_eq!(
            key(0xff50, true, true, false),
            KeyAction::Home {
                extend: true,
                buffer: true
            }
        );
        assert_eq!(
            key(0xff57, true, false, false),
            KeyAction::End {
                extend: false,
                buffer: true
            }
        );
        assert_eq!(
            key(0xff08, true, false, false),
            KeyAction::DeleteWordBackward
        );
        assert_eq!(
            key(0xff9f, true, false, false),
            KeyAction::DeleteWordForward
        );
        assert_eq!(
            key(0xff51, false, false, true),
            KeyAction::MoveLeft { extend: false }
        );
        assert_eq!(
            key(0xff52, false, true, true),
            KeyAction::MoveUp { extend: true }
        );
        assert_eq!(key(0xff52, false, true, false), KeyAction::None);
        assert_eq!(
            key(0xff55, false, true, true),
            KeyAction::PageUp { extend: true }
        );
        assert_eq!(key(0xff56, false, false, false), KeyAction::None);
        // Enter/Tab/Escape semantics.
        assert_eq!(key(0xff0d, false, false, true), KeyAction::Newline);
        assert_eq!(key(0xff0d, false, false, false), KeyAction::NextField);
        assert_eq!(key(0xff0d, true, false, false), KeyAction::Start);
        assert_eq!(key(0xff09, false, false, false), KeyAction::NextField);
        assert_eq!(key(0xff09, false, true, false), KeyAction::PrevField);
        assert_eq!(key(0xff1b, false, false, false), KeyAction::Escape);
    }
}
