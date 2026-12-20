//! Hand-rolled INI-ish configuration for send-to-claude.
//!
//! File format (default `~/.config/send-to-claude/config.toml`):
//!
//! ```text
//! # comment
//! agent = claude --dangerously-skip-permissions
//! template = gnome-terminal --title $title --working-directory $worktree -- $agent -p $prompt
//! worktree = true
//! worktree_pattern = {repo}.worktrees/{branch}
//!
//! [projects]
//! myproject = /home/trousev/src/myproject
//! ```
//!
//! Keys and values are split on the first `=` and trimmed. Values may be
//! wrapped in double quotes to preserve leading/trailing whitespace; inside
//! quotes `\"`, `\\`, `\n`, `\r` and `\t` are recognized. `#` starts a
//! comment only at the beginning of a (trimmed) line. Saving rewrites the
//! full file with the known settings (comments and unknown keys are not
//! preserved).

use std::fs;
use std::path::Path;

pub const DEFAULT_AGENT: &str = "claude";
pub const DEFAULT_TEMPLATE: &str =
    "gnome-terminal --title $title --working-directory $worktree -- $agent -p $prompt";
pub const DEFAULT_WORKTREE_PATTERN: &str = "{repo}.worktrees/{branch}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub agent: String,
    pub template: String,
    pub worktree: bool,
    pub worktree_pattern: String,
    /// Projects in file order: (project name, folder path).
    pub projects: Vec<(String, String)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agent: DEFAULT_AGENT.to_string(),
            template: DEFAULT_TEMPLATE.to_string(),
            worktree: true,
            worktree_pattern: DEFAULT_WORKTREE_PATTERN.to_string(),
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
            let Some((key, rest)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let value = decode_value(rest.trim());
            match section.as_deref() {
                Some("projects") => cfg.set_project(key, &value),
                Some(_) => { /* unknown section: ignore */ }
                None => match key {
                    "agent" => cfg.agent = value,
                    "template" => cfg.template = value,
                    "worktree" => {
                        if let Some(b) = parse_bool(&value) {
                            cfg.worktree = b;
                        }
                    }
                    "worktree_pattern" => cfg.worktree_pattern = value,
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
        s.push_str(&format!("worktree = {}\n", self.worktree));
        s.push_str(&format!(
            "worktree_pattern = {}\n",
            encode_value(&self.worktree_pattern)
        ));
        s.push_str("\n[projects]\n");
        for (name, folder) in &self.projects {
            s.push_str(&format!("{} = {}\n", name, encode_value(folder)));
        }
        s
    }

    /// Save configuration to `path`, creating parent directories.
    pub fn save(&self, path: &Path) -> Result<(), String> {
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
        fs::write(path, self.to_text())
            .map_err(|e| format!("failed to write config {}: {e}", path.display()))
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
    pub fn set_project(&mut self, name: &str, folder: &str) {
        let name = name.trim();
        let folder = folder.trim();
        if name.is_empty() {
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

fn normalize_folder(folder: &str) -> String {
    let t = folder.trim();
    if t.len() > 1 {
        t.trim_end_matches('/').to_string()
    } else {
        t.to_string()
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => Some(true),
        "false" | "no" | "0" | "off" => Some(false),
        _ => None,
    }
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
        assert!(c.worktree);
        assert_eq!(c.worktree_pattern, "{repo}.worktrees/{branch}");
        assert!(c.template.contains("$title"));
        let missing = temp_path("missing").join("nope.toml");
        assert_eq!(Config::load(&missing), Config::default());
    }

    #[test]
    fn parse_sections_comments_quotes_and_order() {
        let text = r#"
# leading comment
agent = claude --dangerously-skip-permissions
template = gnome-terminal --title $title -- $agent -p $prompt
worktree = false
worktree_pattern = "{repo}.worktrees/{branch}"

[projects]
zeta = /tmp/zeta
alpha = "/tmp/alpha dir"
zeta = /tmp/zeta2
weird = "a \"quoted\" value"
"#;
        let c = Config::parse(text);
        assert_eq!(c.agent, "claude --dangerously-skip-permissions");
        assert!(!c.worktree);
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
            template: "wezterm start --cwd $worktree -- $agent -p $prompt".into(),
            worktree: false,
            worktree_pattern: "~/wt/{project}/{branch}".into(),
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
