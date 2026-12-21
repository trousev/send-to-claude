//! Form window: screenshot preview, three choices (agent / project / prompt)
//! and the settings modal (agents, projects, DeepInfra API key).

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

use send_to_claude::ai::generate_problem_meta;
use send_to_claude::config::{
    parse_secrets_api_key, validate_agent_name, validate_project_name, Config,
};
use send_to_claude::hotkey::{self, HotkeyStatus};
use send_to_claude::image::{encode_png_bytes, save_shot, scale_bilinear, RgbaImage};
use send_to_claude::paths;
use send_to_claude::template::{expand_template, launch, render_prompt, LaunchContext};
use send_to_claude::update::{Installed, UpdatePolicy};

use crate::ui::updater::{self, Phase, StatusTone, Updater, UpdaterView};

use crate::ui::gfx::{rgb, Canvas, Color, Fonts, Rect};
use crate::ui::keys::{
    advance_width, coalesce_consecutive, hotkey_from_keypress, key_action, keysym_to_char,
    nearest_boundary_advances, wrap_line_index, wrap_lines_advances, KeyAction, KeyState, Keymap,
    TextEdit, WrapLine,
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
const WARN: Color = rgb(0xf0c674);
const ROW_HOVER: Color = rgb(0x252c40);
const FIELD_HOVER: Color = rgb(0x111624);
const SELECTION_BG: Color = [0x3e, 0x5b, 0xd6, 0xd9];
const EDITOR_BG: Color = rgb(0x11141d);
const LIST_BG: Color = rgb(0x11141d);
const PANEL_BORDER: Color = rgb(0x3a4360);
const TAB_ACTIVE: Color = rgb(0x27335c);
const ROW_SELECTED: Color = rgb(0x283458);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsTab {
    Agents,
    Projects,
    Api,
    Hotkey,
    Updates,
}

impl SettingsTab {
    fn title(self) -> &'static str {
        match self {
            SettingsTab::Agents => "Агенты",
            SettingsTab::Projects => "Проекты",
            SettingsTab::Api => "DeepInfra",
            SettingsTab::Hotkey => "Горячая клавиша",
            SettingsTab::Updates => "Обновления",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsField {
    AgentName,
    AgentCommand,
    ProjectName,
    ProjectFolder,
    ProjectTitle,
    ApiKey,
}

impl SettingsField {
    fn multiline(self) -> bool {
        matches!(self, SettingsField::AgentCommand)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextFieldId {
    Prompt,
    Settings(SettingsField),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainWidget {
    AgentDropdown,
    ProjectDropdown,
    Prompt,
    SettingsBtn,
    CancelBtn,
    StartBtn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hover {
    None,
    Main(MainWidget),
    Tab(SettingsTab),
    SettingsField(SettingsField),
    AgentRow(usize),
    AgentNew,
    AgentSave,
    AgentDelete,
    ProjectRow(usize),
    ProjectNew,
    ProjectSave,
    ProjectDelete,
    ProjectBrowse,
    ApiSave,
    Policy(UpdatePolicy),
    UpdatesCheck,
    UpdatesInstall,
    UpdatesCancel,
    UpdatesDismiss,
    HotkeyRecord,
    HotkeyClear,
    SettingsDone,
    DropdownRow(usize),
    DirRow(usize),
    DirSelect,
    DirCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropdownKind {
    Agent,
    Project,
}

#[derive(Clone, Debug)]
struct Layout {
    scale: f32,
    win_w: i32,
    left_card: Rect,
    right_card: Rect,
    preview_area: Rect,
    agent_field: Rect,
    agent_preview: Rect,
    project_field: Rect,
    project_preview: Rect,
    prompt_input: Rect,
    settings_btn: Rect,
    cancel_btn: Rect,
    start_btn: Rect,
    status_rect: Rect,
    // Settings modal (logical fixed panel).
    settings_panel: Rect,
    tab_agents: Rect,
    tab_projects: Rect,
    tab_api: Rect,
    tab_hotkey: Rect,
    tab_updates: Rect,
    settings_done_btn: Rect,
    settings_status_rect: Rect,
    list_card: Rect,
    list_new_btn: Rect,
    list_area: Rect,
    editor_card: Rect,
    editor_save_btn: Rect,
    editor_delete_btn: Rect,
    agent_name_input: Rect,
    agent_command_input: Rect,
    agent_hint_rect: Rect,
    project_name_input: Rect,
    project_folder_input: Rect,
    project_browse_btn: Rect,
    project_title_input: Rect,
    project_hint_rect: Rect,
    api_key_input: Rect,
    api_hint_rect: Rect,
    // Hotkey tab.
    hotkey_card: Rect,
    hotkey_record_btn: Rect,
    hotkey_clear_btn: Rect,
    hotkey_status_rect: Rect,
    hotkey_hint_rect: Rect,
    // Updates tab.
    updates_card: Rect,
    updates_policy_auto: Rect,
    updates_policy_notify: Rect,
    updates_policy_off: Rect,
    updates_status_rect: Rect,
    updates_progress_rect: Rect,
    updates_check_btn: Rect,
    updates_install_btn: Rect,
    updates_cancel_btn: Rect,
    updates_dismiss_btn: Rect,
    // Directory picker geometry.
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
        Self {
            scale,
            win_w,
            left_card: r(28.0, 68.0, 520.0, 752.0),
            right_card: r(560.0, 68.0, 1012.0, 752.0),
            preview_area: r(48.0, 116.0, 480.0, 664.0),
            agent_field: r(584.0, 118.0, 964.0, 44.0),
            agent_preview: r(584.0, 168.0, 964.0, 22.0),
            project_field: r(584.0, 230.0, 964.0, 44.0),
            project_preview: r(584.0, 280.0, 964.0, 22.0),
            prompt_input: r(584.0, 342.0, 964.0, 306.0),
            settings_btn: r(1020.0, 832.0, 160.0, 52.0),
            cancel_btn: r(1196.0, 832.0, 160.0, 52.0),
            start_btn: r(1372.0, 832.0, 200.0, 52.0),
            status_rect: r(28.0, 820.0, 960.0, 72.0),
            settings_panel: r(60.0, 28.0, 1480.0, 844.0),
            tab_agents: r(88.0, 86.0, 150.0, 42.0),
            tab_projects: r(248.0, 86.0, 150.0, 42.0),
            tab_api: r(408.0, 86.0, 170.0, 42.0),
            tab_hotkey: r(588.0, 86.0, 210.0, 42.0),
            tab_updates: r(808.0, 86.0, 170.0, 42.0),
            settings_done_btn: r(1404.0, 788.0, 108.0, 48.0),
            settings_status_rect: r(88.0, 780.0, 1296.0, 58.0),
            list_card: r(88.0, 148.0, 340.0, 616.0),
            list_new_btn: r(104.0, 162.0, 308.0, 42.0),
            list_area: r(104.0, 216.0, 308.0, 520.0),
            editor_card: r(448.0, 148.0, 1064.0, 616.0),
            editor_save_btn: r(1310.0, 696.0, 176.0, 44.0),
            editor_delete_btn: r(1118.0, 696.0, 176.0, 44.0),
            agent_name_input: r(474.0, 188.0, 1012.0, 42.0),
            agent_command_input: r(474.0, 270.0, 1012.0, 210.0),
            agent_hint_rect: r(474.0, 496.0, 1012.0, 72.0),
            project_name_input: r(474.0, 188.0, 1012.0, 42.0),
            project_folder_input: r(474.0, 268.0, 930.0, 42.0),
            project_browse_btn: r(1414.0, 268.0, 72.0, 42.0),
            project_title_input: r(474.0, 350.0, 1012.0, 42.0),
            project_hint_rect: r(474.0, 410.0, 1012.0, 90.0),
            api_key_input: r(474.0, 202.0, 1012.0, 44.0),
            api_hint_rect: r(474.0, 266.0, 1012.0, 260.0),
            hotkey_card: r(88.0, 148.0, 1424.0, 616.0),
            hotkey_record_btn: r(120.0, 332.0, 560.0, 72.0),
            hotkey_clear_btn: r(700.0, 332.0, 220.0, 72.0),
            hotkey_status_rect: r(120.0, 432.0, 1360.0, 140.0),
            hotkey_hint_rect: r(120.0, 594.0, 1360.0, 140.0),
            updates_card: r(88.0, 148.0, 1424.0, 616.0),
            updates_policy_auto: r(120.0, 312.0, 442.0, 88.0),
            updates_policy_notify: r(578.0, 312.0, 442.0, 88.0),
            updates_policy_off: r(1036.0, 312.0, 442.0, 88.0),
            updates_status_rect: r(120.0, 424.0, 1360.0, 176.0),
            updates_progress_rect: r(144.0, 556.0, 1312.0, 12.0),
            updates_check_btn: r(120.0, 692.0, 240.0, 44.0),
            updates_install_btn: r(376.0, 692.0, 292.0, 44.0),
            updates_cancel_btn: r(684.0, 692.0, 160.0, 44.0),
            updates_dismiss_btn: r(860.0, 692.0, 240.0, 44.0),
            dir_panel: r(300.0, 56.0, 1000.0, 788.0),
            dir_list: r(324.0, 132.0, 952.0, 630.0),
            dir_select_btn: r(1036.0, 772.0, 220.0, 48.0),
            dir_cancel_btn: r(860.0, 772.0, 160.0, 48.0),
        }
    }

    fn main_hit(&self, x: i32, y: i32) -> Option<MainWidget> {
        let xf = x as f32;
        let yf = y as f32;
        let checks: &[(Rect, MainWidget)] = &[
            (self.agent_field, MainWidget::AgentDropdown),
            (self.project_field, MainWidget::ProjectDropdown),
            (self.prompt_input, MainWidget::Prompt),
            (self.settings_btn, MainWidget::SettingsBtn),
            (self.cancel_btn, MainWidget::CancelBtn),
            (self.start_btn, MainWidget::StartBtn),
        ];
        for (r, w) in checks {
            if r.contains(xf, yf) {
                return Some(*w);
            }
        }
        None
    }

    fn main_widget_rect(&self, w: MainWidget) -> Rect {
        match w {
            MainWidget::AgentDropdown => self.agent_field,
            MainWidget::ProjectDropdown => self.project_field,
            MainWidget::Prompt => self.prompt_input,
            MainWidget::SettingsBtn => self.settings_btn,
            MainWidget::CancelBtn => self.cancel_btn,
            MainWidget::StartBtn => self.start_btn,
        }
    }

    fn tab_rect(&self, tab: SettingsTab) -> Rect {
        match tab {
            SettingsTab::Agents => self.tab_agents,
            SettingsTab::Projects => self.tab_projects,
            SettingsTab::Api => self.tab_api,
            SettingsTab::Hotkey => self.tab_hotkey,
            SettingsTab::Updates => self.tab_updates,
        }
    }
}

fn settings_field_rect(l: &Layout, f: SettingsField) -> Rect {
    match f {
        SettingsField::AgentName => l.agent_name_input,
        SettingsField::AgentCommand => l.agent_command_input,
        SettingsField::ProjectName => l.project_name_input,
        SettingsField::ProjectFolder => l.project_folder_input,
        SettingsField::ProjectTitle => l.project_title_input,
        SettingsField::ApiKey => l.api_key_input,
    }
}

fn settings_field_order(tab: SettingsTab) -> &'static [SettingsField] {
    match tab {
        SettingsTab::Agents => &[SettingsField::AgentName, SettingsField::AgentCommand],
        SettingsTab::Projects => &[
            SettingsField::ProjectName,
            SettingsField::ProjectFolder,
            SettingsField::ProjectTitle,
        ],
        SettingsTab::Api => &[SettingsField::ApiKey],
        SettingsTab::Hotkey | SettingsTab::Updates => &[],
    }
}

fn first_settings_field(tab: SettingsTab) -> SettingsField {
    match tab {
        SettingsTab::Hotkey | SettingsTab::Updates => SettingsField::ApiKey,
        _ => settings_field_order(tab)[0],
    }
}

fn cycle_settings_focus(tab: SettingsTab, cur: SettingsField, forward: bool) -> SettingsField {
    let order = settings_field_order(tab);
    if order.is_empty() {
        return cur;
    }
    let Some(idx) = order.iter().position(|&f| f == cur) else {
        return first_settings_field(tab);
    };
    let n = order.len();
    if forward {
        order[(idx + 1) % n]
    } else {
        order[(idx + n - 1) % n]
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

/// Ctrl+, opens (or closes) settings; also accepts the Russian layout keysym
/// for the physical comma key.
fn is_settings_shortcut(keysym: u32, ctrl: bool, shift: bool, alt: bool, super_key: bool) -> bool {
    if !ctrl || shift || alt || super_key {
        return false;
    }
    matches!(keysym_to_char(keysym), Some(',' | 'б'))
}

// ---------- Directory picker / dropdown / drafts ----------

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
    kind: DropdownKind,
    scroll: usize,
}

#[derive(Clone, Debug)]
struct AgentDraft {
    original: Option<String>,
    name: TextEdit,
    command: TextEdit,
}

#[derive(Clone, Debug)]
struct ProjectDraft {
    original: Option<String>,
    name: TextEdit,
    folder: TextEdit,
    title: TextEdit,
    auto_name: bool,
    auto_title: bool,
}

#[derive(Clone, Debug)]
struct SettingsState {
    tab: SettingsTab,
    focus: SettingsField,
    agent_sel: Option<usize>,
    agent_scroll: usize,
    agent_draft: AgentDraft,
    confirm_delete_agent: bool,
    project_sel: Option<usize>,
    project_scroll: usize,
    project_draft: ProjectDraft,
    confirm_delete_project: bool,
    api_key: TextEdit,
    command_scroll: usize,
    message: Option<(String, bool)>,
    fallback_source: FallbackKey,
    hotkey_recording: bool,
    hotkey_status: Option<Result<HotkeyStatus, String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FallbackKey {
    Env,
    Secrets,
    None,
}

impl FallbackKey {
    fn detect() -> Self {
        if env::var("DEEPINFRA_API_KEY")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            return FallbackKey::Env;
        }
        if let Ok(text) = fs::read_to_string(paths::secrets_path()) {
            if parse_secrets_api_key(&text).is_some() {
                return FallbackKey::Secrets;
            }
        }
        FallbackKey::None
    }
}

impl SettingsState {
    fn new(config: &Config) -> Self {
        let mut s = Self {
            tab: SettingsTab::Agents,
            focus: SettingsField::AgentName,
            agent_sel: None,
            agent_scroll: 0,
            agent_draft: AgentDraft {
                original: None,
                name: TextEdit::new(""),
                command: TextEdit::new(""),
            },
            confirm_delete_agent: false,
            project_sel: None,
            project_scroll: 0,
            project_draft: ProjectDraft {
                original: None,
                name: TextEdit::new(""),
                folder: TextEdit::new(""),
                title: TextEdit::new(""),
                auto_name: true,
                auto_title: true,
            },
            confirm_delete_project: false,
            api_key: TextEdit::new(config.api_key.clone()),
            command_scroll: 0,
            message: None,
            fallback_source: FallbackKey::detect(),
            hotkey_recording: false,
            hotkey_status: None,
        };
        let agent_idx = config
            .selected_agent()
            .and_then(|sel| config.agents.iter().position(|a| a.name == sel.name));
        let project_idx = config
            .selected_project()
            .and_then(|sel| config.projects.iter().position(|p| p.name == sel.name));
        load_agent_selection(&mut s, config, agent_idx);
        load_project_selection(&mut s, config, project_idx);
        s
    }
}

fn load_agent_selection(s: &mut SettingsState, config: &Config, sel: Option<usize>) {
    s.agent_sel = sel.filter(|&i| i < config.agents.len());
    s.agent_scroll = 0;
    s.confirm_delete_agent = false;
    s.command_scroll = 0;
    match s.agent_sel.and_then(|i| config.agents.get(i)) {
        Some(agent) => {
            s.agent_draft = AgentDraft {
                original: Some(agent.name.clone()),
                name: TextEdit::new(agent.name.clone()),
                command: TextEdit::new(agent.command.clone()),
            };
        }
        None => {
            s.agent_draft = AgentDraft {
                original: None,
                name: TextEdit::new(""),
                command: TextEdit::new(""),
            };
        }
    }
}

fn load_project_selection(s: &mut SettingsState, config: &Config, sel: Option<usize>) {
    s.project_sel = sel.filter(|&i| i < config.projects.len());
    s.project_scroll = 0;
    s.confirm_delete_project = false;
    match s.project_sel.and_then(|i| config.projects.get(i)) {
        Some(project) => {
            s.project_draft = ProjectDraft {
                original: Some(project.name.clone()),
                name: TextEdit::new(project.name.clone()),
                folder: TextEdit::new(project.folder.clone()),
                title: TextEdit::new(project.title.clone()),
                auto_name: false,
                auto_title: false,
            };
        }
        None => {
            s.project_draft = ProjectDraft {
                original: None,
                name: TextEdit::new(""),
                folder: TextEdit::new(""),
                title: TextEdit::new(""),
                auto_name: true,
                auto_title: true,
            };
        }
    }
}

fn agent_draft_dirty(s: &SettingsState, config: &Config) -> bool {
    match s.agent_draft.original.as_deref() {
        Some(old) => {
            let saved = config.get_agent(old);
            let (saved_name, saved_command) = saved
                .map(|a| (a.name.as_str(), a.command.as_str()))
                .unwrap_or((old, ""));
            s.agent_draft.name.text() != saved_name || s.agent_draft.command.text() != saved_command
        }
        None => !s.agent_draft.name.text().is_empty() || !s.agent_draft.command.text().is_empty(),
    }
}

fn project_draft_dirty(s: &SettingsState, config: &Config) -> bool {
    match s.project_draft.original.as_deref() {
        Some(old) => {
            let saved = config.get_project(old);
            let (saved_name, saved_folder, saved_title) = saved
                .map(|p| (p.name.as_str(), p.folder.as_str(), p.title.as_str()))
                .unwrap_or((old, "", ""));
            s.project_draft.name.text() != saved_name
                || s.project_draft.folder.text() != saved_folder
                || s.project_draft.title.text() != saved_title
        }
        None => {
            !s.project_draft.name.text().is_empty()
                || !s.project_draft.folder.text().is_empty()
                || !s.project_draft.title.text().is_empty()
        }
    }
}

fn api_draft_dirty(s: &SettingsState, config: &Config) -> bool {
    s.api_key.text().trim() != config.api_key.trim()
}

fn editor_dirty(s: &SettingsState, config: &Config) -> bool {
    match s.tab {
        SettingsTab::Agents => agent_draft_dirty(s, config),
        SettingsTab::Projects => project_draft_dirty(s, config),
        SettingsTab::Api => api_draft_dirty(s, config),
        SettingsTab::Hotkey | SettingsTab::Updates => false,
    }
}

/// Validate and save the active settings editor into `config` atomically.
/// Returns Ok(true) if a profile/key was written, Ok(false) if nothing was dirty.
fn commit_agent(
    s: &mut SettingsState,
    config: &mut Config,
    cfg_path: &Path,
) -> Result<bool, String> {
    if !agent_draft_dirty(s, config) {
        return Ok(false);
    }
    let name = s.agent_draft.name.text().trim().to_string();
    let command = s.agent_draft.command.text().trim().to_string();
    if name.is_empty() {
        return Err("Укажите имя профиля агента.".into());
    }
    if let Err(e) = validate_agent_name(&name) {
        return Err(format!("Некорректное имя профиля: {e}"));
    }
    if command.is_empty() {
        return Err("Укажите команду запуска агента.".into());
    }
    let original = s.agent_draft.original.clone();
    if original.as_deref() != Some(name.as_str()) && config.agents.iter().any(|a| a.name == name) {
        return Err(format!("Профиль агента «{name}» уже существует."));
    }
    let mut next = config.clone();
    if let Some(old) = original.as_deref() {
        if let Some(agent) = next.agents.iter_mut().find(|a| a.name == old) {
            agent.name = name.clone();
            agent.command = command.clone();
        } else {
            next.agents.push(send_to_claude::config::AgentProfile {
                name: name.clone(),
                command: command.clone(),
            });
        }
        if next.last_agent == old || next.last_agent.trim().is_empty() {
            next.last_agent = name.clone();
        }
    } else {
        next.agents.push(send_to_claude::config::AgentProfile {
            name: name.clone(),
            command: command.clone(),
        });
        if next.last_agent.trim().is_empty() {
            next.last_agent = name.clone();
        }
    }
    next.save(cfg_path)?;
    *config = next;
    s.agent_draft.original = Some(name.clone());
    s.agent_draft.name.set_text(name.clone());
    s.agent_draft.command.set_text(command);
    s.agent_sel = config.agents.iter().position(|a| a.name == name);
    s.confirm_delete_agent = false;
    Ok(true)
}

fn commit_project(
    s: &mut SettingsState,
    config: &mut Config,
    cfg_path: &Path,
) -> Result<bool, String> {
    if !project_draft_dirty(s, config) {
        return Ok(false);
    }
    let name = s.project_draft.name.text().trim().to_string();
    let folder_raw = s.project_draft.folder.text().trim().to_string();
    let title = s.project_draft.title.text().trim().to_string();
    if name.is_empty() {
        return Err("Укажите имя профиля проекта.".into());
    }
    if let Err(e) = validate_project_name(&name) {
        return Err(format!("Некорректное имя профиля: {e}"));
    }
    if folder_raw.is_empty() {
        return Err("Укажите папку проекта.".into());
    }
    let folder = expand_folder(&folder_raw);
    match fs::metadata(&folder) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => return Err(format!("Это не папка: {folder}")),
        Err(_) => return Err(format!("Папка не найдена: {folder}")),
    }
    if title.is_empty() {
        return Err("Укажите заголовок проекта.".into());
    }
    let original = s.project_draft.original.clone();
    if original.as_deref() != Some(name.as_str()) && config.projects.iter().any(|p| p.name == name)
    {
        return Err(format!("Профиль проекта «{name}» уже существует."));
    }
    let mut next = config.clone();
    if let Some(old) = original.as_deref() {
        if let Some(project) = next.projects.iter_mut().find(|p| p.name == old) {
            project.name = name.clone();
            project.folder = folder.clone();
            project.title = title.clone();
        } else {
            next.projects.push(send_to_claude::config::ProjectProfile {
                name: name.clone(),
                folder: folder.clone(),
                title: title.clone(),
            });
        }
        if next.last_project == old || next.last_project.trim().is_empty() {
            next.last_project = name.clone();
        }
    } else {
        next.projects.push(send_to_claude::config::ProjectProfile {
            name: name.clone(),
            folder: folder.clone(),
            title: title.clone(),
        });
        if next.last_project.trim().is_empty() {
            next.last_project = name.clone();
        }
    }
    next.save(cfg_path)?;
    *config = next;
    s.project_draft.original = Some(name.clone());
    s.project_draft.name.set_text(name.clone());
    s.project_draft.folder.set_text(folder);
    s.project_draft.title.set_text(title);
    s.project_draft.auto_name = false;
    s.project_draft.auto_title = false;
    s.project_sel = config.projects.iter().position(|p| p.name == name);
    s.confirm_delete_project = false;
    Ok(true)
}

fn commit_api(s: &mut SettingsState, config: &mut Config, cfg_path: &Path) -> Result<bool, String> {
    if !api_draft_dirty(s, config) {
        return Ok(false);
    }
    let key = s.api_key.text().trim().to_string();
    let mut next = config.clone();
    next.api_key = key.clone();
    next.save(cfg_path)?;
    *config = next;
    s.api_key.set_text(key);
    Ok(true)
}

fn commit_active(
    s: &mut SettingsState,
    config: &mut Config,
    cfg_path: &Path,
) -> Result<bool, String> {
    match s.tab {
        SettingsTab::Agents => commit_agent(s, config, cfg_path),
        SettingsTab::Projects => commit_project(s, config, cfg_path),
        SettingsTab::Api => commit_api(s, config, cfg_path),
        SettingsTab::Hotkey | SettingsTab::Updates => Ok(false),
    }
}

fn try_commit_active(s: &mut SettingsState, config: &mut Config, cfg_path: &Path) -> bool {
    match commit_active(s, config, cfg_path) {
        Ok(_) => true,
        Err(e) => {
            s.message = Some((e, true));
            false
        }
    }
}

fn delete_selected_agent(
    s: &mut SettingsState,
    config: &mut Config,
    cfg_path: &Path,
) -> Result<bool, String> {
    let Some(old) = s.agent_draft.original.clone() else {
        return Ok(false);
    };
    let mut next = config.clone();
    if !next.remove_agent(&old) {
        return Ok(false);
    }
    next.save(cfg_path)?;
    *config = next;
    let sel = if config.agents.is_empty() {
        None
    } else {
        Some(s.agent_sel.unwrap_or(0).min(config.agents.len() - 1))
    };
    load_agent_selection(s, config, sel);
    Ok(true)
}

fn delete_selected_project(
    s: &mut SettingsState,
    config: &mut Config,
    cfg_path: &Path,
) -> Result<bool, String> {
    let Some(old) = s.project_draft.original.clone() else {
        return Ok(false);
    };
    let mut next = config.clone();
    if !next.remove_project(&old) {
        return Ok(false);
    }
    next.save(cfg_path)?;
    *config = next;
    let sel = if config.projects.is_empty() {
        None
    } else {
        Some(s.project_sel.unwrap_or(0).min(config.projects.len() - 1))
    };
    load_project_selection(s, config, sel);
    Ok(true)
}

fn apply_dir_selection(state: &mut FormState, folder: PathBuf) {
    if let Some(s) = state.settings.as_mut() {
        let path_str = folder.display().to_string();
        s.project_draft.folder.set_text(path_str);
        let derived = basename_of(&folder);
        if s.project_draft.name.text().trim().is_empty() || s.project_draft.auto_name {
            s.project_draft.name.set_text(derived.clone());
            s.project_draft.auto_name = true;
        }
        if s.project_draft.title.text().trim().is_empty() || s.project_draft.auto_title {
            s.project_draft.title.set_text(derived);
            s.project_draft.auto_title = true;
        }
        s.confirm_delete_project = false;
    }
    state.dir_picker = None;
    state.hover = Hover::None;
    state.dragging = None;
    state.last_click = None;
}

#[derive(Clone, Debug)]
struct FormState {
    prompt: TextEdit,
    prompt_scroll: usize,
    hover: Hover,
    message: Option<(String, bool)>,
    dropdown: Option<Dropdown>,
    settings: Option<SettingsState>,
    dir_picker: Option<DirPicker>,
    vertical_goal: Option<f32>,
    dragging: Option<TextFieldId>,
    last_click: Option<(Instant, TextFieldId, i32, i32)>,
}

impl FormState {
    fn set_message_error(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), true));
    }

    fn clear_message(&mut self) {
        self.message = None;
    }

    fn active_text_field(&self) -> Option<TextFieldId> {
        if self.dir_picker.is_some() {
            return None;
        }
        if let Some(s) = &self.settings {
            if matches!(s.tab, SettingsTab::Updates | SettingsTab::Hotkey) {
                None
            } else {
                Some(TextFieldId::Settings(s.focus))
            }
        } else if self.dropdown.is_none() {
            Some(TextFieldId::Prompt)
        } else {
            None
        }
    }

    fn text_field(&self, id: TextFieldId) -> &TextEdit {
        match id {
            TextFieldId::Prompt => &self.prompt,
            TextFieldId::Settings(f) => {
                let s = self.settings.as_ref().expect("settings open");
                match f {
                    SettingsField::AgentName => &s.agent_draft.name,
                    SettingsField::AgentCommand => &s.agent_draft.command,
                    SettingsField::ProjectName => &s.project_draft.name,
                    SettingsField::ProjectFolder => &s.project_draft.folder,
                    SettingsField::ProjectTitle => &s.project_draft.title,
                    SettingsField::ApiKey => &s.api_key,
                }
            }
        }
    }

    fn text_field_mut(&mut self, id: TextFieldId) -> &mut TextEdit {
        match id {
            TextFieldId::Prompt => &mut self.prompt,
            TextFieldId::Settings(f) => {
                let s = self.settings.as_mut().expect("settings open");
                match f {
                    SettingsField::AgentName => &mut s.agent_draft.name,
                    SettingsField::AgentCommand => &mut s.agent_draft.command,
                    SettingsField::ProjectName => &mut s.project_draft.name,
                    SettingsField::ProjectFolder => &mut s.project_draft.folder,
                    SettingsField::ProjectTitle => &mut s.project_draft.title,
                    SettingsField::ApiKey => &mut s.api_key,
                }
            }
        }
    }

    fn text_scroll(&self, id: TextFieldId) -> usize {
        match id {
            TextFieldId::Prompt => self.prompt_scroll,
            TextFieldId::Settings(SettingsField::AgentCommand) => self
                .settings
                .as_ref()
                .map(|s| s.command_scroll)
                .unwrap_or(0),
            TextFieldId::Settings(_) => 0,
        }
    }

    fn set_text_scroll(&mut self, id: TextFieldId, value: usize) {
        match id {
            TextFieldId::Prompt => self.prompt_scroll = value,
            TextFieldId::Settings(SettingsField::AgentCommand) => {
                if let Some(s) = self.settings.as_mut() {
                    s.command_scroll = value;
                }
            }
            TextFieldId::Settings(_) => {}
        }
    }

    fn focus_text_field(&mut self, id: TextFieldId) {
        if let TextFieldId::Settings(f) = id {
            if let Some(s) = self.settings.as_mut() {
                s.focus = f;
                match f {
                    SettingsField::AgentName | SettingsField::AgentCommand => {
                        s.confirm_delete_agent = false;
                    }
                    SettingsField::ProjectName
                    | SettingsField::ProjectFolder
                    | SettingsField::ProjectTitle => {
                        s.confirm_delete_project = false;
                    }
                    SettingsField::ApiKey => {}
                }
            }
        }
    }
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
    updater: RefCell<UpdaterView>,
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

fn multiline_metrics(rect: Rect, scale: f32) -> (Rect, f32, f32, usize) {
    let s = scale;
    let font_size = 16.0 * s;
    let line_h = font_size * 1.36;
    let pad_x = (14.0 * s) as i32;
    let pad_y = (8.0 * s) as i32;
    let inner = Rect::new(
        rect.x + pad_x,
        rect.y + pad_y,
        (rect.w - pad_x * 2).max(1),
        (rect.h - pad_y * 2).max(1),
    );
    let visible = ((inner.h as f32 / line_h).floor() as usize).max(1);
    (inner, font_size, line_h, visible)
}

#[allow(clippy::too_many_arguments)]
fn draw_text_area(
    canvas: &mut Canvas,
    view: &View,
    rect: Rect,
    edit: &TextEdit,
    scroll: usize,
    focused: bool,
    placeholder: &str,
    hovered: bool,
) {
    let s = view.scale;
    let radius = (10.0 * s) as i32;
    let bw = if focused {
        (2.0 * s).max(2.0) as i32
    } else {
        1
    };
    let border = if focused {
        ACCENT
    } else if hovered {
        rgb(0x3d4764)
    } else {
        FIELD_BORDER
    };
    let bg = if hovered && !focused {
        FIELD_HOVER
    } else {
        FIELD
    };
    draw_card(canvas, rect, radius, border, bg, bw);
    let (inner, font_size, line_h, visible) = multiline_metrics(rect, s);
    if inner.w <= 0 || inner.h <= 0 {
        return;
    }
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    view.with_prompt_lines(edit.text(), font_size, inner.w as f32, |lines| {
        let max_scroll = lines.len().saturating_sub(visible);
        let scroll = scroll.min(max_scroll);
        if edit.text.is_empty() {
            if !placeholder.is_empty() {
                let baseline = inner.y as f32 + font_size * 0.9;
                view.fonts.draw_text(
                    canvas,
                    placeholder,
                    inner.x as f32,
                    baseline,
                    font_size,
                    PLACEHOLDER,
                    false,
                    Some(inner),
                );
            }
        } else {
            if focused {
                if let Some((sel_a, sel_b)) = edit.selection_range() {
                    for vis_i in 0..visible.min(lines.len().saturating_sub(scroll)) {
                        let line = lines[scroll + vis_i];
                        let a = sel_a.max(line.start);
                        let b = sel_b.min(line.end);
                        if a < b {
                            let x0 =
                                inner.x as f32 + advance_width(&edit.text[line.start..a], &advance);
                            let x1 =
                                inner.x as f32 + advance_width(&edit.text[line.start..b], &advance);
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
                let text = &edit.text[line.start..line.end];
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
        if focused && !edit.has_selection() {
            let caret_line = wrap_line_index(lines, edit.cursor);
            if caret_line >= scroll && caret_line < scroll + visible {
                let line = lines[caret_line];
                let end = edit.cursor.min(line.end);
                let cx = advance_width(&edit.text[line.start..end], &advance);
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

fn draw_button_disabled(canvas: &mut Canvas, fonts: &Fonts, rect: Rect, label: &str, scale: f32) {
    let s = scale;
    canvas.fill_rounded_rect(rect, (10.0 * s) as i32, FIELD_DISABLED);
    draw_centered(canvas, fonts, rect, label, 16.0 * s, DISABLED_TEXT, true);
}

fn fit_with_ellipsis(fonts: &Fonts, text: &str, size: f32, max_w: f32) -> String {
    if fonts.measure(text, size, false) <= max_w {
        return text.to_string();
    }
    ellipsize_always(fonts, text, size, max_w)
}

/// Truncate to `max_w` and always append an ellipsis (used when more content
/// follows beyond the visible line limit).
fn ellipsize_always(fonts: &Fonts, text: &str, size: f32, max_w: f32) -> String {
    let ellipsis = "…";
    let ell_w = fonts.measure(ellipsis, size, false);
    if fonts.measure(text, size, false) + ell_w <= max_w {
        return format!("{text}{ellipsis}");
    }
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
    let advance = |ch: char| fonts.char_advance(ch, size, false);
    let wrapped = wrap_lines_advances(msg, width.max(1.0), &advance);
    let mut out = Vec::new();
    let total = wrapped.len();
    for (i, line) in wrapped.iter().take(max_lines).enumerate() {
        let text = &msg[line.start..line.end];
        if (i + 1 == max_lines && total > max_lines) || fonts.measure(text, size, false) > width {
            out.push(ellipsize_always(fonts, text, size, width));
        } else {
            out.push(text.to_string());
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_dropdown_box(
    canvas: &mut Canvas,
    fonts: &Fonts,
    rect: Rect,
    text: &str,
    is_empty_hint: bool,
    hovered: bool,
    open: bool,
    scale: f32,
) {
    let s = scale;
    let radius = (10.0 * s) as i32;
    let bw = if open { (2.0 * s).max(2.0) as i32 } else { 1 };
    let border = if open {
        ACCENT
    } else if hovered {
        rgb(0x3d4764)
    } else {
        FIELD_BORDER
    };
    let bg = if hovered && !open { FIELD_HOVER } else { FIELD };
    draw_card(canvas, rect, radius, border, bg, bw);
    let pad_x = (14.0 * s) as i32;
    let inner = Rect::new(
        rect.x + pad_x,
        rect.y + (4.0 * s) as i32,
        (rect.w - pad_x * 2 - (22.0 * s) as i32).max(1),
        rect.h - (8.0 * s) as i32,
    );
    let font_size = 16.0 * s;
    let baseline = rect.y as f32 + rect.h as f32 / 2.0 + font_size * 0.34;
    let shown = fit_with_ellipsis(fonts, text, font_size, inner.w as f32);
    fonts.draw_text(
        canvas,
        &shown,
        inner.x as f32,
        baseline,
        font_size,
        if is_empty_hint { PLACEHOLDER } else { TEXT },
        false,
        Some(inner),
    );
    let chev = "▾";
    let cw = fonts.measure(chev, 18.0 * s, true);
    fonts.draw_text(
        canvas,
        chev,
        (rect.x + rect.w) as f32 - (16.0 * s) - cw,
        baseline,
        18.0 * s,
        if open { ACCENT } else { rgb(0xdfe4f2) },
        true,
        None,
    );
}

// ---------- Settings drawing ----------

fn draw_settings_field(canvas: &mut Canvas, view: &View, state: &FormState, field: SettingsField) {
    let s = view.scale;
    let fonts = view.fonts;
    let layout = &view.layout;
    let Some(settings) = state.settings.as_ref() else {
        return;
    };
    let focused = settings.focus == field;
    let hovered = state.hover == Hover::SettingsField(field);
    let rect = settings_field_rect(layout, field);
    match field {
        SettingsField::AgentName => draw_single_line(
            canvas,
            fonts,
            rect,
            &settings.agent_draft.name,
            focused,
            "Например: Claude",
            false,
            s,
            hovered,
        ),
        SettingsField::AgentCommand => draw_text_area(
            canvas,
            view,
            rect,
            &settings.agent_draft.command,
            settings.command_scroll,
            focused,
            "Полная команда запуска, например: xterm -e claude -p $prompt",
            hovered,
        ),
        SettingsField::ProjectName => draw_single_line(
            canvas,
            fonts,
            rect,
            &settings.project_draft.name,
            focused,
            "Например: Icarus",
            false,
            s,
            hovered,
        ),
        SettingsField::ProjectFolder => draw_single_line(
            canvas,
            fonts,
            rect,
            &settings.project_draft.folder,
            focused,
            "/путь/к/репозиторию",
            false,
            s,
            hovered,
        ),
        SettingsField::ProjectTitle => draw_single_line(
            canvas,
            fonts,
            rect,
            &settings.project_draft.title,
            focused,
            "Заголовок окна/задачи",
            false,
            s,
            hovered,
        ),
        SettingsField::ApiKey => draw_single_line(
            canvas,
            fonts,
            rect,
            &settings.api_key,
            focused,
            "sk-…",
            false,
            s,
            hovered,
        ),
    }
}

fn list_row_h(scale: f32) -> i32 {
    (48.0 * scale) as i32
}

fn list_visible(layout: &Layout) -> usize {
    let row_h = list_row_h(layout.scale).max(1);
    (layout.list_area.h / row_h).max(1) as usize
}

fn row_at(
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

fn draw_profile_list(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    names: &[String],
    selected: Option<usize>,
    scroll: usize,
    hover: impl Fn(usize) -> Hover,
) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let row_h = list_row_h(s);
    let visible = list_visible(l);
    let max_scroll = names.len().saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    if names.is_empty() {
        let hint = "Пока нет профилей.\nНажмите «+ Новый».";
        for (i, line) in hint.lines().enumerate() {
            fonts.draw_text(
                canvas,
                line,
                l.list_area.x as f32 + 8.0 * s,
                l.list_area.y as f32 + (28.0 + i as f32 * 22.0) * s,
                14.0 * s,
                MUTED,
                false,
                Some(l.list_area),
            );
        }
        return;
    }
    for vis_i in 0..visible {
        let idx = scroll + vis_i;
        let Some(name) = names.get(idx) else {
            break;
        };
        let row = Rect::new(
            l.list_area.x,
            l.list_area.y + vis_i as i32 * row_h,
            l.list_area.w - (10.0 * s) as i32,
            row_h - (4.0 * s) as i32,
        );
        let is_selected = selected == Some(idx);
        if is_selected {
            canvas.fill_rounded_rect(row, (7.0 * s) as i32, ROW_SELECTED);
            canvas.fill_rounded_rect(
                Rect::new(
                    row.x + (2.0 * s) as i32,
                    row.y + (8.0 * s) as i32,
                    (3.0 * s) as i32,
                    row.h - (16.0 * s) as i32,
                ),
                (2.0 * s) as i32,
                ACCENT,
            );
        } else if state.hover == hover(idx) {
            canvas.fill_rounded_rect(row, (7.0 * s) as i32, ROW_HOVER);
        }
        let avail = (row.w - (28.0 * s) as i32).max(1) as f32;
        let shown = fit_with_ellipsis(fonts, name, 15.0 * s, avail);
        let baseline = row.y as f32 + row.h as f32 / 2.0 + 15.0 * s * 0.36;
        fonts.draw_text(
            canvas,
            &shown,
            (row.x + (16.0 * s) as i32) as f32,
            baseline,
            15.0 * s,
            if is_selected { rgb(0xffffff) } else { TEXT },
            is_selected,
            Some(row),
        );
    }
    if names.len() > visible {
        scrollbar(
            canvas,
            Rect::new(
                l.list_area.x + l.list_area.w - (8.0 * s) as i32,
                l.list_area.y,
                (8.0 * s) as i32,
                l.list_area.h,
            ),
            names.len(),
            visible,
            scroll,
            s,
        );
    }
}

fn draw_dirty_marker(canvas: &mut Canvas, view: &View, dirty: bool) {
    if !dirty {
        return;
    }
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let text = "● Не сохранено";
    let w = fonts.measure(text, 13.0 * s, false);
    let x = (l.editor_card.x + l.editor_card.w) as f32 - (24.0 * s) - w;
    fonts.draw_text(
        canvas,
        text,
        x,
        l.editor_card.y as f32 + 28.0 * s,
        13.0 * s,
        WARN,
        false,
        None,
    );
}

fn draw_hint_lines(
    canvas: &mut Canvas,
    view: &View,
    rect: Rect,
    lines: &[(&str, Color)],
    size: f32,
) {
    let s = view.scale;
    for (i, (line, color)) in lines.iter().enumerate() {
        view.fonts.draw_text(
            canvas,
            line,
            rect.x as f32,
            rect.y as f32 + (16.0 + i as f32 * 20.0) * s,
            size * s,
            *color,
            false,
            Some(rect),
        );
    }
}

fn draw_updates(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
    _settings: &SettingsState,
) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let uv = view.updater.borrow();
    let can_install = uv.installed_path.is_some() && uv.install_writable;

    draw_card(
        canvas,
        l.updates_card,
        (12.0 * s) as i32,
        FIELD_BORDER,
        EDITOR_BG,
        1,
    );

    let x = l.updates_card.x + (32.0 * s) as i32;
    draw_label(
        canvas,
        fonts,
        "Обновления",
        x,
        l.updates_card.y + (42.0 * s) as i32,
        20.0 * s,
        TEXT,
    );
    draw_label(
        canvas,
        fonts,
        &format!("Текущая версия: {}", updater::current_label()),
        x,
        l.updates_card.y + (78.0 * s) as i32,
        15.0 * s,
        TEXT,
    );
    let now = send_to_claude::timeutil::unix_seconds();
    draw_label(
        canvas,
        fonts,
        &format!(
            "Последняя проверка: {}",
            updater::format_last_check(now, config.last_update_check)
        ),
        x,
        l.updates_card.y + (102.0 * s) as i32,
        13.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Политика обновлений",
        x,
        l.updates_card.y + (144.0 * s) as i32,
        13.0 * s,
        MUTED,
    );

    for (policy, rect) in [
        (UpdatePolicy::Auto, l.updates_policy_auto),
        (UpdatePolicy::Notify, l.updates_policy_notify),
        (UpdatePolicy::Off, l.updates_policy_off),
    ] {
        let active = config.update_policy == policy;
        let hovered = state.hover == Hover::Policy(policy);
        let (border, fill) = if active {
            (ACCENT, TAB_ACTIVE)
        } else if hovered {
            (rgb(0x3d4764), BUTTON_HOVER)
        } else {
            (FIELD_BORDER, BUTTON)
        };
        draw_card(
            canvas,
            rect,
            (10.0 * s) as i32,
            border,
            fill,
            if active { (2.0 * s).max(2.0) as i32 } else { 1 },
        );
        let tx = rect.x + (18.0 * s) as i32;
        let title = updater::policy_title(policy);
        let title_color = if active { rgb(0xffffff) } else { TEXT };
        fonts.draw_text(
            canvas,
            title,
            tx as f32,
            rect.y as f32 + 30.0 * s,
            15.0 * s,
            title_color,
            true,
            Some(rect),
        );
        let desc = updater::policy_description(policy);
        let desc_shown = fit_with_ellipsis(
            fonts,
            desc,
            12.5 * s,
            (rect.w - (36.0 * s) as i32).max(1) as f32,
        );
        fonts.draw_text(
            canvas,
            &desc_shown,
            tx as f32,
            rect.y as f32 + 54.0 * s,
            12.5 * s,
            if active { rgb(0xd9e2ff) } else { MUTED },
            false,
            Some(rect),
        );
        if active {
            fonts.draw_text(
                canvas,
                "✓",
                (rect.x + rect.w) as f32 - (28.0 * s),
                rect.y as f32 + 30.0 * s,
                16.0 * s,
                ACCENT_HOVER,
                true,
                Some(rect),
            );
        }
        if policy == UpdatePolicy::Auto && !can_install {
            fonts.draw_text(
                canvas,
                "только AppImage",
                tx as f32,
                rect.y as f32 + 74.0 * s,
                11.0 * s,
                WARN,
                false,
                Some(rect),
            );
        }
    }

    let status = updater::status_text(&uv.phase, config, can_install, now);
    draw_card(
        canvas,
        l.updates_status_rect,
        (10.0 * s) as i32,
        FIELD_BORDER,
        FIELD,
        1,
    );
    let sx = l.updates_status_rect.x + (24.0 * s) as i32;
    let sy = l.updates_status_rect.y;
    let headline_color = match status.tone {
        StatusTone::Error => ERROR,
        StatusTone::Warn => WARN,
        StatusTone::Info => INFO,
        StatusTone::Normal => TEXT,
    };
    let detail_color = match status.tone {
        StatusTone::Error => ERROR,
        _ => MUTED,
    };
    let headline = fit_with_ellipsis(
        fonts,
        &status.headline,
        16.0 * s,
        (l.updates_status_rect.w - (48.0 * s) as i32).max(1) as f32,
    );
    fonts.draw_text(
        canvas,
        &headline,
        sx as f32,
        sy as f32 + 34.0 * s,
        16.0 * s,
        headline_color,
        true,
        Some(l.updates_status_rect),
    );
    let detail_rect = Rect::new(
        sx,
        sy + (46.0 * s) as i32,
        l.updates_status_rect.w - (48.0 * s) as i32,
        (96.0 * s) as i32,
    );
    let detail_lines = status_lines(fonts, &status.detail, 13.5 * s, detail_rect.w as f32, 3);
    for (i, line) in detail_lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        fonts.draw_text(
            canvas,
            line,
            detail_rect.x as f32,
            detail_rect.y as f32 + (17.0 + i as f32 * 20.0) * s,
            13.5 * s,
            detail_color,
            false,
            Some(detail_rect),
        );
    }
    if let Some((received, total)) = status.progress {
        let track = l.updates_progress_rect;
        canvas.fill_rounded_rect(track, (6.0 * s) as i32, rgb(0x22283a));
        if let Some(percent) = updater::progress_percent(received, total) {
            let fill_w = ((track.w as f64) * percent as f64 / 100.0).round() as i32;
            if fill_w > 0 {
                canvas.fill_rounded_rect(
                    Rect::new(track.x, track.y, fill_w.max(4), track.h),
                    (6.0 * s) as i32,
                    ACCENT,
                );
            }
        }
    }

    let note = if !can_install {
        if uv.installed_path.is_some() {
            "Автоустановка недоступна: установленный образ защищён от записи."
        } else {
            "Автоустановка доступна только при запуске из AppImage."
        }
    } else {
        "Обновление заменит текущий AppImage; новая версия вступит в силу после перезапуска."
    };
    fonts.draw_text(
        canvas,
        note,
        x as f32,
        l.updates_card.y as f32 + 486.0 * s,
        13.0 * s,
        MUTED,
        false,
        Some(l.updates_card),
    );
    if can_install {
        if let Some(path) = &uv.installed_path {
            let shown = fit_with_ellipsis(
                fonts,
                &format!("Установленный образ: {}", path.display()),
                12.5 * s,
                (l.updates_card.w - (64.0 * s) as i32).max(1) as f32,
            );
            fonts.draw_text(
                canvas,
                &shown,
                x as f32,
                l.updates_card.y as f32 + 510.0 * s,
                12.5 * s,
                PLACEHOLDER,
                false,
                Some(l.updates_card),
            );
        }
    }
    fonts.draw_text(
        canvas,
        "Фоновая проверка при запуске: не чаще раза в 24 ч; после ошибки — повтор через 6 ч.",
        x as f32,
        l.updates_card.y as f32 + 534.0 * s,
        12.5 * s,
        PLACEHOLDER,
        false,
        Some(l.updates_card),
    );

    let busy = uv.phase.is_busy();
    if busy || matches!(uv.phase, Phase::Checking) {
        draw_button_disabled(canvas, fonts, l.updates_check_btn, "Проверяю…", s);
    } else {
        draw_button(
            canvas,
            fonts,
            l.updates_check_btn,
            "Проверить сейчас",
            state.hover == Hover::UpdatesCheck,
            false,
            s,
        );
    }
    let available_version = match &uv.phase {
        Phase::Available { version } => Some(version.clone()),
        _ => None,
    };
    let installable = updater::available_to_install(config).is_some();
    let install_enabled = installable && can_install && !busy;
    let install_label = if matches!(uv.phase, Phase::Available { .. }) {
        "Скачать и установить"
    } else {
        "Установить"
    };
    if install_enabled {
        draw_button(
            canvas,
            fonts,
            l.updates_install_btn,
            install_label,
            state.hover == Hover::UpdatesInstall,
            true,
            s,
        );
    } else {
        draw_button_disabled(canvas, fonts, l.updates_install_btn, install_label, s);
    }
    if busy {
        draw_button(
            canvas,
            fonts,
            l.updates_cancel_btn,
            "Отменить",
            state.hover == Hover::UpdatesCancel,
            false,
            s,
        );
    } else {
        draw_button_disabled(canvas, fonts, l.updates_cancel_btn, "Отменить", s);
    }
    let can_dismiss = available_version
        .as_deref()
        .is_some_and(|v| config.dismissed_version.trim() != v);
    if can_dismiss {
        draw_button(
            canvas,
            fonts,
            l.updates_dismiss_btn,
            "Не напоминать",
            state.hover == Hover::UpdatesDismiss,
            false,
            s,
        );
    } else {
        draw_button_disabled(canvas, fonts, l.updates_dismiss_btn, "Не напоминать", s);
    }
}

fn canonical_accel_or_raw(s: &str) -> String {
    hotkey::canonicalize_accelerator(s).unwrap_or_else(|_| s.trim().to_string())
}

fn hotkey_has_registration(settings: &SettingsState) -> bool {
    matches!(
        &settings.hotkey_status,
        Some(Ok(st)) if st.listed
            || !st.binding.trim().is_empty()
            || !st.command.trim().is_empty()
            || !st.name.trim().is_empty()
    )
}

fn hotkey_can_clear(config: &Config, settings: &SettingsState) -> bool {
    !config.hotkey.trim().is_empty() || hotkey_has_registration(settings)
}

fn draw_hotkey(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
    settings: &SettingsState,
) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;

    draw_card(
        canvas,
        l.hotkey_card,
        (12.0 * s) as i32,
        FIELD_BORDER,
        EDITOR_BG,
        1,
    );
    let x = l.hotkey_card.x + (32.0 * s) as i32;
    let y = l.hotkey_card.y;
    draw_label(
        canvas,
        fonts,
        "Горячая клавиша",
        x,
        y + (42.0 * s) as i32,
        20.0 * s,
        TEXT,
    );
    draw_label(
        canvas,
        fonts,
        "Текущая комбинация",
        x,
        y + (88.0 * s) as i32,
        13.0 * s,
        MUTED,
    );
    let has_hotkey = !config.hotkey.trim().is_empty();
    let current = if has_hotkey {
        hotkey::display_accelerator(&config.hotkey)
    } else {
        "не задана".to_string()
    };
    fonts.draw_text(
        canvas,
        &current,
        x as f32,
        y as f32 + 140.0 * s,
        32.0 * s,
        if has_hotkey { TEXT } else { PLACEHOLDER },
        true,
        Some(l.hotkey_card),
    );
    if has_hotkey {
        let canon = fit_with_ellipsis(
            fonts,
            &format!("В конфиге: {}", config.hotkey),
            12.5 * s,
            (l.hotkey_card.w - (64.0 * s) as i32).max(1) as f32,
        );
        fonts.draw_text(
            canvas,
            &canon,
            x as f32,
            y as f32 + 168.0 * s,
            12.5 * s,
            PLACEHOLDER,
            false,
            Some(l.hotkey_card),
        );
    }

    // Large recorder button / active recording box.
    let rec = l.hotkey_record_btn;
    if settings.hotkey_recording {
        let border = ACCENT_HOVER;
        canvas.fill_rounded_rect(rec, (14.0 * s) as i32, border);
        let inner = rec.inset((3.0 * s).round().max(1.0) as i32);
        canvas.fill_rounded_rect(inner, (11.0 * s) as i32, TAB_ACTIVE);
        draw_centered(
            canvas,
            fonts,
            rec,
            "Нажмите комбинацию… (Esc — отмена)",
            17.0 * s,
            rgb(0xffffff),
            true,
        );
    } else {
        let hovered = state.hover == Hover::HotkeyRecord;
        let bg = if hovered { ACCENT_HOVER } else { ACCENT };
        canvas.fill_rounded_rect(rec, (14.0 * s) as i32, bg);
        draw_centered(
            canvas,
            fonts,
            rec,
            if has_hotkey {
                "Записать заново"
            } else {
                "Записать комбинацию"
            },
            18.0 * s,
            rgb(0xffffff),
            true,
        );
    }
    let clear_rect = l.hotkey_clear_btn;
    if hotkey_can_clear(config, settings) && !settings.hotkey_recording {
        draw_button(
            canvas,
            fonts,
            clear_rect,
            "Очистить",
            state.hover == Hover::HotkeyClear,
            false,
            s,
        );
    } else {
        draw_button_disabled(canvas, fonts, clear_rect, "Очистить", s);
    }

    // Registration/status card.
    let sr = l.hotkey_status_rect;
    draw_card(canvas, sr, (10.0 * s) as i32, FIELD_BORDER, FIELD, 1);
    let mut lines: Vec<(String, Color)> = Vec::new();
    match &settings.hotkey_status {
        None => lines.push((
            "Статус GNOME ещё не запрошен — откройте вкладку или нажмите «Записать».".to_string(),
            MUTED,
        )),
        Some(Err(e)) => {
            lines.push(("gsettings недоступен.".to_string(), ERROR));
            lines.push((e.clone(), ERROR));
            lines.push((
                "Горячая клавиша GNOME требует настроенного gsettings/dconf в сессии GNOME."
                    .to_string(),
                MUTED,
            ));
        }
        Some(Ok(st)) => {
            if st.listed && !st.binding.trim().is_empty() {
                lines.push((
                    format!(
                        "Зарегистрировано в GNOME: {} → {}",
                        hotkey::display_accelerator(&st.binding),
                        st.command
                    ),
                    INFO,
                ));
                let same = has_hotkey
                    && canonical_accel_or_raw(&st.binding)
                        == canonical_accel_or_raw(&config.hotkey);
                if same {
                    lines.push((
                        "Комбинация в GNOME совпадает с настройками приложения.".to_string(),
                        MUTED,
                    ));
                } else if has_hotkey {
                    lines.push((
                        "В GNOME записана другая комбинация — нажмите «Записать заново», чтобы обновить."
                            .to_string(),
                        WARN,
                    ));
                } else {
                    lines.push((
                        "В конфиге клавиша не задана, но в GNOME осталась регистрация — нажмите «Очистить»."
                            .to_string(),
                        WARN,
                    ));
                }
            } else if st.listed {
                lines.push((
                    "Путь send-to-claude есть в GNOME, но комбинация не задана.".to_string(),
                    WARN,
                ));
            } else if !has_hotkey {
                lines.push((
                    "В GNOME горячая клавиша не зарегистрирована.".to_string(),
                    MUTED,
                ));
            } else {
                lines.push((
                    "Не зарегистрировано в GNOME — нажмите «Записать», чтобы зарегистрировать."
                        .to_string(),
                    WARN,
                ));
            }
        }
    }
    let inner_w = (sr.w - (48.0 * s) as i32).max(1) as f32;
    for (i, (line, color)) in lines.iter().take(4).enumerate() {
        let shown = fit_with_ellipsis(fonts, line, 13.5 * s, inner_w);
        fonts.draw_text(
            canvas,
            &shown,
            (sr.x + (24.0 * s) as i32) as f32,
            sr.y as f32 + (32.0 + i as f32 * 23.0) * s,
            13.5 * s,
            *color,
            false,
            Some(sr),
        );
    }
    if let Some(Ok(st)) = &settings.hotkey_status {
        if st.listed && !st.command.trim().is_empty() {
            let shown = fit_with_ellipsis(
                fonts,
                &format!("Команда: {}", st.command),
                12.5 * s,
                inner_w,
            );
            fonts.draw_text(
                canvas,
                &shown,
                (sr.x + (24.0 * s) as i32) as f32,
                sr.y as f32 + (32.0 + lines.len() as f32 * 23.0) * s,
                12.5 * s,
                PLACEHOLDER,
                false,
                Some(sr),
            );
        }
    }

    draw_hint_lines(
        canvas,
        view,
        l.hotkey_hint_rect,
        &[
            (
                "Нажмите «Записать комбинацию» и введите сочетание с Ctrl, Alt или Super (Shift одного недостаточно).",
                MUTED,
            ),
            (
                "Поддерживаются латинские буквы и цифры (раскладка игнорируется), F1–F12, Enter, Tab, Space, стрелки, Home/End, PageUp/PageDown, Delete, Insert, Print, Pause, Menu, знаки препинания.",
                MUTED,
            ),
            (
                "Комбинация сохраняется в конфиге (hotkey) и регистрируется в GNOME через gsettings: org.gnome.settings-daemon.plugins.media-keys → custom-keybindings.",
                MUTED,
            ),
            (
                "Для AppImage команда обновляется автоматически при следующем запуске; занятые сочетания и ошибки gsettings показываются красным. Работает в GNOME.",
                PLACEHOLDER,
            ),
        ],
        12.5,
    );
}

fn draw_settings(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
    settings: &SettingsState,
) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;

    draw_card(
        canvas,
        l.settings_panel,
        (16.0 * s) as i32,
        PANEL_BORDER,
        CARD,
        1,
    );

    // Title and shortcut hint.
    fonts.draw_text(
        canvas,
        "Настройки",
        (l.settings_panel.x + (28.0 * s) as i32) as f32,
        l.settings_panel.y as f32 + 38.0 * s,
        22.0 * s,
        TEXT,
        true,
        None,
    );
    let hint = "Esc или «Готово» — закрыть · Ctrl+, — открыть";
    let hw = fonts.measure(hint, 13.0 * s, false);
    fonts.draw_text(
        canvas,
        hint,
        (l.settings_panel.x + l.settings_panel.w) as f32 - (28.0 * s) - hw,
        l.settings_panel.y as f32 + 36.0 * s,
        13.0 * s,
        MUTED,
        false,
        None,
    );

    // Tabs.
    for tab in [
        SettingsTab::Agents,
        SettingsTab::Projects,
        SettingsTab::Api,
        SettingsTab::Hotkey,
        SettingsTab::Updates,
    ] {
        let rect = l.tab_rect(tab);
        let active = settings.tab == tab;
        let hovered = state.hover == Hover::Tab(tab);
        let (border, fill, text_color) = if active {
            (ACCENT, TAB_ACTIVE, rgb(0xffffff))
        } else if hovered {
            (rgb(0x3d4764), BUTTON_HOVER, TEXT)
        } else {
            (FIELD_BORDER, BUTTON, rgb(0xdfe4f2))
        };
        draw_card(canvas, rect, (9.0 * s) as i32, border, fill, 1);
        draw_centered(
            canvas,
            fonts,
            rect,
            tab.title(),
            15.5 * s,
            text_color,
            active,
        );
    }
    canvas.fill_rect(
        Rect::new(
            l.tab_agents.x,
            l.tab_agents.y + l.tab_agents.h + (8.0 * s) as i32,
            (l.tab_updates.x + l.tab_updates.w - l.tab_agents.x).max(1),
            (1.0 * s).max(1.0) as i32,
        ),
        CARD_BORDER,
    );

    match settings.tab {
        SettingsTab::Agents | SettingsTab::Projects => {
            // Left profile list.
            draw_card(
                canvas,
                l.list_card,
                (12.0 * s) as i32,
                FIELD_BORDER,
                LIST_BG,
                1,
            );
            let is_agents = settings.tab == SettingsTab::Agents;
            let new_hover = if is_agents {
                state.hover == Hover::AgentNew
            } else {
                state.hover == Hover::ProjectNew
            };
            let new_active = if is_agents {
                settings.agent_sel.is_none()
            } else {
                settings.project_sel.is_none()
            };
            let new_rect = l.list_new_btn;
            let (bg, border, tc) = if new_hover {
                (BUTTON_HOVER, ACCENT, rgb(0xffffff))
            } else if new_active {
                (TAB_ACTIVE, ACCENT, rgb(0xffffff))
            } else {
                (BUTTON, FIELD_BORDER, rgb(0xdfe4f2))
            };
            draw_card(canvas, new_rect, (9.0 * s) as i32, border, bg, 1);
            draw_centered(canvas, fonts, new_rect, "+ Новый", 15.0 * s, tc, true);

            if is_agents {
                let names: Vec<String> = config.agents.iter().map(|a| a.name.clone()).collect();
                draw_profile_list(
                    canvas,
                    view,
                    state,
                    &names,
                    settings.agent_sel,
                    settings.agent_scroll,
                    Hover::AgentRow,
                );
            } else {
                let names: Vec<String> = config.projects.iter().map(|p| p.name.clone()).collect();
                draw_profile_list(
                    canvas,
                    view,
                    state,
                    &names,
                    settings.project_sel,
                    settings.project_scroll,
                    Hover::ProjectRow,
                );
            }

            // Right editor card.
            draw_card(
                canvas,
                l.editor_card,
                (12.0 * s) as i32,
                FIELD_BORDER,
                EDITOR_BG,
                1,
            );
            draw_dirty_marker(canvas, view, editor_dirty(settings, config));

            if is_agents {
                draw_label(
                    canvas,
                    fonts,
                    "Имя профиля",
                    l.agent_name_input.x,
                    l.agent_name_input.y - (8.0 * s) as i32,
                    14.0 * s,
                    MUTED,
                );
                draw_settings_field(canvas, view, state, SettingsField::AgentName);
                draw_label(
                    canvas,
                    fonts,
                    "Команда запуска",
                    l.agent_command_input.x,
                    l.agent_command_input.y - (10.0 * s) as i32,
                    14.0 * s,
                    MUTED,
                );
                draw_settings_field(canvas, view, state, SettingsField::AgentCommand);
                draw_hint_lines(
                    canvas,
                    view,
                    l.agent_hint_rect,
                    &[
                        (
                            "Плейсхолдеры: $folder $project $title $prompt $problem_title $branch_name $image",
                            MUTED,
                        ),
                        (
                            "JSON (*_json): $folder_json $project_json $title_json $prompt_json $problem_title_json $branch_name_json $image_json",
                            MUTED,
                        ),
                        (
                            "Обычные значения shell-экранируются; JSON — без внешних кавычек, только внутри '...'.",
                            MUTED,
                        ),
                    ],
                    12.5,
                );
            } else {
                draw_label(
                    canvas,
                    fonts,
                    "Имя профиля",
                    l.project_name_input.x,
                    l.project_name_input.y - (8.0 * s) as i32,
                    14.0 * s,
                    MUTED,
                );
                draw_settings_field(canvas, view, state, SettingsField::ProjectName);
                draw_label(
                    canvas,
                    fonts,
                    "Папка",
                    l.project_folder_input.x,
                    l.project_folder_input.y - (10.0 * s) as i32,
                    14.0 * s,
                    MUTED,
                );
                draw_settings_field(canvas, view, state, SettingsField::ProjectFolder);
                let browse_hover = state.hover == Hover::ProjectBrowse;
                let browse_rect = l.project_browse_btn;
                canvas.fill_rounded_rect(
                    browse_rect,
                    (10.0 * s) as i32,
                    if browse_hover { BUTTON_HOVER } else { BUTTON },
                );
                draw_centered(
                    canvas,
                    fonts,
                    browse_rect,
                    "…",
                    22.0 * s,
                    rgb(0xdfe4f2),
                    true,
                );
                draw_label(
                    canvas,
                    fonts,
                    "Заголовок ($title)",
                    l.project_title_input.x,
                    l.project_title_input.y - (10.0 * s) as i32,
                    14.0 * s,
                    MUTED,
                );
                draw_settings_field(canvas, view, state, SettingsField::ProjectTitle);
                draw_hint_lines(
                    canvas,
                    view,
                    l.project_hint_rect,
                    &[
                        (
                            "Из профиля проекта берутся $folder (рабочий каталог) и $title (заголовок).",
                            MUTED,
                        ),
                        (
                            "Папка должна существовать. Кнопка «…» подставит имя и заголовок из basename, если они пустые.",
                            MUTED,
                        ),
                        (
                            "Несохранённые правки применятся при «Сохранить», смене профиля/вкладки или «Готово».",
                            MUTED,
                        ),
                    ],
                    12.5,
                );
            }

            // Save / Delete buttons.
            let save_hover = if is_agents {
                state.hover == Hover::AgentSave
            } else {
                state.hover == Hover::ProjectSave
            };
            draw_button(
                canvas,
                fonts,
                l.editor_save_btn,
                "Сохранить",
                save_hover,
                true,
                s,
            );
            let has_original = if is_agents {
                settings.agent_draft.original.is_some()
            } else {
                settings.project_draft.original.is_some()
            };
            let delete_hover = if is_agents {
                state.hover == Hover::AgentDelete
            } else {
                state.hover == Hover::ProjectDelete
            };
            let confirm = if is_agents {
                settings.confirm_delete_agent
            } else {
                settings.confirm_delete_project
            };
            let del_rect = l.editor_delete_btn;
            if !has_original {
                draw_button_disabled(canvas, fonts, del_rect, "Удалить", s);
            } else if confirm {
                let bg = if delete_hover {
                    rgb(0x8f3434)
                } else {
                    rgb(0x6e2b2b)
                };
                canvas.fill_rounded_rect(del_rect, (10.0 * s) as i32, bg);
                draw_centered(
                    canvas,
                    fonts,
                    del_rect,
                    "Точно удалить?",
                    15.0 * s,
                    rgb(0xffffff),
                    true,
                );
            } else {
                draw_button(canvas, fonts, del_rect, "Удалить", delete_hover, false, s);
            }
        }
        SettingsTab::Api => {
            draw_card(
                canvas,
                l.editor_card,
                (12.0 * s) as i32,
                FIELD_BORDER,
                EDITOR_BG,
                1,
            );
            draw_dirty_marker(canvas, view, editor_dirty(settings, config));
            draw_label(
                canvas,
                fonts,
                "API ключ DeepInfra",
                l.api_key_input.x,
                l.api_key_input.y - (10.0 * s) as i32,
                14.0 * s,
                MUTED,
            );
            draw_settings_field(canvas, view, state, SettingsField::ApiKey);

            let saved_key_set = !config.api_key.trim().is_empty();
            let status_line = if saved_key_set {
                "Ключ в настройках задан."
            } else {
                match settings.fallback_source {
                    FallbackKey::Env => "Ключ из переменной окружения DEEPINFRA_API_KEY найден.",
                    FallbackKey::Secrets => "Ключ из ~/.secrets найден.",
                    FallbackKey::None => "Ключ не задан.",
                }
            };
            let status_color = if saved_key_set || settings.fallback_source != FallbackKey::None {
                INFO
            } else {
                ERROR
            };
            let fallback_line = match settings.fallback_source {
                FallbackKey::Env => {
                    "Резервный ключ: DEEPINFRA_API_KEY найден (значение не показывается)."
                }
                FallbackKey::Secrets => {
                    "Резервный ключ: ~/.secrets найден (значение не показывается)."
                }
                FallbackKey::None => "Резервный ключ: не найден.",
            };
            draw_hint_lines(
                canvas,
                view,
                l.api_hint_rect,
                &[
                    (status_line, status_color),
                    (fallback_line, MUTED),
                    (
                        "Приоритет: api_key из настроек → env DEEPINFRA_API_KEY → ~/.secrets (DEEPINFRA_API_KEY=...).",
                        MUTED,
                    ),
                    (
                        "Пустое поле означает использование резервного ключа из окружения или ~/.secrets.",
                        MUTED,
                    ),
                    (
                        "Модель: deepseek-ai/DeepSeek-V4.1-Flash · один запрос · reasoning_effort: low.",
                        MUTED,
                    ),
                    (
                        "Ключ хранится в файле конфига и не печатается в ошибках и логах.",
                        MUTED,
                    ),
                ],
                13.0,
            );
            let save_hover = state.hover == Hover::ApiSave;
            draw_button(
                canvas,
                fonts,
                l.editor_save_btn,
                "Сохранить",
                save_hover,
                true,
                s,
            );
        }
        SettingsTab::Hotkey => {
            draw_hotkey(canvas, view, state, config, settings);
        }
        SettingsTab::Updates => {
            draw_updates(canvas, view, state, config, settings);
        }
    }

    // Footer status + Done.
    if let Some((msg, is_error)) = &settings.message {
        let lines = status_lines(fonts, msg, 14.0 * s, l.settings_status_rect.w as f32, 2);
        let color = if *is_error { ERROR } else { INFO };
        for (i, text) in lines.iter().enumerate() {
            if text.is_empty() {
                continue;
            }
            fonts.draw_text(
                canvas,
                text,
                l.settings_status_rect.x as f32,
                l.settings_status_rect.y as f32 + (20.0 + i as f32 * 20.0) * s,
                14.0 * s,
                color,
                false,
                Some(l.settings_status_rect),
            );
        }
    }
    draw_button(
        canvas,
        fonts,
        l.settings_done_btn,
        "Готово",
        state.hover == Hover::SettingsDone,
        true,
        s,
    );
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

fn dropdown_geometry(layout: &Layout, kind: DropdownKind, count: usize) -> (Rect, i32, usize) {
    let s = layout.scale;
    let row_h = (40.0 * s) as i32;
    let max_visible = 8usize;
    let visible = count.min(max_visible);
    let pad = (6.0 * s) as i32;
    let anchor = match kind {
        DropdownKind::Agent => layout.agent_field,
        DropdownKind::Project => layout.project_field,
    };
    let y = anchor.y + anchor.h + (6.0 * s) as i32;
    let h = if count == 0 {
        (48.0 * s) as i32
    } else {
        visible as i32 * row_h + pad * 2
    };
    (Rect::new(anchor.x, y, anchor.w, h), row_h, visible.max(1))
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
    let count = match dd.kind {
        DropdownKind::Agent => config.agents.len(),
        DropdownKind::Project => config.projects.len(),
    };
    let (rect, row_h, visible) = dropdown_geometry(&view.layout, dd.kind, count);
    draw_card(
        canvas,
        rect,
        (10.0 * s) as i32,
        rgb(0x3a4360),
        rgb(0x1b1f2c),
        1,
    );
    if count == 0 {
        let msg = match dd.kind {
            DropdownKind::Agent => "Нет профилей агента. Откройте Настройки → Агенты.",
            DropdownKind::Project => "Нет профилей проекта. Откройте Настройки → Проекты.",
        };
        draw_centered(canvas, fonts, rect, msg, 14.0 * s, MUTED, false);
        return;
    }
    let pad = (6.0 * s) as i32;
    let list = rect.inset(pad);
    let max_scroll = count.saturating_sub(visible);
    let scroll = dd.scroll.min(max_scroll);
    let selected_name = match dd.kind {
        DropdownKind::Agent => config.selected_agent().map(|a| a.name.clone()),
        DropdownKind::Project => config.selected_project().map(|p| p.name.clone()),
    };
    for vis_i in 0..visible {
        let idx = scroll + vis_i;
        let (name, preview, is_selected) = match dd.kind {
            DropdownKind::Agent => {
                let Some(agent) = config.agents.get(idx) else {
                    break;
                };
                (
                    agent.name.clone(),
                    agent.command.clone(),
                    selected_name.as_deref() == Some(agent.name.as_str()),
                )
            }
            DropdownKind::Project => {
                let Some(project) = config.projects.get(idx) else {
                    break;
                };
                (
                    project.name.clone(),
                    format!("Папка: {} · Заголовок: {}", project.folder, project.title),
                    selected_name.as_deref() == Some(project.name.as_str()),
                )
            }
        };
        let row = Rect::new(
            list.x,
            list.y + vis_i as i32 * row_h,
            list.w - (8.0 * s) as i32,
            row_h,
        );
        if state.hover == Hover::DropdownRow(idx) {
            canvas.fill_rounded_rect(row, (6.0 * s) as i32, ROW_HOVER);
        } else if is_selected {
            canvas.fill_rounded_rect(row, (6.0 * s) as i32, ROW_SELECTED);
        }
        let baseline = row.y as f32 + row.h as f32 / 2.0 + 15.0 * s * 0.36;
        let mark_x = row.x + (10.0 * s) as i32;
        if is_selected {
            fonts.draw_text(
                canvas,
                "✓",
                mark_x as f32,
                baseline,
                15.0 * s,
                ACCENT_HOVER,
                true,
                Some(row),
            );
        }
        let name_x = row.x + (30.0 * s) as i32;
        let name_max = (row.w as f32 * 0.42).max(60.0 * s);
        let name_shown = fit_with_ellipsis(fonts, &name, 15.0 * s, name_max);
        fonts.draw_text(
            canvas,
            &name_shown,
            name_x as f32,
            baseline,
            15.0 * s,
            if is_selected { rgb(0xffffff) } else { TEXT },
            is_selected,
            Some(Rect::new(name_x, row.y, name_max as i32, row.h)),
        );
        let name_w = fonts.measure(&name_shown, 15.0 * s, is_selected);
        let preview_x =
            (name_x as f32 + name_w + 12.0 * s).min(row.x as f32 + row.w as f32 - 40.0 * s);
        let preview_avail = (row.x + row.w) as f32 - (10.0 * s) - preview_x;
        if preview_avail > 20.0 * s {
            let shown = fit_with_ellipsis(fonts, &preview, 12.5 * s, preview_avail);
            fonts.draw_text(
                canvas,
                &shown,
                preview_x,
                baseline,
                12.5 * s,
                MUTED,
                false,
                Some(Rect::new(
                    preview_x as i32,
                    row.y,
                    preview_avail as i32,
                    row.h,
                )),
            );
        }
    }
    if count > visible {
        scrollbar(
            canvas,
            Rect::new(
                list.x + list.w - (8.0 * s) as i32,
                list.y,
                (8.0 * s) as i32,
                list.h,
            ),
            count,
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
    row_at(inner, row_h, visible, scroll, total, mx, my)
}

fn draw_dir_picker(canvas: &mut Canvas, view: &View, state: &FormState, dp: &DirPicker) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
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

fn draw_main_field(canvas: &mut Canvas, view: &View, state: &FormState, config: &Config) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let popup_open =
        state.dropdown.is_some() || state.settings.is_some() || state.dir_picker.is_some();

    // Agent dropdown row.
    let agent = config.selected_agent();
    draw_dropdown_box(
        canvas,
        fonts,
        l.agent_field,
        agent
            .map(|a| a.name.as_str())
            .unwrap_or("Нет профилей агента — откройте Настройки"),
        agent.is_none(),
        !popup_open && state.hover == Hover::Main(MainWidget::AgentDropdown),
        state
            .dropdown
            .as_ref()
            .is_some_and(|d| d.kind == DropdownKind::Agent),
        s,
    );
    let agent_preview = match agent {
        Some(a) => fit_with_ellipsis(fonts, &a.command, 13.0 * s, l.agent_preview.w as f32),
        None => "Создайте профиль агента в Настройках (Ctrl+,)".to_string(),
    };
    fonts.draw_text(
        canvas,
        &agent_preview,
        l.agent_preview.x as f32,
        l.agent_preview.y as f32 + 16.0 * s,
        13.0 * s,
        if agent.is_some() { MUTED } else { INFO },
        false,
        Some(l.agent_preview),
    );

    // Project dropdown row.
    let project = config.selected_project();
    draw_dropdown_box(
        canvas,
        fonts,
        l.project_field,
        project
            .map(|p| p.name.as_str())
            .unwrap_or("Нет профилей проекта — откройте Настройки"),
        project.is_none(),
        !popup_open && state.hover == Hover::Main(MainWidget::ProjectDropdown),
        state
            .dropdown
            .as_ref()
            .is_some_and(|d| d.kind == DropdownKind::Project),
        s,
    );
    let project_preview = match project {
        Some(p) => fit_with_ellipsis(
            fonts,
            &format!("Папка: {} · Заголовок: {}", p.folder, p.title),
            13.0 * s,
            l.project_preview.w as f32,
        ),
        None => "Создайте профиль проекта в Настройках (Ctrl+,)".to_string(),
    };
    fonts.draw_text(
        canvas,
        &project_preview,
        l.project_preview.x as f32,
        l.project_preview.y as f32 + 16.0 * s,
        13.0 * s,
        if project.is_some() { MUTED } else { INFO },
        false,
        Some(l.project_preview),
    );

    // Prompt textarea.
    let prompt_focused = state.dropdown.is_none() && state.settings.is_none();
    draw_text_area(
        canvas,
        view,
        l.prompt_input,
        &state.prompt,
        state.prompt_scroll,
        prompt_focused,
        "Опишите баг или задачу…",
        !popup_open && state.hover == Hover::Main(MainWidget::Prompt),
    );
}

fn draw_main_buttons(canvas: &mut Canvas, view: &View, state: &FormState) {
    let s = view.scale;
    let fonts = view.fonts;
    let l = &view.layout;
    let popup_open =
        state.dropdown.is_some() || state.settings.is_some() || state.dir_picker.is_some();
    let hov = |w: MainWidget| !popup_open && state.hover == Hover::Main(w);
    draw_button(
        canvas,
        fonts,
        l.settings_btn,
        "Настройки",
        hov(MainWidget::SettingsBtn),
        false,
        s,
    );
    draw_button(
        canvas,
        fonts,
        l.cancel_btn,
        "Отмена",
        hov(MainWidget::CancelBtn),
        false,
        s,
    );
    draw_button(
        canvas,
        fonts,
        l.start_btn,
        "Начать",
        hov(MainWidget::StartBtn),
        true,
        s,
    );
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
    let title_w = fonts.measure("send-to-claude", 22.0 * s, true);
    if let Some(version) = send_to_claude::update::Version::current() {
        fonts.draw_text(
            canvas,
            &format!("v{version}"),
            28.0 * s + title_w + 10.0 * s,
            43.0 * s,
            12.5 * s,
            PLACEHOLDER,
            false,
            None,
        );
    }
    let header_hint = "Esc — отмена  ·  Ctrl+, — настройки  ·  Ctrl+Enter — начать";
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

    // Right: labels and three choices.
    draw_label(
        canvas,
        fonts,
        "Агент",
        l.agent_field.x,
        l.agent_field.y - (10.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Проект",
        l.project_field.x,
        l.project_field.y - (10.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_label(
        canvas,
        fonts,
        "Промпт",
        l.prompt_input.x,
        l.prompt_input.y - (10.0 * s) as i32,
        14.0 * s,
        MUTED,
    );
    draw_main_field(canvas, view, state, config);

    // Status / error area: three lines (with descenders), clipped with ellipsis.
    // Explicit form errors always win over the non-intrusive update notice.
    let notice = updater::main_notice(config);
    let (msg, color) = match &state.message {
        Some((msg, true)) => (Some(msg.as_str()), ERROR),
        Some((msg, false)) => (Some(msg.as_str()), INFO),
        None => (notice.as_deref(), INFO),
    };
    if let Some(msg) = msg {
        let lines = status_lines(fonts, msg, 14.5 * s, l.status_rect.w as f32, 3);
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
    draw_main_buttons(canvas, view, state);

    // Overlays, bottom to top: settings modal, dropdown, directory picker.
    let full = Rect::new(0, 0, canvas.width as i32, canvas.height as i32);
    if let Some(settings) = state.settings.as_ref() {
        canvas.fill_rect(full, [5, 6, 10, 185]);
        draw_settings(canvas, view, state, config, settings);
    }
    if let Some(dp) = &state.dir_picker {
        canvas.fill_rect(full, [5, 6, 10, 130]);
        draw_dir_picker(canvas, view, state, dp);
    } else if let Some(dd) = &state.dropdown {
        canvas.fill_rect(full, [5, 6, 10, 90]);
        draw_dropdown(canvas, view, state, dd, config);
    }
}

fn draw_region(
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    _config: &Config,
    region: Rect,
) {
    if let Some(settings) = state.settings.as_ref() {
        if state.dir_picker.is_some() {
            return;
        }
        canvas.fill_rect(region, EDITOR_BG);
        for &field in settings_field_order(settings.tab) {
            let rect = settings_field_rect(&view.layout, field);
            if rect.intersects(region) {
                draw_settings_field(canvas, view, state, field);
            }
        }
        return;
    }
    let l = &view.layout;
    if l.prompt_input.intersects(region) {
        draw_text_area(
            canvas,
            view,
            l.prompt_input,
            &state.prompt,
            state.prompt_scroll,
            state.dropdown.is_none(),
            "Опишите баг или задачу…",
            state.hover == Hover::Main(MainWidget::Prompt),
        );
    }
    let popup_open = state.dropdown.is_some() || state.dir_picker.is_some();
    let hov = |w: MainWidget| !popup_open && state.hover == Hover::Main(w);
    for (rect, label, widget, primary) in [
        (l.settings_btn, "Настройки", MainWidget::SettingsBtn, false),
        (l.cancel_btn, "Отмена", MainWidget::CancelBtn, false),
        (l.start_btn, "Начать", MainWidget::StartBtn, true),
    ] {
        if rect.intersects(region) {
            draw_button(
                canvas,
                view.fonts,
                rect,
                label,
                hov(widget),
                primary,
                view.scale,
            );
        }
    }
}

// ---------- Geometry / hit helpers ----------

fn settings_hover_at(view: &View, state: &FormState, config: &Config, mx: i32, my: i32) -> Hover {
    let l = &view.layout;
    let Some(settings) = state.settings.as_ref() else {
        return Hover::None;
    };
    let xf = mx as f32;
    let yf = my as f32;
    for tab in [
        SettingsTab::Agents,
        SettingsTab::Projects,
        SettingsTab::Api,
        SettingsTab::Hotkey,
        SettingsTab::Updates,
    ] {
        if l.tab_rect(tab).contains(xf, yf) {
            return Hover::Tab(tab);
        }
    }
    if l.settings_done_btn.contains(xf, yf) {
        return Hover::SettingsDone;
    }
    match settings.tab {
        SettingsTab::Agents => {
            if l.list_new_btn.contains(xf, yf) {
                return Hover::AgentNew;
            }
            if l.editor_save_btn.contains(xf, yf) {
                return Hover::AgentSave;
            }
            if l.editor_delete_btn.contains(xf, yf) {
                return Hover::AgentDelete;
            }
            for field in settings_field_order(settings.tab) {
                if settings_field_rect(l, *field).contains(xf, yf) {
                    return Hover::SettingsField(*field);
                }
            }
            if l.list_area.contains(xf, yf) {
                let row_h = list_row_h(view.scale);
                let visible = list_visible(l);
                let max_scroll = config.agents.len().saturating_sub(visible);
                let scroll = settings.agent_scroll.min(max_scroll);
                if let Some(idx) = row_at(
                    l.list_area,
                    row_h,
                    visible,
                    scroll,
                    config.agents.len(),
                    mx,
                    my,
                ) {
                    return Hover::AgentRow(idx);
                }
            }
        }
        SettingsTab::Projects => {
            if l.list_new_btn.contains(xf, yf) {
                return Hover::ProjectNew;
            }
            if l.editor_save_btn.contains(xf, yf) {
                return Hover::ProjectSave;
            }
            if l.editor_delete_btn.contains(xf, yf) {
                return Hover::ProjectDelete;
            }
            if l.project_browse_btn.contains(xf, yf) {
                return Hover::ProjectBrowse;
            }
            for field in settings_field_order(settings.tab) {
                if settings_field_rect(l, *field).contains(xf, yf) {
                    return Hover::SettingsField(*field);
                }
            }
            if l.list_area.contains(xf, yf) {
                let row_h = list_row_h(view.scale);
                let visible = list_visible(l);
                let max_scroll = config.projects.len().saturating_sub(visible);
                let scroll = settings.project_scroll.min(max_scroll);
                if let Some(idx) = row_at(
                    l.list_area,
                    row_h,
                    visible,
                    scroll,
                    config.projects.len(),
                    mx,
                    my,
                ) {
                    return Hover::ProjectRow(idx);
                }
            }
        }
        SettingsTab::Api => {
            if l.editor_save_btn.contains(xf, yf) {
                return Hover::ApiSave;
            }
            if l.api_key_input.contains(xf, yf) {
                return Hover::SettingsField(SettingsField::ApiKey);
            }
        }
        SettingsTab::Hotkey => {
            if l.hotkey_record_btn.contains(xf, yf) {
                return Hover::HotkeyRecord;
            }
            if l.hotkey_clear_btn.contains(xf, yf) {
                return Hover::HotkeyClear;
            }
        }
        SettingsTab::Updates => {
            for (policy, rect) in [
                (UpdatePolicy::Auto, l.updates_policy_auto),
                (UpdatePolicy::Notify, l.updates_policy_notify),
                (UpdatePolicy::Off, l.updates_policy_off),
            ] {
                if rect.contains(xf, yf) {
                    return Hover::Policy(policy);
                }
            }
            if l.updates_check_btn.contains(xf, yf) {
                return Hover::UpdatesCheck;
            }
            if l.updates_install_btn.contains(xf, yf) {
                return Hover::UpdatesInstall;
            }
            if l.updates_cancel_btn.contains(xf, yf) {
                return Hover::UpdatesCancel;
            }
            if l.updates_dismiss_btn.contains(xf, yf) {
                return Hover::UpdatesDismiss;
            }
        }
    }
    Hover::None
}

fn hover_is_text(hover: Hover) -> bool {
    matches!(
        hover,
        Hover::Main(MainWidget::Prompt) | Hover::SettingsField(_)
    )
}

// ---------- Text field helpers ----------

fn text_rect(view: &View, id: TextFieldId) -> Rect {
    match id {
        TextFieldId::Prompt => view.layout.prompt_input,
        TextFieldId::Settings(f) => settings_field_rect(&view.layout, f),
    }
}

fn text_is_multiline(id: TextFieldId) -> bool {
    match id {
        TextFieldId::Prompt => true,
        TextFieldId::Settings(f) => f.multiline(),
    }
}

fn ensure_cursor_visible(state: &mut FormState, view: &View, id: TextFieldId) {
    if !text_is_multiline(id) {
        return;
    }
    let rect = text_rect(view, id);
    let (inner, font_size, _line_h, visible) = multiline_metrics(rect, view.scale);
    let font_size = font_size.max(1.0);
    let cursor = state.text_field(id).cursor;
    let (caret_line, max_scroll) = {
        let text = state.text_field(id).text();
        view.with_prompt_lines(text, font_size, inner.w.max(1) as f32, |lines| {
            let caret_line = wrap_line_index(lines, cursor);
            let max_scroll = lines.len().saturating_sub(visible);
            (caret_line, max_scroll)
        })
    };
    let mut scroll = state.text_scroll(id).min(max_scroll);
    if caret_line < scroll {
        scroll = caret_line;
    } else if caret_line >= scroll + visible {
        scroll = caret_line + 1 - visible;
    }
    state.set_text_scroll(id, scroll.min(max_scroll));
}

fn multiline_cursor_at(
    view: &View,
    rect: Rect,
    edit: &TextEdit,
    scroll: usize,
    mx: i32,
    my: i32,
) -> usize {
    let (inner, font_size, line_h, visible) = multiline_metrics(rect, view.scale);
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    view.with_prompt_lines(edit.text(), font_size, inner.w.max(1) as f32, |lines| {
        if lines.is_empty() {
            return 0;
        }
        let max_scroll = lines.len().saturating_sub(visible);
        let scroll = scroll.min(max_scroll);
        let rel_y = (my - inner.y).max(0) as f32;
        let line_idx =
            (scroll + (rel_y / line_h).floor() as usize).min(lines.len().saturating_sub(1));
        let line = lines[line_idx];
        let rel_x = (mx - inner.x) as f32;
        let local = nearest_boundary_advances(&edit.text[line.start..line.end], rel_x, &advance);
        line.start + local
    })
}

fn cursor_at_point(state: &FormState, view: &View, id: TextFieldId, mx: i32, my: i32) -> usize {
    let edit = state.text_field(id);
    if text_is_multiline(id) {
        let rect = text_rect(view, id);
        multiline_cursor_at(view, rect, edit, state.text_scroll(id), mx, my)
    } else {
        let rect = text_rect(view, id);
        let s = view.scale;
        let pad = (14.0 * s) as i32;
        let inner_w = (rect.w - pad * 2).max(1) as f32;
        let font_size = 16.0 * s;
        let focused = state.active_text_field() == Some(id);
        let scroll = if focused {
            single_line_scroll(edit, inner_w, view.fonts, font_size)
        } else {
            0.0
        };
        let rel = mx as f32 - (rect.x + pad) as f32 + scroll;
        let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
        nearest_boundary_advances(&edit.text, rel, &advance)
    }
}

fn update_multiline_drag(state: &mut FormState, view: &View, id: TextFieldId, mx: i32, my: i32) {
    let rect = text_rect(view, id);
    let (inner, font_size, line_h, visible) = multiline_metrics(rect, view.scale);
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    let scroll0 = state.text_scroll(id);
    let (scroll, idx) = {
        let edit = state.text_field(id);
        view.with_prompt_lines(edit.text(), font_size, inner.w.max(1) as f32, |lines| {
            if lines.is_empty() {
                return (0, 0);
            }
            let max_scroll = lines.len().saturating_sub(visible);
            let mut scroll = scroll0.min(max_scroll);
            if my < inner.y {
                scroll = scroll.saturating_sub(1);
            } else if my >= inner.y + inner.h && scroll < max_scroll {
                scroll += 1;
            }
            let clamped_y = my.clamp(inner.y, (inner.y + inner.h - 1).max(inner.y));
            let rel_y = (clamped_y - inner.y).max(0) as f32;
            let line_idx =
                (scroll + (rel_y / line_h).floor() as usize).min(lines.len().saturating_sub(1));
            let line = lines[line_idx];
            let rel_x = (mx - inner.x) as f32;
            let local =
                nearest_boundary_advances(&edit.text[line.start..line.end], rel_x, &advance);
            (scroll, line.start + local)
        })
    };
    state.set_text_scroll(id, scroll);
    state.text_field_mut(id).set_cursor(idx, true);
    state.vertical_goal = None;
}

fn drag_text_to(state: &mut FormState, view: &View, id: TextFieldId, mx: i32, my: i32) -> bool {
    if text_is_multiline(id) {
        let old_cursor = state.text_field(id).cursor;
        let old_anchor = state.text_field(id).anchor;
        let old_scroll = state.text_scroll(id);
        update_multiline_drag(state, view, id, mx, my);
        state.text_field(id).cursor != old_cursor
            || state.text_field(id).anchor != old_anchor
            || state.text_scroll(id) != old_scroll
    } else {
        let old_cursor = state.text_field(id).cursor;
        let old_anchor = state.text_field(id).anchor;
        let idx = cursor_at_point(state, view, id, mx, my);
        state.text_field_mut(id).set_cursor(idx, true);
        state.vertical_goal = None;
        state.text_field(id).cursor != old_cursor || state.text_field(id).anchor != old_anchor
    }
}

fn handle_text_press(
    state: &mut FormState,
    view: &View,
    id: TextFieldId,
    mx: i32,
    my: i32,
    shift: bool,
) {
    let now = Instant::now();
    let was_focused = state.active_text_field() == Some(id);
    state.focus_text_field(id);
    let click_idx = cursor_at_point(state, view, id, mx, my);
    let is_double = !shift
        && state
            .last_click
            .map(|(t, lid, lx, ly)| {
                lid == id
                    && now.duration_since(t) <= Duration::from_millis(400)
                    && (mx - lx).abs() <= 6
                    && (my - ly).abs() <= 6
            })
            .unwrap_or(false);
    state.vertical_goal = None;
    if is_double {
        state.text_field_mut(id).select_word_at(click_idx);
        state.last_click = None;
    } else {
        let extend = shift && was_focused;
        state.text_field_mut(id).set_cursor(click_idx, extend);
        state.last_click = Some((now, id, mx, my));
    }
    state.dragging = Some(id);
    ensure_cursor_visible(state, view, id);
}

fn move_multiline_vertical(
    state: &mut FormState,
    view: &View,
    id: TextFieldId,
    dir: i32,
    steps: usize,
    extend: bool,
) -> bool {
    let rect = text_rect(view, id);
    let (inner, font_size, _line_h, _visible) = multiline_metrics(rect, view.scale);
    let cursor = state.text_field(id).cursor;
    let advance = |ch: char| view.fonts.char_advance(ch, font_size, false);
    let mut goal = state.vertical_goal;
    let target = {
        let edit = state.text_field(id);
        view.with_prompt_lines(edit.text(), font_size, inner.w.max(1) as f32, |lines| {
            if lines.is_empty() {
                return None;
            }
            let idx = wrap_line_index(lines, cursor);
            let cur = lines[idx];
            let x = match goal {
                Some(x) => x,
                None => {
                    let local = cursor.clamp(cur.start, cur.end);
                    let x = advance_width(&edit.text[cur.start..local], &advance);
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
            let local = nearest_boundary_advances(&edit.text[tl.start..tl.end], x, &advance);
            Some(tl.start + local)
        })
    };
    state.vertical_goal = goal;
    if let Some(new_cursor) = target {
        state.text_field_mut(id).set_cursor(new_cursor, extend);
        true
    } else {
        false
    }
}

fn mark_manual_edit(state: &mut FormState, id: TextFieldId) {
    if let TextFieldId::Settings(f) = id {
        if let Some(s) = state.settings.as_mut() {
            match f {
                SettingsField::ProjectName => {
                    s.project_draft.auto_name = false;
                    s.confirm_delete_project = false;
                }
                SettingsField::ProjectTitle => {
                    s.project_draft.auto_title = false;
                    s.confirm_delete_project = false;
                }
                SettingsField::ProjectFolder => s.confirm_delete_project = false,
                SettingsField::AgentName | SettingsField::AgentCommand => {
                    s.confirm_delete_agent = false;
                }
                SettingsField::ApiKey => {}
            }
        }
    }
}

/// Apply an editing action to the active text field. Returns true if a visual
/// update is needed.
fn apply_edit_action(
    state: &mut FormState,
    view: &View,
    id: TextFieldId,
    action: KeyAction,
    x11: &X11,
    win: x11rb::protocol::xproto::Window,
    pending: &mut VecDeque<Event>,
) -> bool {
    let multiline = text_is_multiline(id);
    match action {
        KeyAction::Newline => {
            if multiline && state.text_field_mut(id).insert_char('\n') {
                mark_manual_edit(state, id);
                ensure_cursor_visible(state, view, id);
                true
            } else {
                false
            }
        }
        KeyAction::Insert(ch) => {
            if state.text_field_mut(id).insert_char(ch) {
                mark_manual_edit(state, id);
                ensure_cursor_visible(state, view, id);
                true
            } else {
                false
            }
        }
        KeyAction::Backspace
        | KeyAction::Delete
        | KeyAction::DeleteWordBackward
        | KeyAction::DeleteWordForward => {
            let changed = match action {
                KeyAction::Backspace => state.text_field_mut(id).backspace(),
                KeyAction::Delete => state.text_field_mut(id).delete_forward(),
                KeyAction::DeleteWordBackward => state.text_field_mut(id).delete_word_backward(),
                KeyAction::DeleteWordForward => state.text_field_mut(id).delete_word_forward(),
                _ => false,
            };
            if changed {
                mark_manual_edit(state, id);
                ensure_cursor_visible(state, view, id);
            }
            changed
        }
        KeyAction::MoveLeft { extend } => {
            state.text_field_mut(id).move_left_ext(extend);
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::MoveRight { extend } => {
            state.text_field_mut(id).move_right_ext(extend);
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::WordLeft { extend } => {
            state.text_field_mut(id).move_word_left_ext(extend);
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::WordRight { extend } => {
            state.text_field_mut(id).move_word_right_ext(extend);
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::Home { extend, buffer } => {
            if buffer {
                state.text_field_mut(id).move_buffer_start_ext(extend);
            } else {
                state.text_field_mut(id).move_home_ext(extend);
            }
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::End { extend, buffer } => {
            if buffer {
                state.text_field_mut(id).move_buffer_end_ext(extend);
            } else {
                state.text_field_mut(id).move_end_ext(extend);
            }
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::MoveUp { extend } | KeyAction::MoveDown { extend } => {
            if !multiline {
                return false;
            }
            let dir = if matches!(action, KeyAction::MoveUp { .. }) {
                -1
            } else {
                1
            };
            if move_multiline_vertical(state, view, id, dir, 1, extend) {
                ensure_cursor_visible(state, view, id);
                true
            } else {
                false
            }
        }
        KeyAction::PageUp { extend } | KeyAction::PageDown { extend } => {
            if !multiline {
                return false;
            }
            let rect = text_rect(view, id);
            let steps = multiline_metrics(rect, view.scale).3;
            let dir = if matches!(action, KeyAction::PageUp { .. }) {
                -1
            } else {
                1
            };
            if move_multiline_vertical(state, view, id, dir, steps, extend) {
                ensure_cursor_visible(state, view, id);
                true
            } else {
                false
            }
        }
        KeyAction::SelectAll => {
            state.text_field_mut(id).select_all();
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::Copy => {
            if let Some(text) = state.text_field(id).selection_text().map(str::to_string) {
                let _ = x11.set_clipboard(win, &text);
            }
            false
        }
        KeyAction::Cut => {
            if let Some(text) = state.text_field(id).selection_text().map(str::to_string) {
                if x11.set_clipboard(win, &text).is_ok()
                    && state.text_field_mut(id).delete_selection()
                {
                    mark_manual_edit(state, id);
                    ensure_cursor_visible(state, view, id);
                    return true;
                }
            }
            false
        }
        KeyAction::Paste => {
            if let Some(text) = x11.request_clipboard(win, pending) {
                if state.text_field_mut(id).insert_text(&text, multiline) {
                    mark_manual_edit(state, id);
                    ensure_cursor_visible(state, view, id);
                    return true;
                }
            }
            false
        }
        KeyAction::Undo if state.text_field_mut(id).undo() => {
            mark_manual_edit(state, id);
            ensure_cursor_visible(state, view, id);
            true
        }
        KeyAction::Redo if state.text_field_mut(id).redo() => {
            mark_manual_edit(state, id);
            ensure_cursor_visible(state, view, id);
            true
        }
        _ => false,
    }
}

// ---------- Redraw ----------

fn redraw(
    x11: &X11,
    res: &WindowRes,
    canvas: &mut Canvas,
    view: &View,
    state: &FormState,
    config: &Config,
) -> Result<(), String> {
    draw_form(canvas, view, state, config);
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
    config: &Config,
    region: Rect,
) -> Result<(), String> {
    let x0 = region.x.max(0);
    let y0 = region.y.max(0);
    let x1 = (region.x + region.w).min(canvas.width as i32);
    let y1 = (region.y + region.h).min(canvas.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let region = Rect::new(x0, y0, x1 - x0, y1 - y0);
    draw_region(canvas, view, state, config, region);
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

// ---------- Settings actions ----------

fn open_settings(state: &mut FormState, config: &Config) {
    state.settings = Some(SettingsState::new(config));
    state.dropdown = None;
    state.dir_picker = None;
    state.hover = Hover::None;
    state.dragging = None;
    state.last_click = None;
    state.vertical_goal = None;
}

fn try_close_settings(state: &mut FormState, config: &mut Config, cfg_path: &Path) -> bool {
    if let Some(s) = state.settings.as_mut() {
        if !try_commit_active(s, config, cfg_path) {
            return false;
        }
    }
    state.settings = None;
    state.dir_picker = None;
    state.hover = Hover::None;
    state.dragging = None;
    state.last_click = None;
    state.vertical_goal = None;
    true
}

fn commit_settings_and_message(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    explicit: bool,
) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return true;
    };
    match commit_active(s, config, cfg_path) {
        Ok(changed) => {
            if explicit {
                s.message = Some((
                    if changed {
                        "Сохранено.".to_string()
                    } else {
                        "Нет изменений.".to_string()
                    },
                    false,
                ));
            }
            true
        }
        Err(e) => {
            s.message = Some((e, true));
            false
        }
    }
}

fn switch_settings_tab(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    tab: SettingsTab,
) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return false;
    };
    if s.tab == tab {
        if tab == SettingsTab::Hotkey {
            s.hotkey_status = Some(hotkey::query_status());
        }
        return true;
    }
    if !try_commit_active(s, config, cfg_path) {
        return false;
    }
    let s = state.settings.as_mut().expect("settings open");
    s.tab = tab;
    s.focus = first_settings_field(tab);
    s.confirm_delete_agent = false;
    s.confirm_delete_project = false;
    s.hotkey_recording = false;
    s.message = None;
    if tab == SettingsTab::Hotkey {
        s.hotkey_status = Some(hotkey::query_status());
    }
    true
}

/// Intercept a key press while the hotkey recorder is active. Esc cancels
/// recording without closing settings; modifier-only presses keep waiting;
/// valid combos are registered via gsettings then saved to config atomically.
fn handle_hotkey_recording_key(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    keymap: &Keymap,
    keycode: u8,
    x11_state: u16,
) {
    let Some(s) = state.settings.as_mut() else {
        return;
    };
    if !s.hotkey_recording {
        return;
    }
    let group0 = KeyState {
        group: 0,
        shift: false,
        caps: false,
        ctrl: false,
        alt: false,
        super_key: false,
    };
    let keysym = keymap.keysym_with(keycode, group0);
    if keysym == 0xff1b {
        s.hotkey_recording = false;
        s.message = Some(("Запись отменена.".to_string(), false));
        return;
    }
    match hotkey_from_keypress(keymap, keycode, x11_state) {
        Ok(None) => {
            s.message = Some((
                "Нажмите ещё клавишу… (модификатор ожидается)".to_string(),
                false,
            ));
        }
        Ok(Some(accel)) => match hotkey::apply_hotkey(&accel, None) {
            Ok(_) => {
                let mut next = config.clone();
                next.hotkey = accel.clone();
                match next.save(cfg_path) {
                    Ok(()) => {
                        *config = next;
                        s.hotkey_recording = false;
                        s.message = Some((
                            format!(
                                "Сохранено и зарегистрировано: {}",
                                hotkey::display_accelerator(&accel)
                            ),
                            false,
                        ));
                        s.hotkey_status = Some(hotkey::query_status());
                    }
                    Err(e) => {
                        // Keep gsettings and config consistent on save failure.
                        let old = config.hotkey.trim().to_string();
                        let rollback = if old.is_empty() {
                            hotkey::remove_hotkey()
                        } else {
                            hotkey::apply_hotkey(&old, None).map(|_| ())
                        };
                        s.hotkey_recording = false;
                        let msg = match rollback {
                            Ok(()) => format!("Не удалось сохранить настройки: {e}"),
                            Err(re) => format!(
                                "Не удалось сохранить настройки: {e}; откат gsettings: {re}"
                            ),
                        };
                        s.message = Some((msg, true));
                        s.hotkey_status = Some(hotkey::query_status());
                    }
                }
            }
            Err(e) => {
                // Collision / gsettings error: stop recording, keep previous
                // config and binding untouched, let user retry explicitly.
                s.hotkey_recording = false;
                s.message = Some((e, true));
                s.hotkey_status = Some(hotkey::query_status());
            }
        },
        Err(e) => {
            // Invalid combo (e.g. Shift-only): stay recording for a retry.
            s.message = Some((e, true));
        }
    }
}

fn switch_agent_row(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    idx: usize,
) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return false;
    };
    if s.agent_sel == Some(idx) {
        s.confirm_delete_agent = false;
        return true;
    }
    if !try_commit_active(s, config, cfg_path) {
        return false;
    }
    let s = state.settings.as_mut().expect("settings open");
    if idx >= config.agents.len() {
        return false;
    }
    load_agent_selection(s, config, Some(idx));
    s.focus = SettingsField::AgentName;
    s.message = None;
    true
}

fn switch_project_row(
    state: &mut FormState,
    config: &mut Config,
    cfg_path: &Path,
    idx: usize,
) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return false;
    };
    if s.project_sel == Some(idx) {
        s.confirm_delete_project = false;
        return true;
    }
    if !try_commit_active(s, config, cfg_path) {
        return false;
    }
    let s = state.settings.as_mut().expect("settings open");
    if idx >= config.projects.len() {
        return false;
    }
    load_project_selection(s, config, Some(idx));
    s.focus = SettingsField::ProjectName;
    s.message = None;
    true
}

fn new_agent_draft(state: &mut FormState, config: &mut Config, cfg_path: &Path) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return false;
    };
    if s.agent_sel.is_none() && !agent_draft_dirty(s, config) {
        s.focus = SettingsField::AgentName;
        s.confirm_delete_agent = false;
        return true;
    }
    if !try_commit_active(s, config, cfg_path) {
        return false;
    }
    let s = state.settings.as_mut().expect("settings open");
    load_agent_selection(s, config, None);
    s.focus = SettingsField::AgentName;
    s.message = None;
    true
}

fn new_project_draft(state: &mut FormState, config: &mut Config, cfg_path: &Path) -> bool {
    let Some(s) = state.settings.as_mut() else {
        return false;
    };
    if s.project_sel.is_none() && !project_draft_dirty(s, config) {
        s.focus = SettingsField::ProjectName;
        s.confirm_delete_project = false;
        return true;
    }
    if !try_commit_active(s, config, cfg_path) {
        return false;
    }
    let s = state.settings.as_mut().expect("settings open");
    load_project_selection(s, config, None);
    s.focus = SettingsField::ProjectName;
    s.message = None;
    true
}

// ---------- Start flow ----------

enum StartResult {
    Launched,
    Stay,
}

fn redact_secret(msg: &str, secret: &str) -> String {
    let secret = secret.trim();
    if secret.is_empty() {
        return msg.to_string();
    }
    msg.replace(secret, "***")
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
    let Some(agent) = config.selected_agent().cloned() else {
        state.set_message_error("Не выбран профиль агента. Откройте Настройки → Агенты (Ctrl+,).");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    };
    let Some(project) = config.selected_project().cloned() else {
        state
            .set_message_error("Не выбран профиль проекта. Откройте Настройки → Проекты (Ctrl+,).");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    };
    let folder = expand_folder(&project.folder);
    match fs::metadata(&folder) {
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
    let Some(key) = config.resolve_api_key() else {
        state.set_message_error("Не задан API-ключ DeepInfra. Откройте Настройки → DeepInfra.");
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    };
    let png_bytes = match encode_png_bytes(cropped) {
        Ok(b) => b,
        Err(e) => {
            state.set_message_error(format!("Не удалось закодировать скриншот: {e}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    };
    let raw_prompt = state.prompt.text().to_string();

    // Present the analysis status before the blocking network call.
    state.message = Some(("Анализирую скриншот…".to_string(), false));
    redraw(x11, res, canvas, view, state, config)?;
    thread::sleep(Duration::from_millis(30));

    let meta = match generate_problem_meta(&key, &png_bytes, &raw_prompt) {
        Ok(m) => m,
        Err(e) => {
            state.set_message_error(format!("AI: {}", redact_secret(&e, &key)));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    };

    let image_path = match save_shot(cropped) {
        Ok(p) => p,
        Err(e) => {
            state.set_message_error(format!("Не удалось сохранить скриншот: {e}"));
            redraw(x11, res, canvas, view, state, config)?;
            return Ok(StartResult::Stay);
        }
    };
    let image_str = image_path.display().to_string();
    let prompt = render_prompt(&raw_prompt, &image_str);
    let ctx = LaunchContext {
        project: project.name.clone(),
        folder: folder.clone(),
        title: project.title.clone(),
        prompt,
        problem_title: meta.problem_title,
        branch_name: meta.branch_name,
        image: image_str,
    };
    if let Err(e) = expand_template(&agent.command, &ctx) {
        state.set_message_error(e);
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }

    config.set_last_agent(&agent.name);
    config.set_last_project(&project.name);
    if let Err(e) = config.save(cfg_path) {
        state.set_message_error(format!("Не удалось сохранить конфиг: {e}"));
        redraw(x11, res, canvas, view, state, config)?;
        return Ok(StartResult::Stay);
    }

    match launch(&ctx, &agent.command) {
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

// ---------- Event loop ----------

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
    let mut config = Config::load(cfg_path);
    config.normalize_update_state();
    // Canonicalize last selections in memory (invalid stored names fall back
    // to the first available profile).
    if let Some(agent) = config.selected_agent() {
        if config.last_agent != agent.name {
            config.last_agent = agent.name.clone();
        }
    }
    if let Some(project) = config.selected_project() {
        if config.last_project != project.name {
            config.last_project = project.name.clone();
        }
    }

    // Auto-update starts only after the screenshot/selection phase, when the
    // form is already open. Startup cleanup is best-effort and non-blocking.
    let installed = Installed::detect();
    let install_writable = if let Some(image) = &installed {
        send_to_claude::update::cleanup_stale(image.path());
        image.writable().is_ok()
    } else {
        false
    };
    let mut updater = Updater::new(&config, installed.clone(), install_writable);
    updater.start_startup(&config, installed.clone());
    // Re-apply the configured hotkey in the background so a moved AppImage
    // path/binding self-heals without delaying form startup.
    let startup_hotkey = config.hotkey.trim().to_string();
    if !startup_hotkey.is_empty() {
        thread::spawn(move || send_to_claude::hotkey::sync_on_startup(&startup_hotkey));
    }

    let view = View {
        fonts,
        layout,
        preview,
        dims_text: format!("{} × {} px", cropped.width, cropped.height),
        scale,
        prompt_cache: RefCell::new(PromptCache::new()),
        updater: RefCell::new(updater.view()),
    };

    let mut state = FormState {
        prompt: TextEdit::new(""),
        prompt_scroll: 0,
        hover: Hover::None,
        message: None,
        dropdown: None,
        settings: None,
        dir_picker: None,
        vertical_goal: None,
        dragging: None,
        last_click: None,
    };
    ensure_cursor_visible(&mut state, &view, TextFieldId::Prompt);

    let mut canvas = Canvas::new(win_w as u32, win_h as u32, BG);
    draw_form(&mut canvas, &view, &state, &config);
    x11.blit_canvas(&res, &canvas, 0, 0)?;
    x11.present_and_focus(&res);
    let debug_keys = env::var_os("S2C_DEBUG_KEYS").is_some();
    let debug_timing = env::var_os("S2C_DEBUG_TIMING").is_some();

    let mut pending: VecDeque<Event> = VecDeque::new();
    if let Some(bd) = backdrop {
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
            Some(e)
        } else if updater.needs_poll() {
            match x11.conn.poll_for_event() {
                Ok(e) => e,
                Err(e) => {
                    x11.destroy_window(res);
                    return Err(format!("X11 event error: {e}"));
                }
            }
        } else {
            match x11.conn.wait_for_event() {
                Ok(e) => Some(e),
                Err(e) => {
                    x11.destroy_window(res);
                    return Err(format!("X11 event error: {e}"));
                }
            }
        };
        let mut batch = Vec::new();
        if let Some(first) = first {
            batch.push(first);
        }
        while let Some(e) = pending.pop_front() {
            batch.push(e);
        }
        while let Ok(Some(e)) = x11.conn.poll_for_event() {
            batch.push(e);
        }
        let polled_without_events = batch.is_empty();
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
                    if state.settings.as_ref().is_some_and(|s| s.hotkey_recording) {
                        handle_hotkey_recording_key(
                            &mut state,
                            &mut config,
                            cfg_path,
                            &keymap,
                            detail,
                            u16::from(km_state),
                        );
                        redraw_spec.full();
                        continue;
                    }
                    let settings_shortcut =
                        is_settings_shortcut(keysym, ctrl, shift, st.alt, st.super_key);
                    let action = key_action(
                        keysym,
                        ctrl,
                        shift,
                        st.alt,
                        st.super_key,
                        state
                            .active_text_field()
                            .map(text_is_multiline)
                            .unwrap_or(false),
                    );
                    if state.dir_picker.is_some() {
                        if matches!(action, KeyAction::Escape) {
                            state.dir_picker = None;
                            state.hover = Hover::None;
                            redraw_spec.full();
                        }
                        continue;
                    }
                    if state.settings.is_some() {
                        if settings_shortcut || matches!(action, KeyAction::Escape) {
                            let _ = try_close_settings(&mut state, &mut config, cfg_path);
                            redraw_spec.full();
                            continue;
                        }
                        if state.settings.as_ref().is_some_and(|s| {
                            matches!(s.tab, SettingsTab::Updates | SettingsTab::Hotkey)
                        }) {
                            continue;
                        }
                        let field = state
                            .settings
                            .as_ref()
                            .map(|s| s.focus)
                            .unwrap_or(SettingsField::AgentName);
                        let id = TextFieldId::Settings(field);
                        match action {
                            KeyAction::NextField => {
                                if let Some(s) = state.settings.as_mut() {
                                    s.focus = cycle_settings_focus(s.tab, field, true);
                                    s.confirm_delete_agent = false;
                                    s.confirm_delete_project = false;
                                }
                                redraw_spec.full();
                                continue;
                            }
                            KeyAction::PrevField => {
                                if let Some(s) = state.settings.as_mut() {
                                    s.focus = cycle_settings_focus(s.tab, field, false);
                                    s.confirm_delete_agent = false;
                                    s.confirm_delete_project = false;
                                }
                                redraw_spec.full();
                                continue;
                            }
                            KeyAction::Start | KeyAction::Escape => continue,
                            _ => {}
                        }
                        let dirty_before = state
                            .settings
                            .as_ref()
                            .map(|s| editor_dirty(s, &config))
                            .unwrap_or(false);
                        let needs_redraw = apply_edit_action(
                            &mut state,
                            &view,
                            id,
                            action,
                            x11,
                            res.win,
                            &mut pending,
                        );
                        if needs_redraw {
                            let dirty_after = state
                                .settings
                                .as_ref()
                                .map(|s| editor_dirty(s, &config))
                                .unwrap_or(false);
                            if dirty_before != dirty_after {
                                redraw_spec.full();
                            } else {
                                redraw_spec.region(text_rect(&view, id));
                            }
                        }
                        continue;
                    }
                    if state.dropdown.is_some() {
                        match action {
                            KeyAction::Escape => {
                                state.dropdown = None;
                                state.hover = Hover::None;
                                redraw_spec.full();
                            }
                            KeyAction::Start => {
                                state.dropdown = None;
                                state.hover = Hover::None;
                                start_requested = true;
                                redraw_spec.full();
                            }
                            _ => {}
                        }
                        continue;
                    }
                    // Main form: prompt is the only text editor.
                    if settings_shortcut {
                        open_settings(&mut state, &config);
                        redraw_spec.full();
                        continue;
                    }
                    match action {
                        KeyAction::None => {}
                        KeyAction::Escape => break 'main FormOutcome::Cancelled,
                        KeyAction::Start => start_requested = true,
                        KeyAction::NextField | KeyAction::PrevField => {
                            state.vertical_goal = None;
                        }
                        _ => {
                            if !matches!(
                                action,
                                KeyAction::MoveUp { .. }
                                    | KeyAction::MoveDown { .. }
                                    | KeyAction::PageUp { .. }
                                    | KeyAction::PageDown { .. }
                            ) {
                                state.vertical_goal = None;
                            }
                            let needs_redraw = apply_edit_action(
                                &mut state,
                                &view,
                                TextFieldId::Prompt,
                                action,
                                x11,
                                res.win,
                                &mut pending,
                            );
                            if needs_redraw {
                                redraw_spec.region(view.layout.prompt_input);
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
                            } else if state.settings.is_some() {
                                let Some(s) = state.settings.as_mut() else {
                                    continue;
                                };
                                let xf = mx as f32;
                                let yf = my as f32;
                                if view.layout.list_area.contains(xf, yf)
                                    && s.tab != SettingsTab::Api
                                {
                                    let count = match s.tab {
                                        SettingsTab::Agents => config.agents.len(),
                                        SettingsTab::Projects => config.projects.len(),
                                        SettingsTab::Api
                                        | SettingsTab::Hotkey
                                        | SettingsTab::Updates => 0,
                                    };
                                    let visible = list_visible(&view.layout);
                                    let max_scroll = count.saturating_sub(visible);
                                    if s.tab == SettingsTab::Agents {
                                        let n = (s.agent_scroll as i32 + delta)
                                            .clamp(0, max_scroll as i32)
                                            as usize;
                                        if n != s.agent_scroll {
                                            s.agent_scroll = n;
                                            redraw_spec.full();
                                        }
                                    } else {
                                        let n = (s.project_scroll as i32 + delta)
                                            .clamp(0, max_scroll as i32)
                                            as usize;
                                        if n != s.project_scroll {
                                            s.project_scroll = n;
                                            redraw_spec.full();
                                        }
                                    }
                                } else if s.tab == SettingsTab::Agents
                                    && view.layout.agent_command_input.contains(xf, yf)
                                {
                                    let rect = view.layout.agent_command_input;
                                    let (inner, font_size, _line_h, visible) =
                                        multiline_metrics(rect, view.scale);
                                    let text = s.agent_draft.command.text().to_string();
                                    let total = view.with_prompt_lines(
                                        &text,
                                        font_size,
                                        inner.w.max(1) as f32,
                                        |lines| lines.len(),
                                    );
                                    let max_scroll = total.saturating_sub(visible);
                                    let n = (s.command_scroll as i32 + delta * 2)
                                        .clamp(0, max_scroll as i32)
                                        as usize;
                                    if n != s.command_scroll {
                                        s.command_scroll = n;
                                        redraw_spec.full();
                                    }
                                }
                            } else if let Some(dd) = state.dropdown.as_mut() {
                                let kind = dd.kind;
                                let count = match kind {
                                    DropdownKind::Agent => config.agents.len(),
                                    DropdownKind::Project => config.projects.len(),
                                };
                                let (_, _, visible) = dropdown_geometry(&view.layout, kind, count);
                                let max_scroll = count.saturating_sub(visible);
                                let n =
                                    (dd.scroll as i32 + delta).clamp(0, max_scroll as i32) as usize;
                                if n != dd.scroll {
                                    dd.scroll = n;
                                    redraw_spec.full();
                                }
                            } else if view.layout.prompt_input.contains(mx as f32, my as f32) {
                                let rect = view.layout.prompt_input;
                                let (inner, font_size, _line_h, visible) =
                                    multiline_metrics(rect, view.scale);
                                let total = view.with_prompt_lines(
                                    state.prompt.text(),
                                    font_size,
                                    inner.w.max(1) as f32,
                                    |lines| lines.len(),
                                );
                                let max_scroll = total.saturating_sub(visible);
                                let n = (state.prompt_scroll as i32 + delta * 3)
                                    .clamp(0, max_scroll as i32)
                                    as usize;
                                if n != state.prompt_scroll {
                                    state.prompt_scroll = n;
                                    redraw_spec.region(rect);
                                }
                            }
                        }
                        1 => {
                            if let Some(dp) = state.dir_picker.as_ref() {
                                let l = &view.layout;
                                if l.dir_select_btn.contains(mx as f32, my as f32) {
                                    let path = dp.current.clone();
                                    apply_dir_selection(&mut state, path);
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
                            } else if state.settings.is_some() {
                                let l = view.layout.clone();
                                let xf = mx as f32;
                                let yf = my as f32;
                                // Tabs.
                                let mut handled = false;
                                for tab in [
                                    SettingsTab::Agents,
                                    SettingsTab::Projects,
                                    SettingsTab::Api,
                                    SettingsTab::Hotkey,
                                    SettingsTab::Updates,
                                ] {
                                    if l.tab_rect(tab).contains(xf, yf) {
                                        let _ = switch_settings_tab(
                                            &mut state,
                                            &mut config,
                                            cfg_path,
                                            tab,
                                        );
                                        redraw_spec.full();
                                        handled = true;
                                        break;
                                    }
                                }
                                if handled {
                                    continue;
                                }
                                if l.settings_done_btn.contains(xf, yf) {
                                    let _ = try_close_settings(&mut state, &mut config, cfg_path);
                                    redraw_spec.full();
                                    continue;
                                }
                                let Some(tab) = state.settings.as_ref().map(|s| s.tab) else {
                                    continue;
                                };
                                match tab {
                                    SettingsTab::Agents => {
                                        if l.list_new_btn.contains(xf, yf) {
                                            let _ =
                                                new_agent_draft(&mut state, &mut config, cfg_path);
                                            redraw_spec.full();
                                        } else if l.editor_save_btn.contains(xf, yf) {
                                            let _ = commit_settings_and_message(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                                true,
                                            );
                                            redraw_spec.full();
                                        } else if l.editor_delete_btn.contains(xf, yf) {
                                            let mut do_delete = false;
                                            if let Some(s) = state.settings.as_mut() {
                                                if s.agent_draft.original.is_some() {
                                                    if s.confirm_delete_agent {
                                                        do_delete = true;
                                                    } else {
                                                        s.confirm_delete_agent = true;
                                                        s.message = Some((
                                                            "Нажмите «Точно удалить?» ещё раз для подтверждения."
                                                                .to_string(),
                                                            false,
                                                        ));
                                                    }
                                                }
                                            }
                                            if do_delete {
                                                let res_del = {
                                                    let s = state
                                                        .settings
                                                        .as_mut()
                                                        .expect("settings open");
                                                    delete_selected_agent(s, &mut config, cfg_path)
                                                };
                                                match res_del {
                                                    Ok(_) => {
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.message = Some((
                                                                "Профиль удалён.".to_string(),
                                                                false,
                                                            ));
                                                        }
                                                    }
                                                    Err(e) => {
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.message = Some((e, true));
                                                        }
                                                    }
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.list_area.contains(xf, yf) {
                                            let row_h = list_row_h(view.scale);
                                            let visible = list_visible(&l);
                                            let (scroll, total) = state
                                                .settings
                                                .as_ref()
                                                .map(|s| {
                                                    (
                                                        s.agent_scroll.min(total_minus(
                                                            config.agents.len(),
                                                            visible,
                                                        )),
                                                        config.agents.len(),
                                                    )
                                                })
                                                .unwrap_or((0, 0));
                                            if let Some(idx) = row_at(
                                                l.list_area,
                                                row_h,
                                                visible,
                                                scroll,
                                                total,
                                                mx,
                                                my,
                                            ) {
                                                let _ = switch_agent_row(
                                                    &mut state,
                                                    &mut config,
                                                    cfg_path,
                                                    idx,
                                                );
                                                redraw_spec.full();
                                            }
                                        } else {
                                            let mut clicked_field = None;
                                            for field in settings_field_order(tab) {
                                                if settings_field_rect(&l, *field).contains(xf, yf)
                                                {
                                                    clicked_field = Some(*field);
                                                    break;
                                                }
                                            }
                                            if let Some(field) = clicked_field {
                                                handle_text_press(
                                                    &mut state,
                                                    &view,
                                                    TextFieldId::Settings(field),
                                                    mx,
                                                    my,
                                                    shift_click,
                                                );
                                                drag_press_pos = Some((mx, my));
                                                drag_moved = false;
                                                redraw_spec.full();
                                            } else if !l.settings_panel.contains(xf, yf) {
                                                let _ = try_close_settings(
                                                    &mut state,
                                                    &mut config,
                                                    cfg_path,
                                                );
                                                redraw_spec.full();
                                            }
                                        }
                                    }
                                    SettingsTab::Projects => {
                                        if l.list_new_btn.contains(xf, yf) {
                                            let _ = new_project_draft(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                            );
                                            redraw_spec.full();
                                        } else if l.editor_save_btn.contains(xf, yf) {
                                            let _ = commit_settings_and_message(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                                true,
                                            );
                                            redraw_spec.full();
                                        } else if l.editor_delete_btn.contains(xf, yf) {
                                            let mut do_delete = false;
                                            if let Some(s) = state.settings.as_mut() {
                                                if s.project_draft.original.is_some() {
                                                    if s.confirm_delete_project {
                                                        do_delete = true;
                                                    } else {
                                                        s.confirm_delete_project = true;
                                                        s.message = Some((
                                                            "Нажмите «Точно удалить?» ещё раз для подтверждения."
                                                                .to_string(),
                                                            false,
                                                        ));
                                                    }
                                                }
                                            }
                                            if do_delete {
                                                let res_del = {
                                                    let s = state
                                                        .settings
                                                        .as_mut()
                                                        .expect("settings open");
                                                    delete_selected_project(
                                                        s,
                                                        &mut config,
                                                        cfg_path,
                                                    )
                                                };
                                                match res_del {
                                                    Ok(_) => {
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.message = Some((
                                                                "Профиль удалён.".to_string(),
                                                                false,
                                                            ));
                                                        }
                                                    }
                                                    Err(e) => {
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.message = Some((e, true));
                                                        }
                                                    }
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.project_browse_btn.contains(xf, yf) {
                                            let start = state
                                                .settings
                                                .as_ref()
                                                .map(|s| {
                                                    let raw = expand_folder(
                                                        s.project_draft.folder.text(),
                                                    );
                                                    let p = PathBuf::from(&raw);
                                                    if !raw.is_empty() && p.is_dir() {
                                                        p
                                                    } else {
                                                        env::current_dir()
                                                            .unwrap_or_else(|_| PathBuf::from("/"))
                                                    }
                                                })
                                                .unwrap_or_else(|| {
                                                    env::current_dir()
                                                        .unwrap_or_else(|_| PathBuf::from("/"))
                                                });
                                            state.dir_picker = Some(DirPicker::open(start));
                                            state.hover = Hover::None;
                                            redraw_spec.full();
                                        } else if l.list_area.contains(xf, yf) {
                                            let row_h = list_row_h(view.scale);
                                            let visible = list_visible(&l);
                                            let (scroll, total) = state
                                                .settings
                                                .as_ref()
                                                .map(|s| {
                                                    (
                                                        s.project_scroll.min(total_minus(
                                                            config.projects.len(),
                                                            visible,
                                                        )),
                                                        config.projects.len(),
                                                    )
                                                })
                                                .unwrap_or((0, 0));
                                            if let Some(idx) = row_at(
                                                l.list_area,
                                                row_h,
                                                visible,
                                                scroll,
                                                total,
                                                mx,
                                                my,
                                            ) {
                                                let _ = switch_project_row(
                                                    &mut state,
                                                    &mut config,
                                                    cfg_path,
                                                    idx,
                                                );
                                                redraw_spec.full();
                                            }
                                        } else {
                                            let mut clicked_field = None;
                                            for field in settings_field_order(tab) {
                                                if settings_field_rect(&l, *field).contains(xf, yf)
                                                {
                                                    clicked_field = Some(*field);
                                                    break;
                                                }
                                            }
                                            if let Some(field) = clicked_field {
                                                handle_text_press(
                                                    &mut state,
                                                    &view,
                                                    TextFieldId::Settings(field),
                                                    mx,
                                                    my,
                                                    shift_click,
                                                );
                                                drag_press_pos = Some((mx, my));
                                                drag_moved = false;
                                                redraw_spec.full();
                                            } else if !l.settings_panel.contains(xf, yf) {
                                                let _ = try_close_settings(
                                                    &mut state,
                                                    &mut config,
                                                    cfg_path,
                                                );
                                                redraw_spec.full();
                                            }
                                        }
                                    }
                                    SettingsTab::Api => {
                                        if l.editor_save_btn.contains(xf, yf) {
                                            let _ = commit_settings_and_message(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                                true,
                                            );
                                            redraw_spec.full();
                                        } else if l.api_key_input.contains(xf, yf) {
                                            handle_text_press(
                                                &mut state,
                                                &view,
                                                TextFieldId::Settings(SettingsField::ApiKey),
                                                mx,
                                                my,
                                                shift_click,
                                            );
                                            drag_press_pos = Some((mx, my));
                                            drag_moved = false;
                                            redraw_spec.full();
                                        } else if !l.settings_panel.contains(xf, yf) {
                                            let _ = try_close_settings(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                            );
                                            redraw_spec.full();
                                        }
                                    }
                                    SettingsTab::Hotkey => {
                                        if l.hotkey_record_btn.contains(xf, yf) {
                                            let mut started = false;
                                            if let Some(s) = state.settings.as_mut() {
                                                if s.hotkey_recording {
                                                    s.hotkey_recording = false;
                                                    s.message = Some((
                                                        "Запись отменена.".to_string(),
                                                        false,
                                                    ));
                                                } else {
                                                    s.hotkey_recording = true;
                                                    started = true;
                                                    s.message = Some((
                                                        "Нажмите комбинацию с Ctrl, Alt или Super… (Esc — отмена)"
                                                            .to_string(),
                                                        false,
                                                    ));
                                                }
                                            }
                                            if started {
                                                if let Some(s) = state.settings.as_mut() {
                                                    s.hotkey_status = Some(hotkey::query_status());
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.hotkey_clear_btn.contains(xf, yf) {
                                            let can_clear = state
                                                .settings
                                                .as_ref()
                                                .is_some_and(|s| hotkey_can_clear(&config, s));
                                            let recording = state
                                                .settings
                                                .as_ref()
                                                .is_some_and(|s| s.hotkey_recording);
                                            if can_clear && !recording {
                                                match hotkey::remove_hotkey() {
                                                    Ok(()) => {
                                                        let mut next = config.clone();
                                                        next.hotkey.clear();
                                                        let msg = match next.save(cfg_path) {
                                                            Ok(()) => {
                                                                config = next;
                                                                (
                                                                    "Горячая клавиша удалена."
                                                                        .to_string(),
                                                                    false,
                                                                )
                                                            }
                                                            Err(e) => {
                                                                // Keep gsettings and config in
                                                                // sync if config save failed.
                                                                let old = config
                                                                    .hotkey
                                                                    .trim()
                                                                    .to_string();
                                                                if !old.is_empty() {
                                                                    let _ = hotkey::apply_hotkey(
                                                                        &old, None,
                                                                    );
                                                                }
                                                                (
                                                                    format!(
                                                                        "Не удалось сохранить настройки: {e}"
                                                                    ),
                                                                    true,
                                                                )
                                                            }
                                                        };
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.hotkey_recording = false;
                                                            s.message = Some(msg);
                                                            s.hotkey_status =
                                                                Some(hotkey::query_status());
                                                        }
                                                    }
                                                    Err(e) => {
                                                        if let Some(s) = state.settings.as_mut() {
                                                            s.hotkey_recording = false;
                                                            s.message = Some((e, true));
                                                            s.hotkey_status =
                                                                Some(hotkey::query_status());
                                                        }
                                                    }
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if !l.settings_panel.contains(xf, yf) {
                                            let _ = try_close_settings(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                            );
                                            redraw_spec.full();
                                        }
                                    }
                                    SettingsTab::Updates => {
                                        let mut handled = false;
                                        for (policy, rect) in [
                                            (UpdatePolicy::Auto, l.updates_policy_auto),
                                            (UpdatePolicy::Notify, l.updates_policy_notify),
                                            (UpdatePolicy::Off, l.updates_policy_off),
                                        ] {
                                            if rect.contains(xf, yf) {
                                                config.update_policy = policy;
                                                updater.set_policy(policy);
                                                if policy == UpdatePolicy::Off {
                                                    updater.cancel();
                                                }
                                                config.normalize_update_state();
                                                let message = match config.save(cfg_path) {
                                                    Ok(()) => (
                                                        "Политика обновлений сохранена."
                                                            .to_string(),
                                                        false,
                                                    ),
                                                    Err(e) => (
                                                        format!(
                                                            "Не удалось сохранить настройки: {e}"
                                                        ),
                                                        true,
                                                    ),
                                                };
                                                if let Some(s) = state.settings.as_mut() {
                                                    s.message = Some(message);
                                                }
                                                redraw_spec.full();
                                                handled = true;
                                                break;
                                            }
                                        }
                                        if handled {
                                            continue;
                                        }
                                        if l.updates_check_btn.contains(xf, yf) {
                                            if !updater.view().phase.is_busy() {
                                                updater.start_manual_check();
                                                if let Some(s) = state.settings.as_mut() {
                                                    s.message = None;
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.updates_install_btn.contains(xf, yf) {
                                            let can_install =
                                                updater.view().installed_path.is_some()
                                                    && updater.view().install_writable;
                                            let installable =
                                                updater::available_to_install(&config).is_some();
                                            if can_install
                                                && installable
                                                && !updater.view().phase.is_busy()
                                            {
                                                updater.start_install(installed.clone());
                                                if let Some(s) = state.settings.as_mut() {
                                                    s.message = None;
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.updates_cancel_btn.contains(xf, yf) {
                                            if updater.view().phase.is_busy() {
                                                updater.cancel();
                                                if let Some(s) = state.settings.as_mut() {
                                                    s.message = None;
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if l.updates_dismiss_btn.contains(xf, yf) {
                                            if let Phase::Available { version } =
                                                updater.view().phase
                                            {
                                                if config.dismissed_version.trim() != version {
                                                    config.dismissed_version = version;
                                                    config.normalize_update_state();
                                                    let message = match config.save(cfg_path) {
                                                        Ok(()) => (
                                                            "Напоминание скрыто до следующей версии."
                                                                .to_string(),
                                                            false,
                                                        ),
                                                        Err(e) => (
                                                            format!(
                                                                "Не удалось сохранить настройки: {e}"
                                                            ),
                                                            true,
                                                        ),
                                                    };
                                                    if let Some(s) = state.settings.as_mut() {
                                                        s.message = Some(message);
                                                    }
                                                }
                                            }
                                            redraw_spec.full();
                                        } else if !l.settings_panel.contains(xf, yf) {
                                            let _ = try_close_settings(
                                                &mut state,
                                                &mut config,
                                                cfg_path,
                                            );
                                            redraw_spec.full();
                                        }
                                    }
                                }
                            } else if let Some(dd) = state.dropdown.as_ref() {
                                let kind = dd.kind;
                                let count = match kind {
                                    DropdownKind::Agent => config.agents.len(),
                                    DropdownKind::Project => config.projects.len(),
                                };
                                let (rect, row_h, visible) =
                                    dropdown_geometry(&view.layout, kind, count);
                                let scroll = dd.scroll.min(count.saturating_sub(visible));
                                let mut selected: Option<String> = None;
                                if rect.contains(mx as f32, my as f32) && count > 0 {
                                    let pad = (6.0 * view.scale) as i32;
                                    let list_y = rect.y + pad;
                                    let rel = (my - list_y) / row_h;
                                    if rel >= 0 && (rel as usize) < visible {
                                        let idx = scroll + rel as usize;
                                        match kind {
                                            DropdownKind::Agent => {
                                                if let Some(a) = config.agents.get(idx) {
                                                    selected = Some(a.name.clone());
                                                }
                                            }
                                            DropdownKind::Project => {
                                                if let Some(p) = config.projects.get(idx) {
                                                    selected = Some(p.name.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(name) = selected {
                                    match kind {
                                        DropdownKind::Agent => config.set_last_agent(&name),
                                        DropdownKind::Project => config.set_last_project(&name),
                                    }
                                    if let Err(e) = config.save(cfg_path) {
                                        state.set_message_error(format!(
                                            "Не удалось сохранить выбор: {e}"
                                        ));
                                    } else {
                                        state.clear_message();
                                    }
                                }
                                state.dropdown = None;
                                state.hover = Hover::None;
                                state.dragging = None;
                                redraw_spec.full();
                            } else {
                                state.dragging = None;
                                match view.layout.main_hit(mx, my) {
                                    Some(MainWidget::Prompt) => {
                                        handle_text_press(
                                            &mut state,
                                            &view,
                                            TextFieldId::Prompt,
                                            mx,
                                            my,
                                            shift_click,
                                        );
                                        drag_press_pos = Some((mx, my));
                                        drag_moved = false;
                                        redraw_spec.region(view.layout.prompt_input);
                                    }
                                    Some(MainWidget::AgentDropdown)
                                    | Some(MainWidget::ProjectDropdown) => {
                                        let kind = if view
                                            .layout
                                            .agent_field
                                            .contains(mx as f32, my as f32)
                                        {
                                            DropdownKind::Agent
                                        } else {
                                            DropdownKind::Project
                                        };
                                        let count = match kind {
                                            DropdownKind::Agent => config.agents.len(),
                                            DropdownKind::Project => config.projects.len(),
                                        };
                                        let (_, _, visible) =
                                            dropdown_geometry(&view.layout, kind, count);
                                        let selected_idx = match kind {
                                            DropdownKind::Agent => config
                                                .selected_agent()
                                                .and_then(|sel| {
                                                    config
                                                        .agents
                                                        .iter()
                                                        .position(|a| a.name == sel.name)
                                                })
                                                .unwrap_or(0),
                                            DropdownKind::Project => config
                                                .selected_project()
                                                .and_then(|sel| {
                                                    config
                                                        .projects
                                                        .iter()
                                                        .position(|p| p.name == sel.name)
                                                })
                                                .unwrap_or(0),
                                        };
                                        let max_scroll = count.saturating_sub(visible);
                                        let scroll = selected_idx
                                            .saturating_sub(visible / 2)
                                            .min(max_scroll);
                                        state.dropdown = Some(Dropdown { kind, scroll });
                                        state.hover = Hover::None;
                                        state.last_click = None;
                                        redraw_spec.full();
                                    }
                                    Some(MainWidget::SettingsBtn) => {
                                        open_settings(&mut state, &config);
                                        redraw_spec.full();
                                    }
                                    Some(MainWidget::CancelBtn) => {
                                        break 'main FormOutcome::Cancelled;
                                    }
                                    Some(MainWidget::StartBtn) => {
                                        state.last_click = None;
                                        start_requested = true;
                                    }
                                    None => {
                                        state.last_click = None;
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
                    if let Some(df) = state.dragging {
                        drag_moved = true;
                        if drag_text_to(&mut state, &view, df, mx, my) {
                            redraw_spec.region(text_rect(&view, df));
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
                    } else if state.settings.is_some() {
                        settings_hover_at(&view, &state, &config, mx, my)
                    } else if let Some(dd) = state.dropdown.as_ref() {
                        let kind = dd.kind;
                        let count = match kind {
                            DropdownKind::Agent => config.agents.len(),
                            DropdownKind::Project => config.projects.len(),
                        };
                        let (rect, row_h, visible) = dropdown_geometry(&view.layout, kind, count);
                        if rect.contains(mx as f32, my as f32) && count > 0 {
                            let pad = (6.0 * view.scale) as i32;
                            let rel = (my - (rect.y + pad)) / row_h;
                            let scroll = dd.scroll.min(count.saturating_sub(visible));
                            if rel >= 0 && (rel as usize) < visible {
                                let idx = scroll + rel as usize;
                                if idx < count {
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
                        match view.layout.main_hit(mx, my) {
                            Some(w) => Hover::Main(w),
                            None => Hover::None,
                        }
                    };
                    if new_hover != state.hover {
                        let old_hover = state.hover;
                        state.hover = new_hover;
                        let modal_hover = state.settings.is_some()
                            || state.dir_picker.is_some()
                            || state.dropdown.is_some()
                            || matches!(
                                old_hover,
                                Hover::DropdownRow(_)
                                    | Hover::DirRow(_)
                                    | Hover::DirSelect
                                    | Hover::DirCancel
                            )
                            || matches!(
                                new_hover,
                                Hover::DropdownRow(_)
                                    | Hover::DirRow(_)
                                    | Hover::DirSelect
                                    | Hover::DirCancel
                            );
                        // Main dropdown box hover needs the full selected text;
                        // main prompt hover is cheap to redraw as a region.
                        let main_dropdown_hover = matches!(
                            old_hover,
                            Hover::Main(MainWidget::AgentDropdown | MainWidget::ProjectDropdown)
                        ) || matches!(
                            new_hover,
                            Hover::Main(MainWidget::AgentDropdown | MainWidget::ProjectDropdown)
                        );
                        if modal_hover || main_dropdown_hover {
                            redraw_spec.full();
                        } else {
                            if let Hover::Main(w) = old_hover {
                                redraw_spec.region(view.layout.main_widget_rect(w));
                            }
                            if let Hover::Main(w) = new_hover {
                                redraw_spec.region(view.layout.main_widget_rect(w));
                            }
                        }
                        let want_ibeam = hover_is_text(state.hover);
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
                            if should_update && drag_text_to(&mut state, &view, df, ex, ey) {
                                redraw_spec.region(text_rect(&view, df));
                            }
                        }
                    }
                }
                Event::Error(e) => eprintln!("X11 error (form): {e:?}"),
                _ => {}
            }
        }

        let poll_result = updater.poll(&mut config, cfg_path);
        let mut snapshot = updater.view();
        if let Some(error) = poll_result.save_error {
            let msg = format!("Не удалось сохранить состояние обновления: {error}");
            if let Some(s) = state.settings.as_mut() {
                s.message = Some((msg, true));
            } else {
                state.set_message_error(msg);
            }
            redraw_spec.full();
        }
        if poll_result.phase_changed || poll_result.progress_changed || poll_result.config_saved {
            let updates_open = state
                .settings
                .as_ref()
                .is_some_and(|s| s.tab == SettingsTab::Updates);
            if updates_open {
                if poll_result.phase_changed {
                    updater.should_redraw_progress(&snapshot);
                    redraw_spec.full();
                } else if poll_result.progress_changed && updater.should_redraw_progress(&snapshot)
                {
                    redraw_spec.full();
                }
            } else if state.settings.is_none()
                && (poll_result.phase_changed || poll_result.config_saved)
            {
                redraw_spec.full();
            }
        }
        snapshot.phase = updater.view().phase;
        *view.updater.borrow_mut() = snapshot;
        if polled_without_events {
            thread::sleep(Duration::from_millis(20));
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
        let popup_open = state.dir_picker.is_some() || state.dropdown.is_some();
        if redraw_spec.full || (redraw_spec.rect.is_some() && popup_open) {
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
            redraw_region(x11, &res, &mut canvas, &view, &state, &config, rect)?;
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

fn total_minus(total: usize, visible: usize) -> usize {
    total.saturating_sub(visible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_cfg(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("stc-form-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn layout_hit_testing_main_three_choices() {
        let l = Layout::new(1600, 900, 1.0);
        assert_eq!(l.main_hit(600, 130), Some(MainWidget::AgentDropdown));
        assert_eq!(l.main_hit(1500, 250), Some(MainWidget::ProjectDropdown));
        assert_eq!(l.main_hit(600, 400), Some(MainWidget::Prompt));
        assert_eq!(l.main_hit(1100, 850), Some(MainWidget::SettingsBtn));
        assert_eq!(l.main_hit(1250, 850), Some(MainWidget::CancelBtn));
        assert_eq!(l.main_hit(1400, 850), Some(MainWidget::StartBtn));
        assert_eq!(l.main_hit(30, 30), None);
    }

    #[test]
    fn settings_five_tabs_fit_without_overlap() {
        let l = Layout::new(1600, 900, 1.0);
        let tabs = [
            SettingsTab::Agents,
            SettingsTab::Projects,
            SettingsTab::Api,
            SettingsTab::Hotkey,
            SettingsTab::Updates,
        ];
        for (i, a) in tabs.iter().enumerate() {
            let ra = l.tab_rect(*a);
            assert!(ra.w > 0 && ra.h > 0);
            assert!(ra.x >= l.settings_panel.x + 20);
            assert!(ra.x + ra.w <= l.settings_panel.x + l.settings_panel.w - 20);
            for b in tabs.iter().skip(i + 1) {
                assert!(!ra.intersects(l.tab_rect(*b)), "{a:?} overlaps {b:?}");
            }
        }
        assert_eq!(l.tab_rect(SettingsTab::Hotkey), l.tab_hotkey);
    }

    #[test]
    fn settings_focus_cycles_active_tab_fields() {
        assert_eq!(
            cycle_settings_focus(SettingsTab::Agents, SettingsField::AgentName, true),
            SettingsField::AgentCommand
        );
        assert_eq!(
            cycle_settings_focus(SettingsTab::Agents, SettingsField::AgentCommand, true),
            SettingsField::AgentName
        );
        assert_eq!(
            cycle_settings_focus(SettingsTab::Projects, SettingsField::ProjectName, false),
            SettingsField::ProjectTitle
        );
        assert_eq!(
            cycle_settings_focus(SettingsTab::Api, SettingsField::ApiKey, true),
            SettingsField::ApiKey
        );
        assert!(SettingsField::AgentCommand.multiline());
        assert!(!SettingsField::ProjectName.multiline());
    }

    #[test]
    fn settings_shortcut_and_secret_redaction() {
        assert!(is_settings_shortcut(0x2c, true, false, false, false));
        assert!(is_settings_shortcut(0x06c2, true, false, false, false));
        assert!(!is_settings_shortcut(0x2c, false, false, false, false));
        assert!(!is_settings_shortcut(0x2c, true, true, false, false));
        assert_eq!(
            redact_secret(
                "DeepInfra API error: invalid key sk-secret-123",
                "sk-secret-123"
            ),
            "DeepInfra API error: invalid key ***"
        );
        assert_eq!(redact_secret("plain error", ""), "plain error");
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
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 19), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 20), Some(0));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 59), Some(0));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 60), Some(1));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 99), Some(1));
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 100), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 20, 129), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 9, 30), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 0, total, 110, 30), None);
        assert_eq!(dir_row_at(inner, row_h, visible, 4, total, 20, 20), Some(4));
        assert_eq!(dir_row_at(inner, row_h, visible, 4, total, 20, 60), None);
    }

    #[test]
    fn dir_picker_lists_symlinked_directories() {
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
        let lines2 = cache.lines("aaaa", 16.0, 100.0, a).to_vec();
        assert_eq!(lines1, lines2);
        let narrow = cache.lines("aaaa", 16.0, 25.0, a).to_vec();
        assert!(narrow.len() > 1, "{narrow:?}");
        let more = cache.lines("aaaa bbbb", 16.0, 100.0, a).to_vec();
        assert_eq!(more.len(), 1);
        assert_ne!(more, lines1);
        let wide_adv = |_ch: char| 20.0f32;
        let big = cache.lines("aaaa bbbb", 20.0, 100.0, wide_adv).to_vec();
        assert!(big.len() > 1, "{big:?}");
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
        assert_eq!(fit_with_ellipsis(&fonts, "short", 14.5, 500.0), "short");
    }

    #[test]
    fn agent_editor_validation_save_rename_and_delete() {
        let dir = temp_cfg("agents");
        let path = dir.join("config.toml");
        let mut config = Config::default();
        let mut s = SettingsState::new(&config);
        // Default Claude exists; add a new one.
        load_agent_selection(&mut s, &config, None);
        assert!(!agent_draft_dirty(&s, &config));
        s.agent_draft.name.set_text("Test Agent");
        s.agent_draft.command.set_text("  echo $prompt  ");
        assert!(agent_draft_dirty(&s, &config));
        assert_eq!(commit_agent(&mut s, &mut config, &path), Ok(true));
        assert_eq!(
            config.get_agent("Test Agent").unwrap().command,
            "echo $prompt"
        );
        assert!(!agent_draft_dirty(&s, &config));
        // Duplicate on new draft rejected.
        load_agent_selection(&mut s, &config, None);
        s.agent_draft.name.set_text("Claude");
        s.agent_draft.command.set_text("cmd");
        let err = commit_agent(&mut s, &mut config, &path).unwrap_err();
        assert!(err.contains("уже существует"), "{err}");
        // Empty name / command rejected.
        s.agent_draft.name.set_text("  ");
        assert!(commit_agent(&mut s, &mut config, &path).is_err());
        s.agent_draft.name.set_text("Unique");
        s.agent_draft.command.set_text("   ");
        assert!(commit_agent(&mut s, &mut config, &path).is_err());
        // Rename existing preserves order and updates last selection.
        let idx = config
            .agents
            .iter()
            .position(|a| a.name == "Test Agent")
            .unwrap();
        load_agent_selection(&mut s, &config, Some(idx));
        config.set_last_agent("Test Agent");
        s.agent_draft.name.set_text("Renamed");
        assert_eq!(commit_agent(&mut s, &mut config, &path), Ok(true));
        assert_eq!(config.last_agent, "Renamed");
        assert_eq!(config.agents[idx].name, "Renamed");
        // Rename collision rejected.
        s.agent_draft.name.set_text("Claude");
        assert!(commit_agent(&mut s, &mut config, &path).is_err());
        s.agent_draft.name.set_text("Renamed");
        // Delete falls back to first remaining.
        load_agent_selection(&mut s, &config, Some(idx));
        let old_last = config.last_agent.clone();
        assert_eq!(old_last, "Renamed");
        assert_eq!(delete_selected_agent(&mut s, &mut config, &path), Ok(true));
        assert_eq!(config.last_agent, "Claude");
        assert!(config.get_agent("Renamed").is_none());
        let loaded = Config::load(&path);
        assert_eq!(loaded, config);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_editor_validation_dir_check_and_browse_autofill() {
        let dir = temp_cfg("projects");
        fs::create_dir_all(dir.join("repo")).unwrap();
        let path = dir.join("config.toml");
        let mut config = Config::default();
        let mut s = SettingsState::new(&config);
        s.tab = SettingsTab::Projects;
        s.focus = SettingsField::ProjectName;
        assert!(!project_draft_dirty(&s, &config));
        // Empty fields rejected (once the draft is dirty).
        s.project_draft.name.set_text("  ");
        assert!(commit_project(&mut s, &mut config, &path).is_err());
        s.project_draft.name.set_text("Repo");
        s.project_draft.folder.set_text("");
        assert!(commit_project(&mut s, &mut config, &path).is_err());
        // Missing folder rejected.
        s.project_draft.folder.set_text("/definitely/missing/path");
        s.project_draft.title.set_text("Repo Title");
        let err = commit_project(&mut s, &mut config, &path).unwrap_err();
        assert!(err.contains("не найдена"), "{err}");
        // File instead of dir rejected.
        s.project_draft.folder.set_text(path.display().to_string());
        let _ = fs::write(&path, "");
        assert!(commit_project(&mut s, &mut config, &path).is_err());
        // Valid save.
        let repo = dir.join("repo").display().to_string();
        s.project_draft.folder.set_text(repo.clone());
        s.project_draft.title.set_text("Repo Title");
        assert_eq!(commit_project(&mut s, &mut config, &path), Ok(true));
        assert_eq!(config.get_project("Repo").unwrap().folder, repo);
        assert_eq!(config.get_project("Repo").unwrap().title, "Repo Title");
        assert_eq!(config.last_project, "Repo");
        // Missing title rejected on a new profile.
        load_project_selection(&mut s, &config, None);
        s.project_draft.name.set_text("New");
        s.project_draft.folder.set_text(repo.clone());
        s.project_draft.title.set_text("");
        assert!(commit_project(&mut s, &mut config, &path).is_err());
        // Browse autofill: empty/auto fields are filled from basename, manual kept.
        s.project_draft.name.set_text("");
        s.project_draft.title.set_text("");
        s.project_draft.auto_name = true;
        s.project_draft.auto_title = true;
        let mut state = test_state_placeholder();
        state.settings = Some(s);
        apply_dir_selection(&mut state, dir.join("repo"));
        let s = state.settings.as_ref().unwrap();
        assert_eq!(s.project_draft.name.text(), "repo");
        assert_eq!(s.project_draft.title.text(), "repo");
        // Manual title is preserved on next browse.
        let s = state.settings.as_mut().unwrap();
        s.project_draft.title.set_text("Manual");
        s.project_draft.auto_title = false;
        apply_dir_selection(&mut state, dir.join("repo"));
        let s = state.settings.as_ref().unwrap();
        assert_eq!(s.project_draft.title.text(), "Manual");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn api_editor_trims_allows_empty_and_persists() {
        let dir = temp_cfg("api");
        let path = dir.join("config.toml");
        let mut config = Config::default();
        let mut s = SettingsState::new(&config);
        s.tab = SettingsTab::Api;
        s.focus = SettingsField::ApiKey;
        assert!(!api_draft_dirty(&s, &config));
        s.api_key.set_text("  sk-test-123  ");
        assert!(api_draft_dirty(&s, &config));
        assert_eq!(commit_api(&mut s, &mut config, &path), Ok(true));
        assert_eq!(config.api_key, "sk-test-123");
        assert_eq!(s.api_key.text(), "sk-test-123");
        assert!(!api_draft_dirty(&s, &config));
        assert_eq!(Config::load(&path).api_key, "sk-test-123");
        // Empty clears config key to allow fallback.
        s.api_key.set_text("   ");
        assert!(api_draft_dirty(&s, &config));
        assert_eq!(commit_api(&mut s, &mut config, &path), Ok(true));
        assert_eq!(config.api_key, "");
        assert_eq!(Config::load(&path).api_key, "");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_state_preselects_last_and_handles_empty_config() {
        let mut config = Config::default();
        config.upsert_agent("Second", "echo 2");
        config.upsert_project("p1", "/tmp", "P1");
        config.upsert_project("p2", "/tmp", "P2");
        config.set_last_agent("Second");
        config.set_last_project("p2");
        let s = SettingsState::new(&config);
        assert_eq!(s.agent_sel, Some(1));
        assert_eq!(s.agent_draft.original.as_deref(), Some("Second"));
        assert_eq!(s.project_sel, Some(1));
        assert_eq!(s.project_draft.original.as_deref(), Some("p2"));
        assert!(!editor_dirty(&s, &config));

        let mut empty = Config::default();
        empty.agents.clear();
        empty.projects.clear();
        let s = SettingsState::new(&empty);
        assert_eq!(s.agent_sel, None);
        assert_eq!(s.agent_draft.original, None);
        assert_eq!(s.project_sel, None);
        assert!(!editor_dirty(&s, &empty));
    }

    fn test_state_placeholder() -> FormState {
        FormState {
            prompt: TextEdit::new(""),
            prompt_scroll: 0,
            hover: Hover::None,
            message: None,
            dropdown: None,
            settings: None,
            dir_picker: None,
            vertical_goal: None,
            dragging: None,
            last_click: None,
        }
    }
}
