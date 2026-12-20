//! Hand-rolled INI-ish configuration for send-to-claude.
//!
//! File format (default `~/.config/send-to-claude/config.toml`):
//!
//! ```text
//! # comment
//! agent = claude --dangerously-skip-permissions
//! template = gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt
//!
//! [projects]
//! myproject = /home/trousev/src/myproject
//! ```
//!
//! Keys and values are split on the first `=` outside double quotes and
//! trimmed. Keys and values may be wrapped in double quotes to preserve
//! leading/trailing whitespace or special characters; inside quotes `\"`,
//! `\\`, `\n`, `\r` and `\t` are recognized. `#` starts a comment only at
//! the beginning of a (trimmed) line. Saving rewrites the full file with the
//! known settings (comments and unknown keys are not preserved) and is
//! atomic (temp file in the same directory + rename). Project names must be
//! non-empty, trimmed and free of control characters; they may contain `=`,
//! `#`, spaces and non-ASCII characters (encoded symmetrically on save/load).

use std::fs;
use std::path::Path;

pub const DEFAULT_AGENT: &str = "claude";
pub const DEFAULT_TEMPLATE: &str =
    "gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub agent: String,
    pub template: String,
    /// Projects in file order: (project name, folder path).
    pub projects: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agent: DEFAULT_AGENT.to_string(),
            template: DEFAULT_TEMPLATE.to_string(),
            projects: Vec::new(),
        }
    }
}

impl Config {
    /// Load configuration from `path`. A missing or unreadable file yields
    /// defaults. Malformed lines are ignored. Does not create or modify the file.
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    /// Parse configuration text.
    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        let mut section: Option<String> = None;

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
                section = Some(line[1..line.len() - 1].trim().to_string());
                continue;
            }
            let Some((key_raw, rest)) = split_key_value(line) else {
                continue;
            };
            let key_raw = key_raw.trim();
            if key_raw.is_empty() {
                continue;
            }
            let key = decode_value(key_raw);
            if key.is_empty() {
                continue;
            }
            let value = decode_value(rest.trim());
            match section.as_deref() {
                Some("projects") => cfg.set_project(&key, &value),
                Some(_) => { /* unknown section: ignore */ }
                None => match key.as_str() {
                    "agent" => cfg.agent = value,
                    "template" => cfg.template = migrate_template(&value),
                    // Legacy `worktree` / `worktree_pattern` keys are ignored.
                    _ => { /* unknown key: ignore */ }
                },
            }
        }
        cfg
    }

    /// Render the configuration to the on-disk text format.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str("# send-to-claude configuration\n");
        s.push_str("# Values are plain text; wrap in double quotes if a value has\n");
        s.push_str("# leading/trailing whitespace, quotes, backslashes or newlines.\n");
        s.push_str(&format!("agent = {}\n", encode_value(&self.agent)));
        s.push_str(&format!("template = {}\n", encode_value(&self.template)));
        s.push_str("\n[projects]\n");
        for (name, folder) in &self.projects {
            s.push_str(&format!(
                "{} = {}\n",
                encode_key(name),
                encode_value(folder)
            ));
        }
        s
    }

    /// Save configuration to `path`, creating parent directories. The file is
    /// written atomically via a temporary file in the same directory and a
    /// rename. Rejects invalid project names instead of silently losing them.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        for (name, _) in &self.projects {
            validate_project_name(name)
                .map_err(|e| format!("invalid project name {name:?}: {e}"))?;
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create config directory {}: {e}",
                        parent.display()
                    )
                })?;
            }
        }
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_name = format!(".{file_name}.tmp-{}-{nanos}", std::process::id());
        let tmp_path = match dir {
            Some(d) => d.join(tmp_name),
            None => Path::new(&tmp_name).to_path_buf(),
        };
        let text = self.to_text();
        if let Err(e) = fs::write(&tmp_path, text) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("failed to write config {}: {e}", path.display()));
        }
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("failed to replace config {}: {e}", path.display()));
        }
        Ok(())
    }

    /// Look up a project folder by name.
    pub fn get_project(&self, name: &str) -> Option<&str> {
        let name = name.trim();
        self.projects
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, f)| f.as_str())
    }

    /// Add a project or update the folder of an existing one (order preserved).
    /// Invalid names (empty, untrimmed, control characters) are ignored here;
    /// use [`validate_project_name`] for explicit error reporting (the UI does
    /// this before starting, and [`Config::save`] rejects them).
    pub fn set_project(&mut self, name: &str, folder: &str) {
        let name = name.trim();
        let folder = folder.trim();
        if validate_project_name(name).is_err() {
            return;
        }
        if let Some((_, f)) = self.projects.iter_mut().find(|(n, _)| n == name) {
            *f = folder.to_string();
        } else {
            self.projects.push((name.to_string(), folder.to_string()));
        }
    }

    /// Alias for [`Config::set_project`].
    pub fn upsert_project(&mut self, name: &str, folder: &str) {
        self.set_project(name, folder);
    }

    /// Remove a project by name. Returns true if it existed.
    pub fn remove_project(&mut self, name: &str) -> bool {
        let name = name.trim();
        let before = self.projects.len();
        self.projects.retain(|(n, _)| n != name);
        self.projects.len() != before
    }

    /// Find the project name whose folder matches `folder`.
    pub fn find_project_by_folder(&self, folder: &str) -> Option<&str> {
        let target = normalize_folder(folder);
        self.projects
            .iter()
            .find(|(_, f)| normalize_folder(f) == target)
            .map(|(n, _)| n.as_str())
    }

    /// Find a project for `folder`, creating one named after the folder's
    /// basename if none exists. Returns the project name.
    pub fn find_or_create_project_for_folder(&mut self, folder: &str) -> String {
        let folder = folder.trim();
        if let Some(name) = self.find_project_by_folder(folder) {
            return name.to_string();
        }
        let base = Path::new(folder)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("project")
            .to_string();
        let mut name = base.clone();
        let mut n = 2;
        while self.projects.iter().any(|(existing, _)| existing == &name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        self.projects.push((name.clone(), folder.to_string()));
        name
    }
}

/// Validate a project name used as a config key.
///
/// Names are trimmed; empty names, surrounding whitespace and control
/// characters are rejected. `=`, leading `#`, spaces and non-ASCII characters
/// are allowed and quoted/escaped symmetrically on save/load.
pub fn validate_project_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("project name is empty".into());
    }
    if name.trim() != name {
        return Err("project name has leading/trailing whitespace".into());
    }
    if name.chars().any(|c| c.is_control()) {
        return Err("project name contains control characters".into());
    }
    Ok(())
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' && i == 0 {
            // Opening quote only at the start of the key.
            in_quotes = true;
        } else if b == b'=' {
            return Some((&line[..i], &line[i + 1..]));
        }
    }
    None
}

fn normalize_folder(folder: &str) -> String {
    let t = folder.trim();
    if t.len() > 1 {
        t.trim_end_matches('/').to_string()
    } else {
        t.to_string()
    }
}

/// Migrate legacy templates that reference the removed `$worktree`
/// placeholder (or `${worktree}`) to `$folder`.
fn migrate_template(template: &str) -> String {
    template
        .replace("${worktree}", "$folder")
        .replace("$worktree", "$folder")
}

fn decode_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        raw.to_string()
    }
}

fn value_needs_quotes(value: &str) -> bool {
    value.is_empty()
        || value != value.trim()
        || value.starts_with('#')
        || value.starts_with('[')
        || value
            .chars()
            .any(|c| matches!(c, '"' | '\\' | '\n' | '\r' | '\t') || c.is_whitespace())
}

fn quote_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn encode_value(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value != value.trim()
        || value.starts_with('#')
        || value
            .chars()
            .any(|c| matches!(c, '"' | '\\' | '\n' | '\r' | '\t'));
    if !needs_quotes {
        return value.to_string();
    }
    quote_value(value)
}

fn encode_key(key: &str) -> String {
    if !key.is_empty() && !value_needs_quotes(key) && !key.contains('=') {
        return key.to_string();
    }
    quote_value(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("stc-config-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn defaults() {
        let c = Config::default();
        assert_eq!(c.agent, "claude");
        assert_eq!(
            c.template,
            "gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt"
        );
        assert!(c.template.contains("$title"));
        assert!(!c.template.contains("worktree"));
        let missing = temp_path("missing").join("nope.toml");
        assert_eq!(Config::load(&missing), Config::default());
    }

    #[test]
    fn parse_sections_comments_quotes_and_order() {
        let text = r#"
# leading comment
agent = claude --dangerously-skip-permissions
template = gnome-terminal --title $title -- $agent -p $prompt

[projects]
zeta = /tmp/zeta
alpha = "/tmp/alpha dir"
zeta = /tmp/zeta2
weird = "a \"quoted\" value"
"#;
        let c = Config::parse(text);
        assert_eq!(c.agent, "claude --dangerously-skip-permissions");
        assert_eq!(c.projects.len(), 3);
        assert_eq!(c.projects[0], ("zeta".into(), "/tmp/zeta2".into()));
        assert_eq!(c.projects[1], ("alpha".into(), "/tmp/alpha dir".into()));
        assert_eq!(c.projects[2], ("weird".into(), "a \"quoted\" value".into()));
        assert_eq!(c.get_project("alpha"), Some("/tmp/alpha dir"));
        assert_eq!(c.get_project("missing"), None);
    }

    #[test]
    fn roundtrip_save_load_and_parent_dirs() {
        let dir = temp_path("roundtrip");
        let path = dir.join("nested").join("config.toml");
        let mut c = Config {
            agent: "claude --model 'opus'".to_string(),
            template: "wezterm start --cwd $folder -- $agent -p $prompt".into(),
            ..Default::default()
        };
        c.set_project("proj one", "/home/user/my project");
        c.upsert_project("proj2", "/tmp/p2");
        c.set_project("proj2", "/tmp/p2b");
        c.save(&path).unwrap();
        assert!(path.exists());
        let loaded = Config::load(&path);
        assert_eq!(loaded, c);
        c.remove_project("proj2");
        assert_eq!(c.projects.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_special_project_names() {
        let mut c = Config::default();
        let names = [
            ("a=b", "/tmp/eq"),
            ("#leading", "/tmp/hash"),
            ("proj with spaces", "/tmp/spaces"),
            ("проект", "/tmp/cyrillic"),
            ("quote\"and\\slash", "/tmp/q"),
            ("[bracket]", "/tmp/bracket"),
        ];
        for (name, folder) in names {
            assert!(validate_project_name(name).is_ok(), "{name:?}");
            c.set_project(name, folder);
        }
        assert_eq!(c.projects.len(), names.len());
        let text = c.to_text();
        let loaded = Config::parse(&text);
        assert_eq!(loaded.projects, c.projects);
        for (name, folder) in names {
            assert_eq!(loaded.get_project(name), Some(folder));
        }
        let dir = temp_path("special");
        let path = dir.join("config.toml");
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        // Atomic save leaves no temp files behind.
        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["config.toml".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_worktree_config_is_migrated_and_ignored() {
        let text = r#"
agent = claude
template = gnome-terminal --title $title --working-directory ${worktree} -- $agent -p $prompt
worktree = true
worktree_pattern = "{repo}.worktrees/{branch}"

[projects]
proj = /tmp/proj
"#;
        let c = Config::parse(text);
        assert_eq!(
            c.template,
            "gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt"
        );
        assert_eq!(c.get_project("proj"), Some("/tmp/proj"));
        let saved = c.to_text();
        assert!(!saved.contains("worktree"));
        assert!(!saved.contains("worktree_pattern"));
        assert!(!saved.contains("branch"));
        let roundtrip = Config::parse(&saved);
        assert_eq!(roundtrip, c);
        assert_eq!(
            migrate_template("cwd=$worktree ${worktree} $worktreeX"),
            "cwd=$folder $folder $folderX"
        );
    }

    #[test]
    fn invalid_project_names_are_rejected() {
        for bad in ["", "   ", " has space", "tab\tinside", "newline\ninside"] {
            assert!(validate_project_name(bad).is_err(), "{bad:?}");
        }
        let mut c = Config::default();
        c.projects.push(("bad\nname".into(), "/tmp/x".into()));
        let path = temp_path("invalid").join("config.toml");
        assert!(c.save(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn project_helpers_and_folder_lookup() {
        let mut c = Config::default();
        let name = c.find_or_create_project_for_folder("/home/me/src/foo/");
        assert_eq!(name, "foo");
        assert_eq!(c.get_project("foo"), Some("/home/me/src/foo/"));
        assert_eq!(c.find_project_by_folder("/home/me/src/foo"), Some("foo"));
        assert_eq!(
            c.find_or_create_project_for_folder("/home/me/src/foo"),
            "foo"
        );
        // Basename collision gets a suffix.
        assert_eq!(c.find_or_create_project_for_folder("/other/foo"), "foo-2");
        assert_eq!(c.projects.len(), 2);
        c.set_project("foo", "/new/location");
        assert_eq!(c.get_project("foo"), Some("/new/location"));
        assert_eq!(c.projects.len(), 2);
    }
}
