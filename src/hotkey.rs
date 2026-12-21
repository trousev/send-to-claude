//! Configurable global hotkey via GNOME custom keybindings (gsettings).
//!
//! GNOME's global shortcuts portal does not work for unsandboxed apps, so the
//! reliable path on Ubuntu GNOME (Wayland/XWayland) is a custom keybinding in
//! `org.gnome.settings-daemon.plugins.media-keys`. This module validates and
//! canonicalizes GTK/GNOME accelerator strings, converts X11 key presses into
//! accelerators using layout group 0 (physical Latin key), resolves/builds the
//! launch command for the GIO shell-like command parser, and manages the
//! gsettings entries without touching other custom keybindings.
//!
//! Minimal pure-Rust module: all external command invocations go through
//! `std::process::Command` (never a shell), and the gsettings binary can be
//! overridden with `SEND_TO_CLAUDE_GSETTINGS` (intended for tests only).

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Schema holding the `custom-keybindings` path list.
pub const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
/// Key in [`MEDIA_KEYS_SCHEMA`] listing active custom keybinding paths.
pub const CUSTOM_KEYBINDINGS_KEY: &str = "custom-keybindings";
/// Relocatable schema for one custom keybinding path.
pub const CUSTOM_KEYBINDING_SCHEMA: &str =
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
/// Prefix of GNOME custom keybinding paths.
pub const CUSTOM_KEYBINDINGS_PREFIX: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/";
/// Name/key of our own custom keybinding.
pub const HOTKEY_NAME: &str = "send-to-claude";
/// Our fixed relocatable gsettings path (must not contain `//`).
pub const OUR_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/send-to-claude/";

const X11_SHIFT_MASK: u16 = 1;
const X11_CTRL_MASK: u16 = 4;
const X11_ALT_MASK: u16 = 8;
const X11_SUPER_MASK: u16 = 64;

// X11 keysyms.
const XK_RETURN: u32 = 0xff0d;
const XK_KP_ENTER: u32 = 0xff8d;
const XK_TAB: u32 = 0xff09;
const XK_BACKSPACE: u32 = 0xff08;
const XK_ESCAPE: u32 = 0xff1b;
const XK_DELETE: u32 = 0xffff;
const XK_INSERT: u32 = 0xff63;
const XK_HOME: u32 = 0xff50;
const XK_END: u32 = 0xff57;
const XK_PAGE_UP: u32 = 0xff55;
const XK_PAGE_DOWN: u32 = 0xff56;
const XK_UP: u32 = 0xff52;
const XK_DOWN: u32 = 0xff54;
const XK_LEFT: u32 = 0xff51;
const XK_RIGHT: u32 = 0xff53;
const XK_F1: u32 = 0xffbe;
const XK_F12: u32 = 0xffc9;
const XK_PRINT: u32 = 0xff61;
const XK_PAUSE: u32 = 0xff13;
const XK_MENU: u32 = 0xff67;

/// Canonical parsed accelerator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accelerator {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: String,
}

impl Accelerator {
    /// Canonical GNOME/GTK string: `<Control><Alt><Shift><Super>key`.
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("<Control>");
        }
        if self.alt {
            out.push_str("<Alt>");
        }
        if self.shift {
            out.push_str("<Shift>");
        }
        if self.super_key {
            out.push_str("<Super>");
        }
        out.push_str(&self.key);
        out
    }

    /// Friendly UI representation: `Ctrl+Alt+Shift+Super+Key`.
    pub fn friendly(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.super_key {
            parts.push("Super".to_string());
        }
        parts.push(friendly_key(&self.key));
        parts.join("+")
    }
}

fn friendly_key(key: &str) -> String {
    if key.chars().count() == 1 {
        return key.to_uppercase();
    }
    match key {
        "comma" => ",".to_string(),
        "period" => ".".to_string(),
        "slash" => "/".to_string(),
        "minus" => "-".to_string(),
        "equal" => "=".to_string(),
        "bracketleft" => "[".to_string(),
        "bracketright" => "]".to_string(),
        "backslash" => "\\".to_string(),
        "semicolon" => ";".to_string(),
        "apostrophe" => "'".to_string(),
        "grave" => "`".to_string(),
        "Return" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "Page_Up" => "PageUp".to_string(),
        "Page_Down" => "PageDown".to_string(),
        other => other.to_string(),
    }
}

const PUNCTUATION_KEYSYMS: &[(u32, &str)] = &[
    (0x20, "space"),
    (0x21, "exclam"),
    (0x22, "quotedbl"),
    (0x23, "numbersign"),
    (0x24, "dollar"),
    (0x25, "percent"),
    (0x26, "ampersand"),
    (0x27, "apostrophe"),
    (0x28, "parenleft"),
    (0x29, "parenright"),
    (0x2a, "asterisk"),
    (0x2b, "plus"),
    (0x2c, "comma"),
    (0x2d, "minus"),
    (0x2e, "period"),
    (0x2f, "slash"),
    (0x3a, "colon"),
    (0x3b, "semicolon"),
    (0x3c, "less"),
    (0x3d, "equal"),
    (0x3e, "greater"),
    (0x3f, "question"),
    (0x40, "at"),
    (0x5b, "bracketleft"),
    (0x5c, "backslash"),
    (0x5d, "bracketright"),
    (0x5e, "asciicircum"),
    (0x5f, "underscore"),
    (0x60, "grave"),
    (0x7b, "braceleft"),
    (0x7c, "bar"),
    (0x7d, "braceright"),
    (0x7e, "asciitilde"),
];

const SPECIAL_KEYSYMS: &[(u32, &str)] = &[
    (XK_RETURN, "Return"),
    (XK_KP_ENTER, "KP_Enter"),
    (XK_TAB, "Tab"),
    (XK_BACKSPACE, "BackSpace"),
    (XK_ESCAPE, "Escape"),
    (XK_DELETE, "Delete"),
    (XK_INSERT, "Insert"),
    (XK_HOME, "Home"),
    (XK_END, "End"),
    (XK_PAGE_UP, "Page_Up"),
    (XK_PAGE_DOWN, "Page_Down"),
    (XK_UP, "Up"),
    (XK_DOWN, "Down"),
    (XK_LEFT, "Left"),
    (XK_RIGHT, "Right"),
    (XK_F1, "F1"),
    (XK_F1 + 1, "F2"),
    (XK_F1 + 2, "F3"),
    (XK_F1 + 3, "F4"),
    (XK_F1 + 4, "F5"),
    (XK_F1 + 5, "F6"),
    (XK_F1 + 6, "F7"),
    (XK_F1 + 7, "F8"),
    (XK_F1 + 8, "F9"),
    (XK_F1 + 9, "F10"),
    (XK_F1 + 10, "F11"),
    (XK_F12, "F12"),
    (XK_PRINT, "Print"),
    (XK_PAUSE, "Pause"),
    (XK_MENU, "Menu"),
];

/// Keys that only change modifier state; the recorder keeps waiting.
fn is_modifier_keysym(keysym: u32) -> bool {
    matches!(
        keysym,
        0xffe1..=0xffe6 // Shift_L/R, Control_L/R, Caps_Lock, Shift_Lock
            | 0xffe7..=0xffee // Meta/Hyper/Alt/Super L/R
            | 0xff7f // Num_Lock
            | 0xfe03 // ISO_Level3_Shift
    )
}

fn key_name_from_keysym(keysym: u32) -> Result<Option<String>, String> {
    if keysym == 0 {
        return Ok(None);
    }
    if is_modifier_keysym(keysym) {
        return Ok(None);
    }
    if (0x61..=0x7a).contains(&keysym) || (0x41..=0x5a).contains(&keysym) {
        let ch = (keysym as u8 as char).to_ascii_lowercase();
        return Ok(Some(ch.to_string()));
    }
    if (0x30..=0x39).contains(&keysym) {
        return Ok(Some((keysym as u8 as char).to_string()));
    }
    if let Some((_, name)) = PUNCTUATION_KEYSYMS.iter().find(|(k, _)| *k == keysym) {
        return Ok(Some((*name).to_string()));
    }
    if let Some((_, name)) = SPECIAL_KEYSYMS.iter().find(|(k, _)| *k == keysym) {
        return Ok(Some((*name).to_string()));
    }
    Err(format!("Клавиша не поддерживается (keysym {keysym:#x})."))
}

fn canonical_key(input: &str) -> Result<String, String> {
    let key = input.trim();
    if key.is_empty() {
        return Err("Не указана клавиша комбинации.".into());
    }
    if key
        .chars()
        .any(|c| c.is_whitespace() || c == '<' || c == '>')
    {
        return Err(format!("Некорректная клавиша: {key}"));
    }
    if key.chars().count() == 1 {
        let ch = key.chars().next().unwrap();
        if ch.is_ascii_alphanumeric() {
            return Ok(ch.to_ascii_lowercase().to_string());
        }
    }
    let lower = key.to_ascii_lowercase();
    let f_key = if lower.len() >= 2 && lower.starts_with('f') {
        let num: u32 = lower[1..].parse().unwrap_or(0);
        if (1..=12).contains(&num) && lower[1..].chars().all(|c| c.is_ascii_digit()) {
            Some(format!("F{num}"))
        } else {
            None
        }
    } else {
        None
    };
    if let Some(f) = f_key {
        return Ok(f);
    }
    let name = match lower.as_str() {
        "return" | "enter" => "Return",
        "kp_enter" | "kpenter" => "KP_Enter",
        "space" => "space",
        "tab" => "Tab",
        "backspace" | "back_space" => "BackSpace",
        "escape" | "esc" => "Escape",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "page_up" | "pageup" | "prior" => "Page_Up",
        "page_down" | "pagedown" | "next" => "Page_Down",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "print" | "printscreen" => "Print",
        "pause" => "Pause",
        "menu" => "Menu",
        "spacebar" => "space",
        "comma" | "," => "comma",
        "period" | "." => "period",
        "slash" | "/" => "slash",
        "minus" | "-" => "minus",
        "equal" | "=" => "equal",
        "bracketleft" | "[" => "bracketleft",
        "bracketright" | "]" => "bracketright",
        "backslash" | "\\" => "backslash",
        "semicolon" | ";" => "semicolon",
        "apostrophe" | "'" => "apostrophe",
        "grave" | "`" => "grave",
        "exclam" => "exclam",
        "quotedbl" => "quotedbl",
        "numbersign" => "numbersign",
        "dollar" => "dollar",
        "percent" => "percent",
        "ampersand" => "ampersand",
        "parenleft" => "parenleft",
        "parenright" => "parenright",
        "asterisk" => "asterisk",
        "plus" => "plus",
        "colon" => "colon",
        "less" => "less",
        "greater" => "greater",
        "question" => "question",
        "at" => "at",
        "asciicircum" => "asciicircum",
        "underscore" => "underscore",
        "braceleft" => "braceleft",
        "bar" => "bar",
        "braceright" => "braceright",
        "asciitilde" => "asciitilde",
        _ => return Err(format!("Некорректная клавиша: {key}")),
    };
    Ok(name.to_string())
}

/// Parse and validate a GNOME/GTK accelerator string.
///
/// Accepted modifier names (case-insensitive): `<Control>`/`<Ctrl>`/`<Primary>`,
/// `<Alt>`, `<Shift>`, `<Super>`. At least one of Ctrl/Alt/Super is required
/// (Shift alone is rejected). `<Ctrl>` is accepted on input and emitted as
/// canonical `<Control>`.
pub fn parse_accelerator(input: &str) -> Result<Accelerator, String> {
    let mut rest = input.trim();
    if rest.is_empty() {
        return Err("Комбинация не задана.".into());
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut super_key = false;
    while rest.starts_with('<') {
        let Some(end) = rest.find('>') else {
            return Err("Некорректная комбинация: незакрытый модификатор.".into());
        };
        let name = &rest[1..end];
        if name.is_empty() || name.contains('<') {
            return Err("Некорректная комбинация: пустой модификатор.".into());
        }
        match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            "super" | "mod4" => super_key = true,
            other => return Err(format!("Неизвестный модификатор: <{other}>")),
        }
        rest = rest[end + 1..].trim_start();
    }
    let key = canonical_key(rest)?;
    if !(ctrl || alt || super_key) {
        return Err("Нужен модификатор Ctrl, Alt или Super (Shift одного недостаточно).".into());
    }
    Ok(Accelerator {
        ctrl,
        alt,
        shift,
        super_key,
        key,
    })
}

/// Canonicalize an accelerator for storing in config and gsettings.
pub fn canonicalize_accelerator(input: &str) -> Result<String, String> {
    Ok(parse_accelerator(input)?.canonical())
}

/// Friendly UI display for an accelerator string (e.g. `Shift+Super+S`).
/// Returns an empty string for empty input and the raw string if invalid.
pub fn display_accelerator(input: &str) -> String {
    if input.trim().is_empty() {
        return String::new();
    }
    match parse_accelerator(input) {
        Ok(accel) => accel.friendly(),
        Err(_) => input.trim().to_string(),
    }
}

/// Convert a key press (keysym resolved from layout group 0 with no Shift/Caps)
/// and raw X11 modifier mask into a canonical accelerator.
///
/// Returns `Ok(None)` for modifier-only presses (the recorder keeps waiting).
pub fn hotkey_from_keysym(keysym: u32, x11_state: u16) -> Result<Option<String>, String> {
    let Some(key) = key_name_from_keysym(keysym)? else {
        return Ok(None);
    };
    let ctrl = x11_state & X11_CTRL_MASK != 0;
    let alt = x11_state & X11_ALT_MASK != 0;
    let shift = x11_state & X11_SHIFT_MASK != 0;
    let super_key = x11_state & X11_SUPER_MASK != 0;
    if !(ctrl || alt || super_key) {
        return Err("Нужен модификатор Ctrl, Alt или Super (Shift одного недостаточно).".into());
    }
    Ok(Some(
        Accelerator {
            ctrl,
            alt,
            shift,
            super_key,
            key,
        }
        .canonical(),
    ))
}

/// Quote one argument for GIO/GNOME's shell-like command parser: always wrap
/// in single quotes and escape `'` as `'\''`.
pub fn shell_quote_gio_path(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Executable path used in the GNOME keybinding command.
///
/// If `$APPIMAGE` is non-empty (AppImage runtime), use it; otherwise use the
/// canonicalized current executable (falling back to the raw path).
pub fn launch_path() -> Result<PathBuf, String> {
    if let Some(appimage) = env::var_os("APPIMAGE") {
        if !appimage.to_string_lossy().trim().is_empty() {
            return Ok(PathBuf::from(appimage));
        }
    }
    let exe = env::current_exe()
        .map_err(|e| format!("Не удалось определить путь к исполняемому файлу: {e}"))?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

/// Quoted command string stored in the GNOME keybinding.
pub fn launch_command() -> Result<String, String> {
    let path = launch_path()?;
    Ok(shell_quote_gio_path(&path.to_string_lossy()))
}

/// Quote a path for tests/other callers.
pub fn quote_command_path(path: &Path) -> String {
    shell_quote_gio_path(&path.to_string_lossy())
}

// ---------- GVariant parsing/formatting ----------

/// Format a Rust string as a GVariant string literal (`'...'` with escapes).
pub fn gvariant_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

fn parse_gvariant_string_at(text: &str, start: usize) -> Result<(String, usize), String> {
    let bytes = text.as_bytes();
    let quote = match bytes.get(start) {
        Some(&b'\'') => '\'',
        Some(&b'"') => '"',
        _ => return Err(format!("Ожидалась строка GVariant: {text:?}")),
    };
    let mut out = String::new();
    let mut i = start + 1;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        if ch == quote {
            return Ok((out, i + 1));
        }
        if ch == '\\' {
            i += 1;
            let Some(esc) = text[i..].chars().next() else {
                return Err("Незавершённая escape-последовательность GVariant.".into());
            };
            i += esc.len_utf8();
            match esc {
                '\\' => out.push('\\'),
                '\'' => out.push('\''),
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000c}'),
                'u' | 'U' => {
                    let n = if esc == 'u' { 4 } else { 8 };
                    if i + n > bytes.len() {
                        return Err(
                            "Незавершённая Unicode escape-последовательность GVariant.".into()
                        );
                    }
                    let hex = &text[i..i + n];
                    let code = u32::from_str_radix(hex, 16).map_err(|_| {
                        "Некорректная Unicode escape-последовательность GVariant.".to_string()
                    })?;
                    if let Some(c) = char::from_u32(code) {
                        out.push(c);
                    }
                    i += n;
                }
                other => {
                    return Err(format!(
                        "Неизвестная escape-последовательность GVariant: \\{other}"
                    ));
                }
            }
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    Err("Незавершённая строка GVariant.".into())
}

/// Parse one GVariant string literal returned by `gsettings get` (`'...'`).
pub fn parse_gvariant_string(text: &str) -> Result<String, String> {
    let t = text.trim();
    let (s, end) = parse_gvariant_string_at(t, 0)?;
    if !t[end..].trim().is_empty() {
        return Err(format!("Лишние данные после строки GVariant: {text:?}"));
    }
    Ok(s)
}

/// Parse `gsettings get ... custom-keybindings` output: `@as []`, `[]`,
/// `['a', 'b']`.
pub fn parse_gvariant_string_array(text: &str) -> Result<Vec<String>, String> {
    let mut t = text.trim();
    if let Some(rest) = t.strip_prefix('@') {
        let Some(pos) = rest.find(char::is_whitespace) else {
            return Err(format!("Некорректный массив GVariant: {text:?}"));
        };
        t = rest[pos..].trim();
    }
    let bytes = t.as_bytes();
    let mut i = 0;
    fn skip_ws(text: &str, mut i: usize) -> usize {
        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        i
    }
    let mut items = Vec::new();
    i = skip_ws(t, i);
    if bytes.get(i) != Some(&b'[') {
        return Err(format!("Ожидался массив GVariant: {text:?}"));
    }
    i += 1;
    loop {
        i = skip_ws(t, i);
        match bytes.get(i) {
            Some(b']') => {
                i += 1;
                break;
            }
            Some(b'\'') | Some(b'"') => {
                let (s, next) = parse_gvariant_string_at(t, i)?;
                items.push(s);
                i = skip_ws(t, next);
                match bytes.get(i) {
                    Some(b',') => i += 1,
                    Some(b']') => {
                        i += 1;
                        break;
                    }
                    _ => return Err(format!("Некорректный массив GVariant: {text:?}")),
                }
            }
            _ => return Err(format!("Некорректный массив GVariant: {text:?}")),
        }
    }
    if !t[i..].trim().is_empty() {
        return Err(format!("Лишние данные после массива GVariant: {text:?}"));
    }
    Ok(items)
}

/// Format a path list as a GVariant string array (`['a', 'b']` / `[]`).
pub fn format_gvariant_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&gvariant_string_literal(item));
    }
    out.push(']');
    out
}

// ---------- gsettings operations ----------

/// Thin wrapper around the gsettings CLI.
#[derive(Debug, Clone)]
pub struct Gsettings {
    program: String,
}

impl Gsettings {
    /// Use `SEND_TO_CLAUDE_GSETTINGS` if set (test override), else `gsettings`
    /// with `/usr/bin/gsettings` fallback when spawning fails with NotFound.
    pub fn detect() -> Self {
        let program = env::var_os("SEND_TO_CLAUDE_GSETTINGS")
            .filter(|v| !v.to_string_lossy().trim().is_empty())
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gsettings".to_string());
        Self { program }
    }

    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
        }
    }

    fn run_args(&self, args: &[String]) -> Result<String, String> {
        let output = match Command::new(&self.program).args(args).output() {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && self.program == "gsettings" => {
                match Command::new("/usr/bin/gsettings").args(args).output() {
                    Ok(out) => out,
                    Err(e2) => {
                        return Err(format!(
                            "Не удалось запустить gsettings (/usr/bin/gsettings): {e2}"
                        ));
                    }
                }
            }
            Err(e) => {
                return Err(format!(
                    "Не удалось запустить gsettings ({}): {e}",
                    self.program
                ));
            }
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            let detail = if stderr.is_empty() {
                format!("код выхода {}", output.status)
            } else {
                stderr.to_string()
            };
            return Err(format!("gsettings: {detail}"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn schema_with_path(schema: &str, path: &str) -> String {
        format!("{schema}:{path}")
    }

    fn get_raw(&self, schema: &str, path: Option<&str>, key: &str) -> Result<String, String> {
        let schema_arg = match path {
            Some(p) => Self::schema_with_path(schema, p),
            None => schema.to_string(),
        };
        self.run_args(&["get".to_string(), schema_arg, key.to_string()])
    }

    fn get_string(&self, schema: &str, path: Option<&str>, key: &str) -> Result<String, String> {
        let raw = self.get_raw(schema, path, key)?;
        parse_gvariant_string(&raw)
    }

    fn set_value(
        &self,
        schema: &str,
        path: Option<&str>,
        key: &str,
        value: &str,
    ) -> Result<(), String> {
        let schema_arg = match path {
            Some(p) => Self::schema_with_path(schema, p),
            None => schema.to_string(),
        };
        self.run_args(&[
            "set".to_string(),
            schema_arg,
            key.to_string(),
            value.to_string(),
        ])
        .map(|_| ())
    }

    fn set_string(
        &self,
        schema: &str,
        path: Option<&str>,
        key: &str,
        value: &str,
    ) -> Result<(), String> {
        self.set_value(schema, path, key, &gvariant_string_literal(value))
    }

    fn reset_recursively(&self, schema_arg: &str) -> Result<(), String> {
        self.run_args(&["reset-recursively".to_string(), schema_arg.to_string()])
            .map(|_| ())
    }

    fn reset_key(&self, schema_arg: &str, key: &str) -> Result<(), String> {
        self.run_args(&["reset".to_string(), schema_arg.to_string(), key.to_string()])
            .map(|_| ())
    }
}

/// Read the list of active custom keybinding paths.
pub fn read_custom_keybindings_with(gs: &Gsettings) -> Result<Vec<String>, String> {
    let raw = gs.get_raw(MEDIA_KEYS_SCHEMA, None, CUSTOM_KEYBINDINGS_KEY)?;
    parse_gvariant_string_array(&raw)
}

/// Write the list of active custom keybinding paths.
pub fn write_custom_keybindings_with(gs: &Gsettings, paths: &[String]) -> Result<(), String> {
    let value = format_gvariant_string_array(paths);
    gs.set_value(MEDIA_KEYS_SCHEMA, None, CUSTOM_KEYBINDINGS_KEY, &value)
}

/// Current registration state for the settings UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyStatus {
    /// Whether [`OUR_PATH`] is present in `custom-keybindings`.
    pub listed: bool,
    pub name: String,
    pub command: String,
    pub binding: String,
}

/// Result of registering a hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyRegistration {
    pub accelerator: String,
    pub command: String,
    pub name: String,
    pub path: String,
    pub listed: bool,
}

/// Query our current GNOME custom keybinding entry.
pub fn query_status_with(gs: &Gsettings) -> Result<HotkeyStatus, String> {
    let paths = read_custom_keybindings_with(gs)?;
    let listed = paths.iter().any(|p| p == OUR_PATH);
    let name = gs
        .get_string(CUSTOM_KEYBINDING_SCHEMA, Some(OUR_PATH), "name")
        .unwrap_or_default();
    let command = gs
        .get_string(CUSTOM_KEYBINDING_SCHEMA, Some(OUR_PATH), "command")
        .unwrap_or_default();
    let binding = gs
        .get_string(CUSTOM_KEYBINDING_SCHEMA, Some(OUR_PATH), "binding")
        .unwrap_or_default();
    Ok(HotkeyStatus {
        listed,
        name,
        command,
        binding,
    })
}

/// Query our current GNOME custom keybinding entry using the detected binary.
pub fn query_status() -> Result<HotkeyStatus, String> {
    query_status_with(&Gsettings::detect())
}

fn accelerators_equal(a: &Accelerator, b: &Accelerator) -> bool {
    a == b
}

/// Register/update our GNOME custom keybinding.
///
/// Validates the accelerator, refuses collisions with other custom keybindings,
/// sets our schema keys (`name`, `command`, `binding`, `enable-in-lockscreen`),
/// and appends our path to `custom-keybindings` if missing (preserving all
/// other entries and their order). Idempotent: updates binding and command to
/// self-heal a moved AppImage.
///
/// `command_override` is the exact command string stored in gsettings (tests);
/// production callers pass `None` to resolve `$APPIMAGE`/current executable.
pub fn apply_hotkey_with(
    gs: &Gsettings,
    accelerator: &str,
    command_override: Option<&str>,
) -> Result<HotkeyRegistration, String> {
    let parsed = parse_accelerator(accelerator)?;
    let canonical = parsed.canonical();
    let command = match command_override {
        Some(cmd) => cmd.to_string(),
        None => launch_command()?,
    };

    let mut paths = read_custom_keybindings_with(gs)?;
    for path in &paths {
        if path == OUR_PATH {
            continue;
        }
        let Ok(raw_binding) = gs.get_string(CUSTOM_KEYBINDING_SCHEMA, Some(path), "binding") else {
            continue;
        };
        let binding = raw_binding.trim();
        if binding.is_empty() {
            continue;
        }
        let collision = match parse_accelerator(binding) {
            Ok(other) => accelerators_equal(&other, &parsed),
            Err(_) => binding.eq_ignore_ascii_case(&canonical),
        };
        if collision {
            let name = gs
                .get_string(CUSTOM_KEYBINDING_SCHEMA, Some(path), "name")
                .ok()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| path.clone());
            return Err(format!("Комбинация уже занята: {name}"));
        }
    }

    gs.set_string(
        CUSTOM_KEYBINDING_SCHEMA,
        Some(OUR_PATH),
        "name",
        HOTKEY_NAME,
    )?;
    gs.set_string(
        CUSTOM_KEYBINDING_SCHEMA,
        Some(OUR_PATH),
        "command",
        &command,
    )?;
    gs.set_string(
        CUSTOM_KEYBINDING_SCHEMA,
        Some(OUR_PATH),
        "binding",
        &canonical,
    )?;
    gs.set_value(
        CUSTOM_KEYBINDING_SCHEMA,
        Some(OUR_PATH),
        "enable-in-lockscreen",
        "false",
    )?;

    let listed = true;
    if !paths.iter().any(|p| p == OUR_PATH) {
        paths.push(OUR_PATH.to_string());
        write_custom_keybindings_with(gs, &paths)?;
    }

    Ok(HotkeyRegistration {
        accelerator: canonical,
        command,
        name: HOTKEY_NAME.to_string(),
        path: OUR_PATH.to_string(),
        listed,
    })
}

/// Register/update our GNOME custom keybinding using the detected binary.
pub fn apply_hotkey(
    accelerator: &str,
    command_override: Option<&str>,
) -> Result<HotkeyRegistration, String> {
    apply_hotkey_with(&Gsettings::detect(), accelerator, command_override)
}

/// Remove our custom keybinding: drop our path from `custom-keybindings`
/// (preserving all other entries/order) and reset our schema keys. Idempotent.
pub fn remove_hotkey_with(gs: &Gsettings) -> Result<(), String> {
    let mut paths = read_custom_keybindings_with(gs)?;
    let had_ours = paths.iter().any(|p| p == OUR_PATH);
    if had_ours {
        paths.retain(|p| p != OUR_PATH);
        write_custom_keybindings_with(gs, &paths)?;
    }
    let schema_arg = Gsettings::schema_with_path(CUSTOM_KEYBINDING_SCHEMA, OUR_PATH);
    if let Err(reset_err) = gs.reset_recursively(&schema_arg) {
        let mut fallback_err = None;
        for key in ["name", "command", "binding"] {
            if let Err(e) = gs.reset_key(&schema_arg, key) {
                if let Err(e2) = gs.set_string(CUSTOM_KEYBINDING_SCHEMA, Some(OUR_PATH), key, "") {
                    fallback_err = Some(format!("{e}; {e2}"));
                }
            }
        }
        let _ = gs.set_value(
            CUSTOM_KEYBINDING_SCHEMA,
            Some(OUR_PATH),
            "enable-in-lockscreen",
            "false",
        );
        if let Some(e) = fallback_err {
            return Err(format!(
                "Не удалось сбросить настройки горячей клавиши: {reset_err}; {e}"
            ));
        }
    }
    Ok(())
}

/// Remove our custom keybinding using the detected binary.
pub fn remove_hotkey() -> Result<(), String> {
    remove_hotkey_with(&Gsettings::detect())
}

/// Best-effort startup sync: if a hotkey is configured, re-apply it so a
/// moved/updated AppImage path and binding are self-healed. Empty config is a
/// no-op (clearing is explicit via [`remove_hotkey`]). Never panics; errors are
/// silent unless `S2C_DEBUG_HOTKEY` is set.
pub fn sync_on_startup(hotkey_config: &str) {
    let cfg = hotkey_config.trim();
    if cfg.is_empty() {
        return;
    }
    if let Err(e) = apply_hotkey(cfg, None) {
        if env::var_os("S2C_DEBUG_HOTKEY").is_some() {
            eprintln!("S2C_DEBUG_HOTKEY startup sync failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("stc-hotkey-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn accelerator_parsing_canonicalization_and_friendly() {
        assert_eq!(
            canonicalize_accelerator("<Super><Shift>s").unwrap(),
            "<Shift><Super>s"
        );
        assert_eq!(
            canonicalize_accelerator("<Ctrl><Alt><Shift><Super>S").unwrap(),
            "<Control><Alt><Shift><Super>s"
        );
        assert_eq!(
            canonicalize_accelerator("<Control><Ctrl>a").unwrap(),
            "<Control>a"
        );
        assert_eq!(canonicalize_accelerator("<Alt>1").unwrap(), "<Alt>1");
        assert_eq!(
            canonicalize_accelerator("<Super>Return").unwrap(),
            "<Super>Return"
        );
        assert_eq!(
            canonicalize_accelerator("<Control><Shift>F12").unwrap(),
            "<Control><Shift>F12"
        );
        assert_eq!(
            canonicalize_accelerator("<Ctrl><Alt>comma").unwrap(),
            "<Control><Alt>comma"
        );
        assert_eq!(display_accelerator("<Super><Shift>s"), "Shift+Super+S");
        assert_eq!(
            display_accelerator("<Control><Alt><Shift><Super>s"),
            "Ctrl+Alt+Shift+Super+S"
        );
        assert_eq!(display_accelerator("<Control><Shift>comma"), "Ctrl+Shift+,");
        assert_eq!(display_accelerator(""), "");
        for bad in [
            "",
            "s",
            "<Shift>a",
            "<Shift><Shift>a",
            "<Super>",
            "<Bogus>a",
            "<Super>notakey",
            "<Super>a b",
            "<Super>",
        ] {
            assert!(parse_accelerator(bad).is_err(), "{bad:?}");
        }
        // Modifier-only key symbols are rejected as main key.
        assert!(canonicalize_accelerator("<Super>Shift_L").is_err());
    }

    #[test]
    fn keysym_conversion_letters_digits_punctuation_special_and_modifier_only() {
        // Letters/digits, raw X11 masks: Shift=1, Ctrl=4, Alt=8, Super=64.
        assert_eq!(
            hotkey_from_keysym(0x61, 64).unwrap(),
            Some("<Super>a".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0x53, 64 | 1).unwrap(),
            Some("<Shift><Super>s".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0x31, 4 | 8).unwrap(),
            Some("<Control><Alt>1".to_string())
        );
        // Punctuation uses unshifted keysym + Shift modifier.
        assert_eq!(
            hotkey_from_keysym(0x2c, 64 | 1).unwrap(),
            Some("<Shift><Super>comma".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0x2f, 4).unwrap(),
            Some("<Control>slash".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0x20, 8).unwrap(),
            Some("<Alt>space".to_string())
        );
        // Special keys.
        assert_eq!(
            hotkey_from_keysym(0xff0d, 64).unwrap(),
            Some("<Super>Return".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0xff8d, 4).unwrap(),
            Some("<Control>KP_Enter".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0xffbe, 64 | 1).unwrap(),
            Some("<Shift><Super>F1".to_string())
        );
        assert_eq!(
            hotkey_from_keysym(0xffc9, 4).unwrap(),
            Some("<Control>F12".to_string())
        );
        // Modifier-only presses keep the recorder waiting.
        for ks in [0xffe1, 0xffe3, 0xffe9, 0xffeb, 0xffe5, 0xfe03, 0] {
            assert_eq!(hotkey_from_keysym(ks, 0).unwrap(), None, "{ks:#x}");
        }
        // Shift-only and no-modifier combos are rejected.
        for state in [0u16, 1, 2, 3] {
            let err = hotkey_from_keysym(0x61, state).unwrap_err();
            assert!(err.contains("модификатор"), "{err}");
        }
        // CapsLock mask alone does not satisfy the modifier requirement.
        assert!(hotkey_from_keysym(0x61, 2 | 64).is_ok());
        // Unsupported keysyms error (but not modifier-only).
        assert!(hotkey_from_keysym(0x06c6, 64).is_err());
    }

    #[test]
    fn gio_command_quoting_handles_spaces_and_apostrophes() {
        assert_eq!(
            shell_quote_gio_path("/usr/bin/send-to-claude"),
            "'/usr/bin/send-to-claude'"
        );
        assert_eq!(
            shell_quote_gio_path("/tmp/My App.AppImage"),
            "'/tmp/My App.AppImage'"
        );
        assert_eq!(
            shell_quote_gio_path("/tmp/It's here/App.AppImage"),
            "'/tmp/It'\\''s here/App.AppImage'"
        );
        assert_eq!(quote_command_path(Path::new("/tmp/a b")), "'/tmp/a b'");
    }

    #[test]
    fn gvariant_string_array_parse_and_format() {
        assert_eq!(
            parse_gvariant_string_array("@as []").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_gvariant_string_array(" [] ").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            parse_gvariant_string_array(
                "['/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/']"
            )
            .unwrap(),
            vec!["/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/"]
        );
        let items = vec![
            "/a/".to_string(),
            "/it's/".to_string(),
            "/back\\slash/".to_string(),
        ];
        let formatted = format_gvariant_string_array(&items);
        assert_eq!(formatted, "['/a/', '/it\\'s/', '/back\\\\slash/']");
        assert_eq!(parse_gvariant_string_array(&formatted).unwrap(), items);
        assert_eq!(format_gvariant_string_array(&[]), "[]");
        assert!(parse_gvariant_string("@as []")
            .unwrap_err()
            .contains("Ожидалась"));
        assert!(parse_gvariant_string_array("[oops]").is_err());
        assert!(parse_gvariant_string_array("['a'").is_err());
        assert_eq!(
            parse_gvariant_string("'<Super>Return'").unwrap(),
            "<Super>Return"
        );
        assert_eq!(
            parse_gvariant_string("\"'/tmp/My App.AppImage'\"").unwrap(),
            "'/tmp/My App.AppImage'"
        );
        assert_eq!(
            parse_gvariant_string_array("[\"'/a/b'\", \"/c'd/\"]").unwrap(),
            vec!["'/a/b'".to_string(), "/c'd/".to_string()]
        );
        assert!(parse_gvariant_string("nope").is_err());
    }

    /// Fake gsettings storing base list and per-path keys in files under a
    /// directory. Supports get/set/reset/reset-recursively.
    fn fake_gsettings(
        dir: &Path,
        initial_list: &str,
        entries: &[(&str, &str, &str, &str)],
    ) -> Gsettings {
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        let enc = |s: &str| -> String { s.bytes().map(|b| format!("{b:02x}")).collect() };
        fs::write(state.join("list"), initial_list).unwrap();
        for (path, name, command, binding) in entries {
            let d = state.join("entry").join(enc(path));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("name"), gvariant_string_literal(name)).unwrap();
            fs::write(d.join("command"), gvariant_string_literal(command)).unwrap();
            fs::write(d.join("binding"), gvariant_string_literal(binding)).unwrap();
            fs::write(d.join("enable-in-lockscreen"), "false").unwrap();
        }
        let script = dir.join("gsettings");
        let body = r#"#!/bin/sh
set -eu
STATE="__STATE__"
enc() { printf '%s' "$1" | od -An -tx1 | tr -d ' \n'; }
cmd="$1"; shift
base="org.gnome.settings-daemon.plugins.media-keys"
case "$cmd" in
  get)
    schema="$1"; key="$2"
    if [ "$schema" = "$base" ] && [ "$key" = "custom-keybindings" ]; then
      cat "$STATE/list"
      exit 0
    fi
    path="${schema#*:}"
    p="$STATE/entry/$(enc "$path")/$key"
    if [ -f "$p" ]; then
      cat "$p"
    else
      printf "''\n"
    fi
    ;;
  set)
    schema="$1"; key="$2"; value="$3"
    if [ "$schema" = "$base" ] && [ "$key" = "custom-keybindings" ]; then
      printf '%s\n' "$value" > "$STATE/list"
      exit 0
    fi
    path="${schema#*:}"
    d="$STATE/entry/$(enc "$path")"
    mkdir -p "$d"
    printf '%s' "$value" > "$d/$key"
    ;;
  reset)
    schema="$1"; key="$2"
    path="${schema#*:}"
    rm -f "$STATE/entry/$(enc "$path")/$key"
    ;;
  reset-recursively)
    schema="$1"
    path="${schema#*:}"
    rm -rf "$STATE/entry/$(enc "$path")"
    ;;
  *) exit 2;;
esac
"#
        .replace("__STATE__", &state.display().to_string());
        fs::write(&script, body).unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
        Gsettings::with_program(script.display().to_string())
    }

    #[test]
    fn apply_remove_preserves_other_entries_and_detects_collisions() {
        let dir = temp_dir("fake");
        let custom1 = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/";
        let custom2 = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom2/";
        let gs = fake_gsettings(
            &dir,
            &format!("['{custom1}', '{custom2}']"),
            &[
                (custom1, "Handy", "handy --toggle", "<Super>Return"),
                (custom2, "Other", "other", "<Control><Alt>t"),
            ],
        );

        // Collision with existing entry (canonicalized comparison).
        let err = apply_hotkey_with(&gs, "<Super>Return", Some("'/bin/app'"))
            .err()
            .unwrap();
        assert!(err.contains("Комбинация уже занята: Handy"), "{err}");
        let err = apply_hotkey_with(&gs, "<Ctrl><Alt>t", Some("'/bin/app'"))
            .err()
            .unwrap();
        assert!(err.contains("Комбинация уже занята: Other"), "{err}");

        // Apply appends our path at the end and preserves custom1/custom2.
        let reg =
            apply_hotkey_with(&gs, "<Super><Shift>s", Some("'/tmp/My App.AppImage'")).unwrap();
        assert_eq!(reg.accelerator, "<Shift><Super>s");
        assert_eq!(reg.command, "'/tmp/My App.AppImage'");
        assert!(reg.listed);
        let list = read_custom_keybindings_with(&gs).unwrap();
        assert_eq!(
            list,
            vec![
                custom1.to_string(),
                custom2.to_string(),
                OUR_PATH.to_string()
            ]
        );
        let st = query_status_with(&gs).unwrap();
        assert!(st.listed);
        assert_eq!(st.name, HOTKEY_NAME);
        assert_eq!(st.binding, "<Shift><Super>s");
        assert_eq!(st.command, "'/tmp/My App.AppImage'");
        assert_eq!(
            gs.get_string(CUSTOM_KEYBINDING_SCHEMA, Some(custom1), "binding")
                .unwrap(),
            "<Super>Return"
        );
        // Updating our own binding is allowed (collision scan excludes ours)
        // and is idempotent for the list.
        let reg2 =
            apply_hotkey_with(&gs, "<Ctrl><Alt>x", Some("'/tmp/New Path.AppImage'")).unwrap();
        assert_eq!(reg2.accelerator, "<Control><Alt>x");
        assert_eq!(
            read_custom_keybindings_with(&gs).unwrap(),
            vec![
                custom1.to_string(),
                custom2.to_string(),
                OUR_PATH.to_string()
            ]
        );
        assert_eq!(query_status_with(&gs).unwrap().binding, "<Control><Alt>x");

        // Remove drops only our path and clears our keys.
        remove_hotkey_with(&gs).unwrap();
        assert_eq!(
            read_custom_keybindings_with(&gs).unwrap(),
            vec![custom1.to_string(), custom2.to_string()]
        );
        let st = query_status_with(&gs).unwrap();
        assert!(!st.listed);
        assert_eq!(st.binding, "");
        assert_eq!(st.command, "");
        assert_eq!(st.name, "");
        assert_eq!(
            gs.get_string(CUSTOM_KEYBINDING_SCHEMA, Some(custom2), "command")
                .unwrap(),
            "other"
        );
        // Idempotent remove.
        remove_hotkey_with(&gs).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_gsettings_reports_clear_error() {
        let dir = temp_dir("missing");
        let gs = Gsettings::with_program(dir.join("does-not-exist").display().to_string());
        let err = read_custom_keybindings_with(&gs).unwrap_err();
        assert!(err.contains("gsettings"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
