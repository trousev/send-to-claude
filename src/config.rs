//! Hand-rolled INI-ish configuration for send-to-claude.
//!
//! File format (default `~/.config/send-to-claude/config.toml`):
//!
//! ```text
//! # send-to-claude config
//! api_key =
//! last_agent = Claude
//! last_project = icarus
//! update_policy = auto
//! last_update_check = 0
//! available_version =
//! installed_update_version =
//! dismissed_version =
//! hotkey =
//!
//! [agents]
//! Claude = gnome-terminal --title $title --working-directory $folder -- claude -p $prompt
//!
//! [projects]
//! icarus = /home/trousev/src/icarus
//!
//! [project_titles]
//! icarus = Icarus
//! ```
//!
//! Keys and values are split on the first `=` outside double quotes and
//! trimmed. Keys and values may be wrapped in double quotes to preserve
//! leading/trailing whitespace or special characters; inside quotes `\"`,
//! `\\`, `\n`, `\r` and `\t` are recognized. `#` starts a comment only at the
//! beginning of a (trimmed) line. Saving rewrites the full file with the
//! known settings (comments and unknown keys are not preserved) and is
//! atomic (temp file in the same directory + rename). Profile names must be
//! non-empty, trimmed and free of control characters; they may contain `=`,
//! `#`, spaces and non-ASCII characters (encoded symmetrically on save/load).

use std::fs;
use std::path::Path;

use crate::paths;
use crate::template::{agent_argv_json, json_escape_content, shell_single_quote_content};
pub use crate::update::UpdatePolicy;

pub const DEFAULT_AGENT_NAME: &str = "Claude";
pub const DEFAULT_AGENT_COMMAND: &str =
    "gnome-terminal --title $title --working-directory $folder -- claude -p $prompt";
pub const DEFAULT_PROJECT_TITLE: &str = "Icarus";

const LEGACY_DEFAULT_AGENT: &str = "claude";
const LEGACY_DEFAULT_TEMPLATE: &str =
    "gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectProfile {
    pub name: String,
    pub folder: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub api_key: String,
    pub last_agent: String,
    pub last_project: String,
    pub agents: Vec<AgentProfile>,
    pub projects: Vec<ProjectProfile>,
    /// Update policy: `off`, `notify` or `auto` (default).
    pub update_policy: UpdatePolicy,
    /// Unix seconds of the last successful/attempted update check (0 = never).
    pub last_update_check: u64,
    /// Latest release version found by the updater, empty if none/current.
    pub available_version: String,
    /// Version installed by the updater that takes effect on the next launch;
    /// UI shows a restart notice while current != this. Empty if none.
    pub installed_update_version: String,
    /// Version for which the user dismissed the update notification.
    pub dismissed_version: String,
    /// GNOME accelerator string for the global hotkey (empty = disabled).
    pub hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            last_agent: DEFAULT_AGENT_NAME.to_string(),
            last_project: String::new(),
            agents: vec![AgentProfile {
                name: DEFAULT_AGENT_NAME.to_string(),
                command: DEFAULT_AGENT_COMMAND.to_string(),
            }],
            projects: Vec::new(),
            update_policy: UpdatePolicy::Auto,
            last_update_check: 0,
            available_version: String::new(),
            installed_update_version: String::new(),
            dismissed_version: String::new(),
            hotkey: String::new(),
        }
    }
}

#[derive(Default)]
struct Parsed {
    api_key: Option<String>,
    last_agent: Option<String>,
    last_project: Option<String>,
    update_policy: Option<String>,
    last_update_check: Option<String>,
    available_version: Option<String>,
    installed_update_version: Option<String>,
    dismissed_version: Option<String>,
    hotkey: Option<String>,
    legacy_agent: Option<String>,
    legacy_template: Option<String>,
    agents: Vec<(String, String)>,
    projects: Vec<(String, String)>,
    project_titles: Vec<(String, String)>,
    saw_agents: bool,
    saw_projects: bool,
    saw_titles: bool,
    has_legacy_global: bool,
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

    /// Parse configuration text, migrating the legacy `agent`/`template`
    /// format on the fly.
    pub fn parse(text: &str) -> Self {
        let parsed = parse_raw(text);
        let has_legacy_section_shape =
            parsed.saw_projects && !parsed.saw_agents && !parsed.saw_titles;
        let is_legacy = parsed.has_legacy_global || has_legacy_section_shape;
        if is_legacy {
            return build_legacy(parsed);
        }
        build_new(parsed)
    }

    /// Render the configuration to the on-disk text format.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str("# send-to-claude configuration\n");
        s.push_str("# Values are plain text; wrap in double quotes if a value has\n");
        s.push_str("# leading/trailing whitespace, quotes, backslashes or newlines.\n");
        s.push_str(&format!("api_key = {}\n", encode_value(&self.api_key)));
        s.push_str(&format!(
            "last_agent = {}\n",
            encode_value(&self.last_agent)
        ));
        s.push_str(&format!(
            "last_project = {}\n",
            encode_value(&self.last_project)
        ));
        s.push_str(&format!(
            "update_policy = {}\n",
            self.update_policy.as_str()
        ));
        s.push_str(&format!("last_update_check = {}\n", self.last_update_check));
        s.push_str(&format!(
            "available_version = {}\n",
            encode_value(&self.available_version)
        ));
        s.push_str(&format!(
            "installed_update_version = {}\n",
            encode_value(&self.installed_update_version)
        ));
        s.push_str(&format!(
            "dismissed_version = {}\n",
            encode_value(&self.dismissed_version)
        ));
        s.push_str(&format!("hotkey = {}\n", encode_value(&self.hotkey)));

        s.push_str("\n[agents]\n");
        for agent in &self.agents {
            s.push_str(&format!(
                "{} = {}\n",
                encode_key(&agent.name),
                encode_value(&agent.command)
            ));
        }

        s.push_str("\n[projects]\n");
        for project in &self.projects {
            s.push_str(&format!(
                "{} = {}\n",
                encode_key(&project.name),
                encode_value(&project.folder)
            ));
        }

        s.push_str("\n[project_titles]\n");
        for project in &self.projects {
            s.push_str(&format!(
                "{} = {}\n",
                encode_key(&project.name),
                encode_value(&project.title)
            ));
        }
        s
    }

    /// Save configuration to `path`, creating parent directories. The file is
    /// written atomically via a temporary file in the same directory and a
    /// rename. Rejects invalid profile names instead of silently losing them.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        for agent in &self.agents {
            validate_agent_name(&agent.name)
                .map_err(|e| format!("invalid agent name {:?}: {e}", agent.name))?;
        }
        for project in &self.projects {
            validate_project_name(&project.name)
                .map_err(|e| format!("invalid project name {:?}: {e}", project.name))?;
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

    pub fn agent_names(&self) -> Vec<String> {
        self.agents.iter().map(|a| a.name.clone()).collect()
    }

    pub fn project_names(&self) -> Vec<String> {
        self.projects.iter().map(|p| p.name.clone()).collect()
    }

    pub fn get_agent(&self, name: &str) -> Option<&AgentProfile> {
        let name = name.trim();
        self.agents.iter().find(|a| a.name == name)
    }

    pub fn get_project(&self, name: &str) -> Option<&ProjectProfile> {
        let name = name.trim();
        self.projects.iter().find(|p| p.name == name)
    }

    /// Add an agent profile or update the command of an existing one (order
    /// preserved). Invalid names are ignored here; use [`validate_agent_name`]
    /// for explicit error reporting (the UI validates before saving, and
    /// [`Config::save`] rejects invalid names).
    pub fn upsert_agent(&mut self, name: &str, command: &str) {
        let name = name.trim();
        let command = command.trim();
        if validate_agent_name(name).is_err() {
            return;
        }
        if let Some(agent) = self.agents.iter_mut().find(|a| a.name == name) {
            agent.command = command.to_string();
        } else {
            self.agents.push(AgentProfile {
                name: name.to_string(),
                command: command.to_string(),
            });
        }
        if self.last_agent.is_empty() {
            self.last_agent = name.to_string();
        }
    }

    /// Remove an agent profile by name. Returns true if it existed. If the
    /// selected agent was removed, selection falls back to the first remaining
    /// profile or an empty string.
    pub fn remove_agent(&mut self, name: &str) -> bool {
        let name = name.trim();
        let before = self.agents.len();
        self.agents.retain(|a| a.name != name);
        let removed = self.agents.len() != before;
        if removed && self.last_agent == name {
            self.last_agent = self
                .agents
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default();
        }
        removed
    }

    /// Add a project profile or update an existing one (order preserved).
    pub fn upsert_project(&mut self, name: &str, folder: &str, title: &str) {
        let name = name.trim();
        let folder = folder.trim();
        let title = title.trim();
        if validate_project_name(name).is_err() {
            return;
        }
        if let Some(project) = self.projects.iter_mut().find(|p| p.name == name) {
            project.folder = folder.to_string();
            project.title = title.to_string();
        } else {
            self.projects.push(ProjectProfile {
                name: name.to_string(),
                folder: folder.to_string(),
                title: title.to_string(),
            });
        }
        if self.last_project.is_empty() {
            self.last_project = name.to_string();
        }
    }

    /// Remove a project by name. Returns true if it existed. If the selected
    /// project was removed, selection falls back to the first remaining
    /// project or an empty string.
    pub fn remove_project(&mut self, name: &str) -> bool {
        let name = name.trim();
        let before = self.projects.len();
        self.projects.retain(|p| p.name != name);
        let removed = self.projects.len() != before;
        if removed && self.last_project == name {
            self.last_project = self
                .projects
                .first()
                .map(|p| p.name.clone())
                .unwrap_or_default();
        }
        removed
    }

    /// Selected (last used) agent profile, falling back to the first one.
    pub fn selected_agent(&self) -> Option<&AgentProfile> {
        if !self.last_agent.is_empty() {
            if let Some(agent) = self.get_agent(&self.last_agent) {
                return Some(agent);
            }
        }
        self.agents.first()
    }

    /// Selected (last used) project profile, falling back to the first one.
    pub fn selected_project(&self) -> Option<&ProjectProfile> {
        if !self.last_project.is_empty() {
            if let Some(project) = self.get_project(&self.last_project) {
                return Some(project);
            }
        }
        self.projects.first()
    }

    /// Select an existing agent profile by name. Empty string clears the
    /// selection. Unknown names leave the selection unchanged.
    pub fn set_last_agent(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.last_agent.clear();
            return;
        }
        if self.agents.iter().any(|a| a.name == name) {
            self.last_agent = name.to_string();
        }
    }

    /// Select an existing project profile by name. Empty string clears the
    /// selection. Unknown names leave the selection unchanged.
    pub fn set_last_project(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.last_project.clear();
            return;
        }
        if self.projects.iter().any(|p| p.name == name) {
            self.last_project = name.to_string();
        }
    }

    /// Record the Unix timestamp of the last update check.
    pub fn set_last_update_check(&mut self, unix_seconds: u64) {
        self.last_update_check = unix_seconds;
    }

    /// Drop update-state versions that are no longer relevant for the running
    /// build: an available/dismissed/installed version at or below the current
    /// version, and an available version no newer than an already installed
    /// pending update. Called by the UI on load and before saving updater
    /// results.
    pub fn normalize_update_state(&mut self) {
        let Some(current) = crate::update::Version::current() else {
            return;
        };
        let stale = |text: &str| {
            crate::update::Version::parse(text).is_some_and(|version| version <= current)
        };
        if stale(&self.available_version) {
            self.available_version.clear();
        }
        if stale(&self.installed_update_version) {
            self.installed_update_version.clear();
        }
        if stale(&self.dismissed_version) {
            self.dismissed_version.clear();
        }
        if let (Some(available), Some(installed)) = (
            crate::update::Version::parse(&self.available_version),
            crate::update::Version::parse(&self.installed_update_version),
        ) {
            if installed >= available {
                self.available_version.clear();
            }
        }
    }

    /// Find the project name whose folder matches `folder`.
    pub fn find_project_by_folder(&self, folder: &str) -> Option<&str> {
        let target = normalize_folder(folder);
        self.projects
            .iter()
            .find(|p| normalize_folder(&p.folder) == target)
            .map(|p| p.name.as_str())
    }

    /// Find a project for `folder`, creating one named after the folder's
    /// basename (with itself as title) if none exists. Returns the project name.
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
        while self.projects.iter().any(|p| p.name == name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        self.upsert_project(&name, folder, &name);
        name
    }

    /// DeepInfra API key: non-empty `api_key` from config, else non-empty
    /// `DEEPINFRA_API_KEY` environment variable, else `DEEPINFRA_API_KEY=...`
    /// from `~/.secrets`. Other keys in `~/.secrets` are ignored.
    pub fn resolve_api_key(&self) -> Option<String> {
        let env_value = std::env::var("DEEPINFRA_API_KEY").ok();
        self.resolve_api_key_with(env_value.as_deref(), &paths::secrets_path())
    }

    /// Testable API-key resolution with explicit environment value and
    /// secrets file path.
    pub fn resolve_api_key_with(
        &self,
        env_value: Option<&str>,
        secrets_path: &Path,
    ) -> Option<String> {
        if let Some(key) = nonempty_trimmed(&self.api_key) {
            return Some(key.to_string());
        }
        if let Some(key) = env_value.and_then(nonempty_trimmed) {
            return Some(key.to_string());
        }
        let text = fs::read_to_string(secrets_path).ok()?;
        parse_secrets_api_key(&text)
    }
}

fn parse_raw(text: &str) -> Parsed {
    let mut p = Parsed::default();
    let mut section: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            let name = line[1..line.len() - 1].trim().to_string();
            match name.as_str() {
                "agents" => p.saw_agents = true,
                "projects" => p.saw_projects = true,
                "project_titles" => p.saw_titles = true,
                _ => {}
            }
            section = Some(name);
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
            Some("agents") => p.agents.push((key, value)),
            Some("projects") => p.projects.push((key, value)),
            Some("project_titles") => p.project_titles.push((key, value)),
            Some(_) => { /* unknown section: ignore */ }
            None => match key.as_str() {
                "api_key" => p.api_key = Some(value),
                "last_agent" => p.last_agent = Some(value),
                "last_project" => p.last_project = Some(value),
                "update_policy" => p.update_policy = Some(value),
                "last_update_check" => p.last_update_check = Some(value),
                "available_version" => p.available_version = Some(value),
                "installed_update_version" => p.installed_update_version = Some(value),
                "dismissed_version" => p.dismissed_version = Some(value),
                "hotkey" => p.hotkey = Some(value),
                "agent" => {
                    p.has_legacy_global = true;
                    p.legacy_agent = Some(value);
                }
                "template" => {
                    p.has_legacy_global = true;
                    p.legacy_template = Some(value);
                }
                // Legacy `worktree` / `worktree_pattern` keys are ignored.
                _ => { /* unknown key: ignore */ }
            },
        }
    }
    p
}

fn fold_pairs(entries: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, value) in entries {
        if let Some((_, existing)) = out.iter_mut().find(|(k, _)| *k == key) {
            *existing = value;
        } else {
            out.push((key, value));
        }
    }
    out
}

fn update_fields(p: &Parsed) -> (UpdatePolicy, u64, String, String, String) {
    let policy = p
        .update_policy
        .as_deref()
        .map(UpdatePolicy::parse)
        .unwrap_or_default();
    let last_check = p
        .last_update_check
        .as_deref()
        .map(str::trim)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let available = p.available_version.clone().unwrap_or_default();
    let installed = p.installed_update_version.clone().unwrap_or_default();
    let dismissed = p.dismissed_version.clone().unwrap_or_default();
    (policy, last_check, available, installed, dismissed)
}

fn build_new(p: Parsed) -> Config {
    let (
        update_policy,
        last_update_check,
        available_version,
        installed_update_version,
        dismissed_version,
    ) = update_fields(&p);
    let agent_entries = if p.saw_agents {
        fold_pairs(p.agents)
    } else {
        vec![(
            DEFAULT_AGENT_NAME.to_string(),
            DEFAULT_AGENT_COMMAND.to_string(),
        )]
    };
    let agents: Vec<AgentProfile> = agent_entries
        .into_iter()
        .map(|(name, command)| AgentProfile { name, command })
        .collect();

    let titles = fold_pairs(p.project_titles);
    let projects: Vec<ProjectProfile> = fold_pairs(p.projects)
        .into_iter()
        .map(|(name, folder)| {
            let title = titles
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, t)| t.clone())
                .unwrap_or_else(|| name.clone());
            ProjectProfile {
                name,
                folder,
                title,
            }
        })
        .collect();

    let last_agent = p
        .last_agent
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && agents.iter().any(|a| a.name == *n))
        .map(str::to_string)
        .or_else(|| agents.first().map(|a| a.name.clone()))
        .unwrap_or_default();

    let last_project = p
        .last_project
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && projects.iter().any(|pr| pr.name == *n))
        .map(str::to_string)
        .or_else(|| projects.first().map(|pr| pr.name.clone()))
        .unwrap_or_default();

    Config {
        api_key: p.api_key.unwrap_or_default(),
        last_agent,
        last_project,
        agents,
        projects,
        update_policy,
        last_update_check,
        available_version,
        installed_update_version,
        dismissed_version,
        hotkey: p.hotkey.unwrap_or_default(),
    }
}

fn build_legacy(p: Parsed) -> Config {
    let (
        update_policy,
        last_update_check,
        available_version,
        installed_update_version,
        dismissed_version,
    ) = update_fields(&p);
    let old_agent = p.legacy_agent.as_deref().unwrap_or(LEGACY_DEFAULT_AGENT);
    let old_template = p
        .legacy_template
        .as_deref()
        .unwrap_or(LEGACY_DEFAULT_TEMPLATE);
    let command = migrate_legacy_command(old_template, old_agent);

    let mut titles = fold_pairs(p.project_titles);
    let projects: Vec<ProjectProfile> = fold_pairs(p.projects)
        .into_iter()
        .map(|(name, folder)| {
            let title = titles
                .iter()
                .position(|(k, _)| *k == name)
                .map(|i| titles.remove(i).1)
                .unwrap_or_else(|| name.clone());
            ProjectProfile {
                name,
                folder,
                title,
            }
        })
        .collect();

    let last_project = p
        .last_project
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && projects.iter().any(|pr| pr.name == *n))
        .map(str::to_string)
        .or_else(|| projects.first().map(|pr| pr.name.clone()))
        .unwrap_or_default();

    Config {
        api_key: p.api_key.unwrap_or_default(),
        last_agent: "Default".to_string(),
        last_project,
        agents: vec![AgentProfile {
            name: "Default".to_string(),
            command,
        }],
        projects,
        update_policy,
        last_update_check,
        available_version,
        installed_update_version,
        dismissed_version,
        hotkey: p.hotkey.unwrap_or_default(),
    }
}

/// Replace a `$name` / `${name}` placeholder (respecting the same identifier
/// boundaries as template expansion) with `value`, without rescanning the
/// inserted text.
fn replace_placeholder(input: &str, name: &str, value: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if i + 1 < bytes.len() && bytes[i + 1] == b'{' && input[i + 2..].starts_with(name) {
            let end = i + 2 + name.len();
            if bytes.get(end) == Some(&b'}') {
                out.push_str(value);
                i = end + 1;
                continue;
            }
        }
        if input[i + 1..].starts_with(name) {
            let end = i + 1 + name.len();
            let boundary = match input[end..].chars().next() {
                None => true,
                Some(c) => !(c.is_ascii_alphanumeric() || c == '_'),
            };
            if boundary {
                out.push_str(value);
                i = end;
                continue;
            }
        }
        out.push('$');
        i += 1;
    }
    out
}

/// Migrate a legacy template into a full agent profile command:
/// `$worktree` → `$folder`, `$agent_json`/`${agent_json}` → JSON argv array,
/// `$agent`/`${agent}` → old agent command raw.
fn migrate_legacy_command(old_template: &str, old_agent: &str) -> String {
    let t = old_template
        .replace("${worktree}", "$folder")
        .replace("$worktree", "$folder");
    let t = if t.contains("agent_json") {
        let argv = agent_argv_json(old_agent).unwrap_or_else(|_| {
            shell_single_quote_content(&format!("[\"{}\"]", json_escape_content(old_agent.trim())))
        });
        replace_placeholder(&t, "agent_json", &argv)
    } else {
        t
    };
    replace_placeholder(&t, "agent", old_agent)
}

/// Validate a profile name used as a config key.
///
/// Names are trimmed; empty names, surrounding whitespace and control
/// characters are rejected. `=`, leading `#`, spaces and non-ASCII characters
/// are allowed and quoted/escaped symmetrically on save/load.
pub fn validate_profile_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("name is empty".into());
    }
    if name.trim() != name {
        return Err("name has leading/trailing whitespace".into());
    }
    if name.chars().any(|c| c.is_control()) {
        return Err("name contains control characters".into());
    }
    Ok(())
}

/// Alias of [`validate_profile_name`] for agent profile names.
pub fn validate_agent_name(name: &str) -> Result<(), String> {
    validate_profile_name(name)
}

/// Alias of [`validate_profile_name`] for project profile names.
pub fn validate_project_name(name: &str) -> Result<(), String> {
    validate_profile_name(name)
}

/// Parse `DEEPINFRA_API_KEY=...` from `~/.secrets` text. Only that exact key is
/// read; whitespace and matching surrounding quotes are stripped.
pub fn parse_secrets_api_key(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "DEEPINFRA_API_KEY" {
            continue;
        }
        let value = value.trim();
        let value = if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value[1..value.len() - 1].trim()
        } else {
            value
        };
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn nonempty_trimmed(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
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
        assert_eq!(c.api_key, "");
        assert_eq!(c.last_agent, "Claude");
        assert_eq!(c.last_project, "");
        assert_eq!(c.agents.len(), 1);
        assert_eq!(c.agents[0].name, "Claude");
        assert_eq!(c.agents[0].command, DEFAULT_AGENT_COMMAND);
        assert!(!c.agents[0].command.contains("$agent"));
        assert!(c.projects.is_empty());
        let missing = temp_path("missing").join("nope.toml");
        assert_eq!(Config::load(&missing), Config::default());
        assert_eq!(Config::parse(""), Config::default());
    }

    #[test]
    fn parse_new_format_sections_titles_and_order() {
        let text = r#"
# leading comment
api_key = secret
last_agent = "Herdr Pi"
last_project = zeta

[agents]
Claude = gnome-terminal --title $title -- claude -p $prompt
Herdr Pi = herdr-app do 'worktree.new {"repo":"$folder_json","name":"$problem_title_json","argv":["limited","4G","2CPU","--","pi"],"task":"$prompt_json"}'
Claude = updated-command

[projects]
zeta = /tmp/zeta
alpha = "/tmp/alpha dir"
zeta = /tmp/zeta2
weird = "a \"quoted\" value"

[project_titles]
zeta = Zeta Title
alpha = "Alpha «Title»"
"#;
        let c = Config::parse(text);
        assert_eq!(c.api_key, "secret");
        assert_eq!(c.last_agent, "Herdr Pi");
        assert_eq!(c.last_project, "zeta");
        assert_eq!(c.agent_names(), vec!["Claude", "Herdr Pi"]);
        assert_eq!(c.get_agent("Claude").unwrap().command, "updated-command");
        assert_eq!(c.projects.len(), 3);
        assert_eq!(c.projects[0].name, "zeta");
        assert_eq!(c.projects[0].folder, "/tmp/zeta2");
        assert_eq!(c.projects[0].title, "Zeta Title");
        assert_eq!(c.projects[1].name, "alpha");
        assert_eq!(c.projects[1].folder, "/tmp/alpha dir");
        assert_eq!(c.projects[1].title, "Alpha «Title»");
        assert_eq!(c.projects[2].name, "weird");
        assert_eq!(c.projects[2].folder, "a \"quoted\" value");
        assert_eq!(c.projects[2].title, "weird");
        assert_eq!(c.get_agent("missing"), None);
        assert_eq!(c.get_project("missing"), None);
        assert_eq!(c.selected_agent().unwrap().name, "Herdr Pi");
        assert_eq!(c.selected_project().unwrap().name, "zeta");
    }

    #[test]
    fn roundtrip_save_load_and_atomic_save() {
        let dir = temp_path("roundtrip");
        let path = dir.join("nested").join("config.toml");
        let mut c = Config {
            api_key: "sk-test".to_string(),
            ..Default::default()
        };
        c.upsert_agent("Claude", "wezterm start --cwd $folder -- claude -p $prompt");
        c.upsert_agent("Herdr Pi", r#"herdr-app do '{"task":"$prompt_json"}'"#);
        c.upsert_project("proj one", "/home/user/my project", "My Project");
        c.upsert_project("proj2", "/tmp/p2", "P2");
        c.upsert_project("proj2", "/tmp/p2b", "P2b");
        c.set_last_agent("Herdr Pi");
        c.set_last_project("proj2");
        c.save(&path).unwrap();
        assert!(path.exists());
        let loaded = Config::load(&path);
        assert_eq!(loaded, c);
        assert_eq!(loaded.last_agent, "Herdr Pi");
        assert_eq!(loaded.last_project, "proj2");
        assert_eq!(loaded.get_project("proj2").unwrap().folder, "/tmp/p2b");
        assert_eq!(loaded.get_project("proj2").unwrap().title, "P2b");
        c.remove_agent("Herdr Pi");
        assert_eq!(c.last_agent, "Claude");
        c.remove_project("proj2");
        assert_eq!(c.projects.len(), 1);
        assert_eq!(c.last_project, "proj one");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn roundtrip_special_profile_names() {
        let mut c = Config::default();
        let names = [
            ("a=b", "/tmp/eq", "T=1"),
            ("#leading", "/tmp/hash", "#hash"),
            ("proj with spaces", "/tmp/spaces", "Title with spaces"),
            ("проект", "/tmp/cyrillic", "Проект"),
            ("quote\"and\\slash", "/tmp/q", "q \"title\""),
            ("[bracket]", "/tmp/bracket", "Bracket"),
            ("dots...", "/tmp/dots", "Dots"),
        ];
        for (i, (name, folder, title)) in names.iter().enumerate() {
            assert!(validate_project_name(name).is_ok(), "{name:?}");
            c.upsert_project(name, folder, title);
            let agent_name = format!("agent {i} {name}");
            assert!(validate_agent_name(&agent_name).is_ok());
            c.upsert_agent(&agent_name, "echo \"$prompt\"");
        }
        assert_eq!(c.projects.len(), names.len());
        let text = c.to_text();
        let loaded = Config::parse(&text);
        assert_eq!(loaded.projects, c.projects);
        assert_eq!(loaded.agents, c.agents);
        for (name, folder, title) in names {
            let p = loaded.get_project(name).unwrap();
            assert_eq!(p.folder, folder);
            assert_eq!(p.title, title);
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
    fn legacy_config_is_migrated_to_default_agent_profile() {
        let text = r#"
agent = claude
template = gnome-terminal --title $title --working-directory ${worktree} -- $agent -p $prompt
worktree = true
worktree_pattern = "{repo}.worktrees/{branch}"

[projects]
proj = /tmp/proj
"#;
        let c = Config::parse(text);
        assert_eq!(c.agents.len(), 1);
        assert_eq!(c.agents[0].name, "Default");
        assert_eq!(
            c.agents[0].command,
            "gnome-terminal --title $title --working-directory $folder -- claude -p $prompt"
        );
        assert_eq!(c.last_agent, "Default");
        assert_eq!(c.projects.len(), 1);
        assert_eq!(c.projects[0].name, "proj");
        assert_eq!(c.projects[0].folder, "/tmp/proj");
        assert_eq!(c.projects[0].title, "proj");
        assert_eq!(c.last_project, "proj");
        let saved = c.to_text();
        assert!(!saved.contains("worktree"));
        assert!(!saved.contains("worktree_pattern"));
        assert!(!saved.contains("$agent"));
        assert!(!saved.contains("branch"));
        let roundtrip = Config::parse(&saved);
        assert_eq!(roundtrip, c);
    }

    #[test]
    fn legacy_herdr_agent_json_is_inlined_with_quotes_and_cyrillic() {
        let text = r#"
agent = limited 4G 2CPU -- pi "привет мир" 'it''s'
template = herdr-app do 'worktree.new {"repo":"$folder_json","name":"$project_json","argv":$agent_json,"task":"$prompt_json"}'

[projects]
"проект = один" = "/tmp/проект"
"#;
        let c = Config::parse(text);
        let cmd = &c.agents[0].command;
        // The old template tokenizer treats '' as two adjacent single quotes;
        // use a valid old agent command here for the exact JSON check.
        assert!(cmd.contains(r#""repo":"$folder_json""#));
        assert!(cmd.contains(r#""argv":["limited","4G","2CPU","--","pi","привет мир","its"]"#));
        assert!(cmd.contains(r#""task":"$prompt_json""#));
        assert_eq!(c.projects[0].name, "проект = один");
        assert_eq!(c.projects[0].folder, "/tmp/проект");
        assert_eq!(c.projects[0].title, "проект = один");
    }

    #[test]
    fn legacy_template_without_agent_keeps_agent_ignored() {
        let text = r#"
agent = claude --model opus
template = my-launcher --cwd $folder -- $prompt
"#;
        let c = Config::parse(text);
        assert_eq!(c.agents[0].command, "my-launcher --cwd $folder -- $prompt");
    }

    #[test]
    fn legacy_only_projects_still_migrates() {
        let text = "[projects]\nfoo = /tmp/foo\n";
        let c = Config::parse(text);
        assert_eq!(c.agents[0].name, "Default");
        assert_eq!(
            c.agents[0].command,
            "gnome-terminal --title $title --working-directory $folder -- claude -p $prompt"
        );
        assert_eq!(c.projects[0].name, "foo");
        assert_eq!(c.last_project, "foo");
    }

    #[test]
    fn new_config_with_agents_and_projects_is_not_treated_as_legacy() {
        let text = r#"
api_key = k
last_agent = A
last_project = p

[agents]
A = $folder $prompt
"#;
        let c = Config::parse(text);
        assert_eq!(c.agents.len(), 1);
        assert_eq!(c.agents[0].name, "A");
        assert_eq!(c.agents[0].command, "$folder $prompt");
        // Only projects without agents/titles is legacy; with [agents] it is new.
        let text2 = "[agents]\nA = cmd\n[projects]\np = /tmp/p\n";
        let c2 = Config::parse(text2);
        assert_eq!(c2.projects[0].name, "p");
        assert_eq!(c2.projects[0].title, "p");
    }

    #[test]
    fn selection_falls_back_and_setters_only_choose_existing() {
        let mut c = Config::default();
        c.upsert_agent("Second", "echo 2");
        c.upsert_project("p1", "/tmp/p1", "P1");
        c.upsert_project("p2", "/tmp/p2", "P2");
        c.set_last_agent("Second");
        c.set_last_agent("Missing");
        assert_eq!(c.last_agent, "Second");
        assert_eq!(c.selected_agent().unwrap().name, "Second");
        c.remove_agent("Second");
        assert_eq!(c.last_agent, "Claude");
        assert_eq!(c.selected_agent().unwrap().name, "Claude");
        c.remove_agent("Claude");
        assert_eq!(c.last_agent, "");
        assert_eq!(c.selected_agent(), None);

        c.set_last_project("p2");
        assert_eq!(c.selected_project().unwrap().name, "p2");
        c.remove_project("p2");
        assert_eq!(c.last_project, "p1");
        assert_eq!(c.selected_project().unwrap().name, "p1");
        c.remove_project("p1");
        assert_eq!(c.last_project, "");
        assert_eq!(c.selected_project(), None);

        // Loading a config whose saved last_* points to a missing profile falls
        // back to the first remaining profile.
        let parsed = Config::parse(
            "last_agent = gone\nlast_project = gone\n[agents]\nA = cmd\n[projects]\nP = /tmp\n",
        );
        assert_eq!(parsed.last_agent, "A");
        assert_eq!(parsed.last_project, "P");
    }

    #[test]
    fn api_key_resolution_precedence_and_secrets_parsing() {
        let dir = temp_path("secrets");
        fs::create_dir_all(&dir).unwrap();
        let secrets = dir.join(".secrets");
        fs::write(
            &secrets,
            "# comment\nOTHER_KEY=nope\nDEEPINFRA_API_KEY = \"file-key\" \n",
        )
        .unwrap();

        let mut c = Config::default();
        assert_eq!(
            c.resolve_api_key_with(None, &secrets),
            Some("file-key".into())
        );
        assert_eq!(
            c.resolve_api_key_with(Some("  env-key "), &secrets),
            Some("env-key".into())
        );
        c.api_key = "  cfg-key  ".into();
        assert_eq!(
            c.resolve_api_key_with(Some("env-key"), &secrets),
            Some("cfg-key".into())
        );
        c.api_key = "   ".into();
        assert_eq!(
            c.resolve_api_key_with(Some("   "), &secrets),
            Some("file-key".into())
        );
        assert_eq!(c.resolve_api_key_with(None, &dir.join("missing")), None);
        assert_eq!(parse_secrets_api_key("OTHER=1\n"), None);
        assert_eq!(
            parse_secrets_api_key("DEEPINFRA_API_KEY='quoted key'\n"),
            Some("quoted key".into())
        );
        assert_eq!(parse_secrets_api_key("DEEPINFRA_API_KEY=\n"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_profile_names_are_rejected() {
        for bad in ["", "   ", " has space", "tab\tinside", "newline\ninside"] {
            assert!(validate_project_name(bad).is_err(), "{bad:?}");
            assert!(validate_agent_name(bad).is_err(), "{bad:?}");
        }
        let mut c = Config::default();
        c.projects.push(ProjectProfile {
            name: "bad\nname".into(),
            folder: "/tmp/x".into(),
            title: "".into(),
        });
        let path = temp_path("invalid").join("config.toml");
        assert!(c.save(&path).is_err());
        assert!(!path.exists());
        // Leading/trailing whitespace is normalized; invalid control chars
        // in upsert names are ignored.
        let mut c2 = Config::default();
        c2.upsert_agent(" bad\nname", "cmd");
        c2.upsert_project(" bad\nname", "/tmp", "T");
        assert_eq!(c2.agents.len(), 1);
        assert!(c2.projects.is_empty());
        c2.upsert_agent(" Second ", "cmd");
        assert_eq!(c2.agent_names(), vec!["Claude", "Second"]);
    }

    #[test]
    fn hotkey_config_default_parse_and_roundtrip() {
        let c = Config::default();
        assert_eq!(c.hotkey, "");
        let old = Config::parse("api_key = k\nlast_agent = Claude\n");
        assert_eq!(old.hotkey, "");
        let parsed = Config::parse("hotkey = <Super><Shift>s\n");
        assert_eq!(parsed.hotkey, "<Super><Shift>s");
        let mut c = Config {
            hotkey: "<Control><Alt>t".into(),
            ..Default::default()
        };
        c.upsert_agent("A", "cmd");
        c.upsert_project("P", "/tmp", "Title");
        c.api_key = "sk".into();
        c.available_version = "9.9.9".into();
        let round = Config::parse(&c.to_text());
        assert_eq!(round, c);
        let dir = temp_path("hotkey-fields");
        let path = dir.join("config.toml");
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        let _ = fs::remove_dir_all(&dir);
        let legacy = Config::parse("agent = claude\ntemplate = run $folder\nhotkey = <Super>h\n");
        assert_eq!(legacy.hotkey, "<Super>h");
    }

    #[test]
    fn update_fields_default_parse_and_roundtrip() {
        let c = Config::default();
        assert_eq!(c.update_policy, UpdatePolicy::Auto);
        assert_eq!(c.last_update_check, 0);
        assert_eq!(c.available_version, "");
        assert_eq!(c.installed_update_version, "");
        assert_eq!(c.dismissed_version, "");

        // Old configs without update keys keep defaults.
        let old = Config::parse("api_key = k\nlast_agent = Claude\n");
        assert_eq!(old.update_policy, UpdatePolicy::Auto);
        assert_eq!(old.last_update_check, 0);

        let text = "update_policy = notify\nlast_update_check = 1700000000\navailable_version = 1.0.20\ninstalled_update_version = 1.0.19\ndismissed_version = 1.0.18\n";
        let parsed = Config::parse(text);
        assert_eq!(parsed.update_policy, UpdatePolicy::Notify);
        assert_eq!(parsed.last_update_check, 1_700_000_000);
        assert_eq!(parsed.available_version, "1.0.20");
        assert_eq!(parsed.installed_update_version, "1.0.19");
        assert_eq!(parsed.dismissed_version, "1.0.18");

        for (raw, expected) in [
            ("off", UpdatePolicy::Off),
            ("notify", UpdatePolicy::Notify),
            ("auto", UpdatePolicy::Auto),
            ("bogus", UpdatePolicy::Auto),
        ] {
            let c = Config::parse(&format!("update_policy = {raw}\n"));
            assert_eq!(c.update_policy, expected, "{raw}");
        }

        // Invalid timestamp falls back to 0; keys survive legacy migration.
        let invalid_ts = Config::parse("last_update_check = soon\n");
        assert_eq!(invalid_ts.last_update_check, 0);
        let legacy = Config::parse(
            "agent = claude\ntemplate = run $folder\nupdate_policy = off\nlast_update_check = 42\navailable_version = 1.0.9\n",
        );
        assert_eq!(legacy.agents[0].name, "Default");
        assert_eq!(legacy.update_policy, UpdatePolicy::Off);
        assert_eq!(legacy.last_update_check, 42);
        assert_eq!(legacy.available_version, "1.0.9");
        let round = Config::parse(&legacy.to_text());
        assert_eq!(round, legacy);

        let mut c = Config {
            update_policy: UpdatePolicy::Off,
            ..Default::default()
        };
        c.set_last_update_check(123);
        c.available_version = "1.0.21".into();
        c.installed_update_version = "1.0.21".into();
        c.dismissed_version = "1.0.20".into();
        let round = Config::parse(&c.to_text());
        assert_eq!(round, c);
        let dir = temp_path("update-fields");
        let path = dir.join("config.toml");
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path), c);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_update_state_clears_stale_and_keeps_newer() {
        let cur = crate::update::Version::current().unwrap();
        let newer = crate::update::Version {
            major: cur.major,
            minor: cur.minor,
            patch: cur.patch + 1,
        };
        let mut c = Config {
            available_version: cur.to_string(),
            installed_update_version: cur.to_string(),
            dismissed_version: cur.to_string(),
            ..Default::default()
        };
        c.normalize_update_state();
        assert!(c.available_version.is_empty());
        assert!(c.installed_update_version.is_empty());
        assert!(c.dismissed_version.is_empty());

        c.available_version = newer.to_string();
        c.installed_update_version = newer.to_string();
        c.dismissed_version = newer.to_string();
        c.normalize_update_state();
        assert_eq!(c.installed_update_version, newer.to_string());
        assert_eq!(c.dismissed_version, newer.to_string());
        // An installed pending update supersedes the available notice.
        assert!(c.available_version.is_empty());

        c.available_version = newer.to_string();
        c.installed_update_version.clear();
        c.normalize_update_state();
        assert_eq!(c.available_version, newer.to_string());
    }

    #[test]
    fn project_helpers_and_folder_lookup() {
        let mut c = Config::default();
        let name = c.find_or_create_project_for_folder("/home/me/src/foo/");
        assert_eq!(name, "foo");
        assert_eq!(c.get_project("foo").unwrap().folder, "/home/me/src/foo/");
        assert_eq!(c.get_project("foo").unwrap().title, "foo");
        assert_eq!(c.find_project_by_folder("/home/me/src/foo"), Some("foo"));
        assert_eq!(
            c.find_or_create_project_for_folder("/home/me/src/foo"),
            "foo"
        );
        // Basename collision gets a suffix.
        assert_eq!(c.find_or_create_project_for_folder("/other/foo"), "foo-2");
        assert_eq!(c.projects.len(), 2);
        c.upsert_project("foo", "/new/location", "Foo");
        assert_eq!(c.get_project("foo").unwrap().folder, "/new/location");
        assert_eq!(c.projects.len(), 2);
    }
}
