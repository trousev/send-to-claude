//! XDG paths and font discovery.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    match env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home_dir().join(fallback),
    }
}

/// `~/.secrets` (used as a fallback for API keys).
pub fn secrets_path() -> PathBuf {
    home_dir().join(".secrets")
}

/// `$XDG_CONFIG_HOME/send-to-claude` (default `~/.config/send-to-claude`).
pub fn config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config").join("send-to-claude")
}

/// `$XDG_CONFIG_HOME/send-to-claude/config.toml` (default `~/.config/send-to-claude/config.toml`).
pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// `$XDG_DATA_HOME/send-to-claude` (default `~/.local/share/send-to-claude`).
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share").join("send-to-claude")
}

/// Directory where screenshots are saved: `<data>/shots`.
pub fn shots_dir() -> PathBuf {
    data_dir().join("shots")
}

/// Preferred font file candidates, in order.
pub fn font_candidates() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts/truetype"),
        PathBuf::from("/usr/local/share/fonts"),
        home_dir().join(".local/share/fonts"),
        home_dir().join(".fonts"),
    ];
    // System-wide fonts may live under /usr/share/fonts/vendor or similar too.
    dirs.push(PathBuf::from("/usr/share/fonts"));

    let mut out = Vec::new();
    let names = [
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
        "NotoSans-Regular.ttf",
        "Ubuntu-R.ttf",
    ];
    // Direct known locations first.
    for base in [
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/liberation",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/truetype/ubuntu",
        "/usr/share/fonts/truetype/liberation2",
    ] {
        for name in &names {
            out.push(Path::new(base).join(name));
        }
    }
    // Then a shallow recursive scan for the same names in any font directory.
    for dir in &dirs {
        let mut found = Vec::new();
        scan_fonts(dir, 4, &names, &mut found);
        out.extend(found);
    }
    out
}

fn scan_fonts(dir: &Path, depth: usize, names: &[&str], found: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            scan_fonts(&path, depth - 1, names, found);
        } else if ft.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                    found.push(path);
                }
            }
        }
    }
}

/// Return the first existing preferred font file, or `None`.
pub fn find_font() -> Option<PathBuf> {
    font_candidates().into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_and_data_paths_end_with_app_name() {
        assert!(config_path().ends_with("send-to-claude/config.toml"));
        assert!(shots_dir().ends_with("send-to-claude/shots"));
        assert!(secrets_path().ends_with(".secrets"));
    }
}
