//! Background auto-update integration for the GUI.
//!
//! Worker threads only perform network/file work and publish progress/phase
//! into a small shared state. The UI thread owns `Config`: it drains persisted
//! update fields from the shared state, updates and saves the config, and
//! decides when to redraw. A per-operation cancel flag is passed to the
//! updater core so an in-flight `curl` download is killed promptly.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use send_to_claude::config::Config;
use send_to_claude::timeutil::unix_seconds;
use send_to_claude::update::{
    self, check_latest, download_and_verify, install, Installed, LatestRelease, Standing,
    UpdatePolicy, Version,
};

const STARTUP_DELAY: Duration = Duration::from_millis(2500);
const STARTUP_POLL_WINDOW: Duration = Duration::from_millis(2900);
const SUCCESS_INTERVAL_SECS: u64 = 24 * 60 * 60;
const ERROR_RETRY_SECS: u64 = 6 * 60 * 60;

/// Current phase of update work, displayed in the settings «Обновления» tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    Available {
        version: String,
    },
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
    },
    Verifying {
        version: String,
    },
    Installed {
        version: String,
    },
    UpToDate {
        version: String,
    },
    Cancelled,
    Error(String),
}

impl Phase {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Phase::Checking | Phase::Downloading { .. } | Phase::Verifying { .. }
        )
    }
}

/// Update fields that must be persisted to `Config` by the UI thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PersistUpdate {
    last_check: Option<u64>,
    available_version: Option<String>,
    installed_update_version: Option<String>,
}

impl PersistUpdate {
    fn merge(&mut self, next: PersistUpdate) {
        if next.last_check.is_some() {
            self.last_check = next.last_check;
        }
        if next.available_version.is_some() {
            self.available_version = next.available_version;
        }
        if next.installed_update_version.is_some() {
            self.installed_update_version = next.installed_update_version;
        }
    }
}

struct Shared {
    phase: Phase,
    active_op: Option<u64>,
    policy: UpdatePolicy,
    last_check: u64,
    last_error: bool,
    latest: Option<LatestRelease>,
    pending_persist: Option<PersistUpdate>,
    revision: u64,
}

impl Shared {
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn publish_persist(&mut self, update: PersistUpdate) {
        match self.pending_persist.as_mut() {
            Some(existing) => existing.merge(update),
            None => self.pending_persist = Some(update),
        }
        self.bump();
    }
}

fn lock(shared: &Arc<Mutex<Shared>>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// Snapshot needed by drawing code.
#[derive(Debug, Clone)]
pub struct UpdaterView {
    pub phase: Phase,
    pub installed_path: Option<PathBuf>,
    pub install_writable: bool,
}

/// Result of polling the shared state on the UI thread.
#[derive(Debug, Default)]
pub struct PollResult {
    pub phase_changed: bool,
    pub progress_changed: bool,
    pub config_saved: bool,
    pub save_error: Option<String>,
}

/// Pure scheduling rule: a check is due after 24 h on success or 6 h after an
/// error; `last_check == 0` means it has never been checked.
pub fn check_due(now: u64, last_check: u64, last_error: bool) -> bool {
    if last_check == 0 {
        return true;
    }
    let interval = if last_error {
        ERROR_RETRY_SECS
    } else {
        SUCCESS_INTERVAL_SECS
    };
    now.saturating_sub(last_check) >= interval
}

pub fn progress_percent(received: u64, total: Option<u64>) -> Option<u32> {
    let total = total?;
    if total == 0 {
        return None;
    }
    Some(((received.min(total) as u128 * 100) / total as u128) as u32)
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} Б")
    } else if b < MIB {
        format!("{:.1} КБ", b / KIB)
    } else {
        format!("{:.1} МБ", b / MIB)
    }
}

/// Human-readable age of the last update check.
pub fn format_last_check(now: u64, last_check: u64) -> String {
    if last_check == 0 {
        return "никогда".to_string();
    }
    let age = now.saturating_sub(last_check);
    if age < 60 {
        "только что".to_string()
    } else if age < 3600 {
        format!("{} мин назад", age / 60)
    } else if age < 86_400 {
        format!("{} ч назад", age / 3600)
    } else {
        format!("{} дн назад", age / 86_400)
    }
}

/// Current version label shown in the UI.
pub fn current_label() -> String {
    match Version::current() {
        Some(v) => format!("send-to-claude {v}"),
        None => format!("send-to-claude {}", env!("SEND_TO_CLAUDE_VERSION")),
    }
}

pub fn policy_title(policy: UpdatePolicy) -> &'static str {
    match policy {
        UpdatePolicy::Auto => "Автоматически",
        UpdatePolicy::Notify => "Только уведомлять",
        UpdatePolicy::Off => "Выключено",
    }
}

pub fn policy_description(policy: UpdatePolicy) -> &'static str {
    match policy {
        UpdatePolicy::Auto => "Проверять, скачивать и устанавливать",
        UpdatePolicy::Notify => "Проверять и показывать обновление",
        UpdatePolicy::Off => "Не проверять автоматически",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Normal,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusText {
    pub headline: String,
    pub detail: String,
    pub tone: StatusTone,
    pub progress: Option<(u64, Option<u64>)>,
}

fn parse_newer(text: &str, current: Option<Version>) -> Option<Version> {
    let version = Version::parse(text)?;
    current.filter(|c| version > *c).map(|_| version)
}

/// Text shown in the update status card.
pub fn status_text(phase: &Phase, config: &Config, can_install: bool, now: u64) -> StatusText {
    match phase {
        Phase::Idle => {
            if config.last_update_check == 0 {
                StatusText {
                    headline: "Проверка ещё не выполнялась".to_string(),
                    detail: "Нажмите «Проверить сейчас» или дождитесь фоновой проверки."
                        .to_string(),
                    tone: StatusTone::Normal,
                    progress: None,
                }
            } else {
                StatusText {
                    headline: "Готово к проверке".to_string(),
                    detail: format!(
                        "Последняя проверка: {}.",
                        format_last_check(now, config.last_update_check)
                    ),
                    tone: StatusTone::Normal,
                    progress: None,
                }
            }
        }
        Phase::Checking => StatusText {
            headline: "Проверяю обновления…".to_string(),
            detail: "Запрос SHA256SUMS с GitHub Releases.".to_string(),
            tone: StatusTone::Info,
            progress: None,
        },
        Phase::Available { version } => {
            let current = current_label();
            let detail = if can_install {
                format!("Текущая версия: {current}. Можно скачать и установить.")
            } else {
                format!(
                    "Текущая версия: {current}. Автоустановка доступна только при запуске из AppImage."
                )
            };
            StatusText {
                headline: format!("Доступно обновление {version}"),
                detail,
                tone: StatusTone::Warn,
                progress: None,
            }
        }
        Phase::Downloading {
            version,
            received,
            total,
        } => {
            let detail = match (progress_percent(*received, *total), total) {
                (Some(percent), Some(total)) => format!(
                    "{} / {} ({}%)",
                    format_bytes(*received),
                    format_bytes(*total),
                    percent
                ),
                _ => format!("{} (размер ещё неизвестен)", format_bytes(*received)),
            };
            StatusText {
                headline: format!("Загрузка обновления {version}…"),
                detail,
                tone: StatusTone::Info,
                progress: Some((*received, *total)),
            }
        }
        Phase::Verifying { version } => StatusText {
            headline: format!("Проверка и установка {version}…"),
            detail: "Проверяю SHA-256 и AppImage, заменяю файл атомарно.".to_string(),
            tone: StatusTone::Info,
            progress: None,
        },
        Phase::Installed { version } => StatusText {
            headline: format!("Обновление {version} установлено — перезапустите приложение"),
            detail: "Новая версия вступит в силу при следующем запуске.".to_string(),
            tone: StatusTone::Info,
            progress: None,
        },
        Phase::UpToDate { version } => StatusText {
            headline: "У вас последняя версия".to_string(),
            detail: format!("Проверено: send-to-claude {version}."),
            tone: StatusTone::Normal,
            progress: None,
        },
        Phase::Cancelled => StatusText {
            headline: "Отменено".to_string(),
            detail: "Проверка или загрузка прервана.".to_string(),
            tone: StatusTone::Normal,
            progress: None,
        },
        Phase::Error(message) => StatusText {
            headline: "Ошибка обновления".to_string(),
            detail: message.clone(),
            tone: StatusTone::Error,
            progress: None,
        },
    }
}

/// Version that can be installed according to the persisted config.
pub fn available_to_install(config: &Config) -> Option<String> {
    let current = Version::current()?;
    let version = Version::parse(&config.available_version)?;
    (version > current).then(|| version.to_string())
}

/// Non-intrusive notice for the main form. Installed-restart takes priority
/// over an available-update hint; dismissed versions are ignored.
pub fn main_notice(config: &Config) -> Option<String> {
    let current = Version::current()?;
    if let Some(installed) = parse_newer(&config.installed_update_version, Some(current)) {
        return Some(format!(
            "Обновление {installed} установлено — перезапустите приложение"
        ));
    }
    if config.update_policy == UpdatePolicy::Off {
        return None;
    }
    let available = parse_newer(&config.available_version, Some(current))?;
    if config.dismissed_version.trim() == available.to_string() {
        return None;
    }
    Some(format!(
        "Доступно обновление {available} — Настройки → Обновления"
    ))
}

fn semantic_change(old: &Phase, new: &Phase) -> bool {
    match (old, new) {
        (Phase::Downloading { version: a, .. }, Phase::Downloading { version: b, .. }) => a != b,
        _ => old != new,
    }
}

fn progress_change(old: &Phase, new: &Phase) -> bool {
    match (old, new) {
        (Phase::Downloading { version: a, .. }, Phase::Downloading { version: b, .. }) => {
            a == b && old != new
        }
        _ => false,
    }
}

/// UI-side owner of the background updater. Never writes config from worker
/// threads; [`Updater::poll`] applies persisted fields on the UI thread.
pub struct Updater {
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    next_op: u64,
    last_revision: u64,
    last_phase: Phase,
    last_progress_redraw: Instant,
    startup_until: Option<Instant>,
    installed_path: Option<PathBuf>,
    install_writable: bool,
}

impl Drop for Updater {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Updater {
    pub fn new(config: &Config, installed: Option<Installed>, install_writable: bool) -> Self {
        let current = Version::current();
        let phase = if let Some(v) = parse_newer(&config.installed_update_version, current) {
            Phase::Installed {
                version: v.to_string(),
            }
        } else if config.update_policy != UpdatePolicy::Off {
            if let Some(v) = parse_newer(&config.available_version, current) {
                Phase::Available {
                    version: v.to_string(),
                }
            } else {
                Phase::Idle
            }
        } else {
            Phase::Idle
        };
        let installed_path = installed.as_ref().map(|i| i.path().to_path_buf());
        let shared = Arc::new(Mutex::new(Shared {
            phase: phase.clone(),
            active_op: None,
            policy: config.update_policy,
            last_check: config.last_update_check,
            last_error: false,
            latest: None,
            pending_persist: None,
            revision: 0,
        }));
        Self {
            shared,
            cancel: Arc::new(AtomicBool::new(false)),
            next_op: 1,
            last_revision: 0,
            last_phase: phase,
            last_progress_redraw: Instant::now() - Duration::from_secs(1),
            startup_until: None,
            installed_path,
            install_writable,
        }
    }

    pub fn view(&self) -> UpdaterView {
        let phase = lock(&self.shared).phase.clone();
        UpdaterView {
            phase,
            installed_path: self.installed_path.clone(),
            install_writable: self.install_writable,
        }
    }

    pub fn set_policy(&self, policy: UpdatePolicy) {
        lock(&self.shared).policy = policy;
    }

    /// Start the delayed startup check/auto-install worker. Policy `Off` is a
    /// no-op.
    pub fn start_startup(&mut self, config: &Config, installed: Option<Installed>) {
        if config.update_policy == UpdatePolicy::Off {
            return;
        }
        let op_id = self.next_op;
        self.next_op += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.startup_until = Some(Instant::now() + STARTUP_POLL_WINDOW);
        let shared = self.shared.clone();
        let writable = self.install_writable;
        let initial_last_check = lock(&shared).last_check;
        thread::spawn(move || {
            thread::sleep(STARTUP_DELAY);
            let (policy, last_check, last_error, busy) = {
                let s = lock(&shared);
                (s.policy, s.last_check, s.last_error, s.active_op.is_some())
            };
            // Keep the initial timestamp when the shared one was not updated.
            let last_check = if last_check == 0 {
                initial_last_check
            } else {
                last_check
            };
            if busy || policy == UpdatePolicy::Off {
                return;
            }
            if !check_due(unix_seconds(), last_check, last_error) {
                return;
            }
            {
                let mut s = lock(&shared);
                if s.active_op.is_some() || s.policy == UpdatePolicy::Off {
                    return;
                }
                s.active_op = Some(op_id);
                s.phase = Phase::Checking;
                s.bump();
            }
            run_check(&shared, &cancel, op_id, installed, writable, true);
        });
    }

    fn is_busy(&self) -> bool {
        lock(&self.shared).active_op.is_some()
    }

    /// Start a user-initiated check (runs even for policy Off).
    pub fn start_manual_check(&mut self) {
        if self.is_busy() {
            return;
        }
        let op_id = self.next_op;
        self.next_op += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let shared = self.shared.clone();
        {
            let mut s = lock(&shared);
            s.active_op = Some(op_id);
            s.phase = Phase::Checking;
            s.bump();
        }
        thread::spawn(move || {
            run_check(&shared, &cancel, op_id, None, false, false);
        });
    }

    /// Start a user-initiated download+verify+install.
    pub fn start_install(&mut self, installed: Option<Installed>) {
        if self.is_busy() {
            return;
        }
        let Some(installed) = installed.filter(|_| self.install_writable) else {
            return;
        };
        let op_id = self.next_op;
        self.next_op += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let shared = self.shared.clone();
        let cached = {
            let s = lock(&shared);
            s.latest.clone().filter(|l| {
                matches!(
                    update::standing(Version::current(), l.version),
                    Standing::Behind(_)
                )
            })
        };
        {
            let mut s = lock(&shared);
            s.active_op = Some(op_id);
            s.phase = match &cached {
                Some(latest) => Phase::Downloading {
                    version: latest.version.to_string(),
                    received: 0,
                    total: None,
                },
                None => Phase::Checking,
            };
            s.bump();
        }
        thread::spawn(move || {
            let latest = match cached {
                Some(latest) => latest,
                None => match check_latest(std::path::Path::new("curl")) {
                    Ok(latest) => {
                        if stale(&shared, &cancel, op_id) {
                            return;
                        }
                        latest
                    }
                    Err(error) => {
                        if cancel.load(Ordering::Relaxed) {
                            finish_cancelled(&shared, op_id);
                        } else {
                            finish_error(&shared, op_id, error, unix_seconds());
                        }
                        return;
                    }
                },
            };
            let now = unix_seconds();
            match update::standing(Version::current(), latest.version) {
                Standing::Behind(v) => {
                    let version = v.to_string();
                    {
                        let mut s = lock(&shared);
                        if s.active_op != Some(op_id) {
                            return;
                        }
                        s.latest = Some(latest.clone());
                        s.publish_persist(PersistUpdate {
                            last_check: Some(now),
                            available_version: Some(version.clone()),
                            installed_update_version: None,
                        });
                    }
                    run_download_install(&shared, &cancel, op_id, &latest, installed, now);
                }
                _ => finish_up_to_date(&shared, op_id, latest.version, now),
            }
        });
    }

    /// Request cancellation of the active operation. The UI immediately shows
    /// «Отменено»; a stale worker cannot publish results afterwards.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut s = lock(&self.shared);
        if s.active_op.is_some() {
            s.active_op = None;
            s.phase = Phase::Cancelled;
            s.bump();
        }
    }

    pub fn needs_poll(&self) -> bool {
        {
            let s = lock(&self.shared);
            if s.active_op.is_some()
                || s.pending_persist.is_some()
                || s.revision != self.last_revision
            {
                return true;
            }
        }
        self.startup_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    /// Drain worker state on the UI thread, persist config fields atomically
    /// and report what needs redrawing.
    pub fn poll(&mut self, config: &mut Config, cfg_path: &std::path::Path) -> PollResult {
        let (revision, phase, pending) = {
            let mut s = lock(&self.shared);
            let revision = s.revision;
            let phase = s.phase.clone();
            let pending = s.pending_persist.take();
            (revision, phase, pending)
        };
        if revision == self.last_revision && pending.is_none() && phase == self.last_phase {
            return PollResult::default();
        }
        self.last_revision = revision;
        let mut result = PollResult {
            phase_changed: semantic_change(&self.last_phase, &phase),
            progress_changed: progress_change(&self.last_phase, &phase),
            ..Default::default()
        };
        self.last_phase = phase;

        if let Some(update) = pending {
            let mut changed = false;
            if let Some(ts) = update.last_check {
                if config.last_update_check != ts {
                    config.last_update_check = ts;
                    changed = true;
                }
            }
            if let Some(version) = update.available_version {
                if config.available_version != version {
                    config.available_version = version;
                    changed = true;
                }
            }
            if let Some(version) = update.installed_update_version {
                if config.installed_update_version != version {
                    config.installed_update_version = version;
                    changed = true;
                }
            }
            config.normalize_update_state();
            if changed {
                match config.save(cfg_path) {
                    Ok(()) => result.config_saved = true,
                    Err(error) => result.save_error = Some(error),
                }
            }
        }
        result
    }

    /// Throttle progress redraws to percent changes or ~100 ms.
    pub fn should_redraw_progress(&mut self, view: &UpdaterView) -> bool {
        let percent = match &view.phase {
            Phase::Downloading {
                received, total, ..
            } => progress_percent(*received, *total),
            _ => None,
        };
        if self.last_progress_redraw.elapsed() >= Duration::from_millis(100) || percent == Some(100)
        {
            self.last_progress_redraw = Instant::now();
            true
        } else {
            false
        }
    }
}

fn stale(shared: &Arc<Mutex<Shared>>, cancel: &AtomicBool, op_id: u64) -> bool {
    cancel.load(Ordering::Relaxed) || lock(shared).active_op != Some(op_id)
}

fn run_check(
    shared: &Arc<Mutex<Shared>>,
    cancel: &AtomicBool,
    op_id: u64,
    installed: Option<Installed>,
    writable: bool,
    auto_install: bool,
) {
    let result = check_latest(std::path::Path::new("curl"));
    if stale(shared, cancel, op_id) {
        finish_cancelled(shared, op_id);
        return;
    }
    let now = unix_seconds();
    match result {
        Err(error) => finish_error(shared, op_id, error, now),
        Ok(latest) => match update::standing(Version::current(), latest.version) {
            Standing::Behind(version) => {
                let version = version.to_string();
                let policy = {
                    let mut s = lock(shared);
                    if s.active_op != Some(op_id) {
                        return;
                    }
                    s.latest = Some(latest.clone());
                    s.publish_persist(PersistUpdate {
                        last_check: Some(now),
                        available_version: Some(version.clone()),
                        installed_update_version: None,
                    });
                    s.policy
                };
                if auto_install && policy == UpdatePolicy::Auto && writable {
                    if let Some(installed) = installed {
                        run_download_install(shared, cancel, op_id, &latest, installed, now);
                        return;
                    }
                }
                {
                    let mut s = lock(shared);
                    if s.active_op != Some(op_id) {
                        return;
                    }
                    s.phase = Phase::Available { version };
                    s.active_op = None;
                    s.last_error = false;
                    s.bump();
                }
            }
            _ => finish_up_to_date(shared, op_id, latest.version, now),
        },
    }
}

fn run_download_install(
    shared: &Arc<Mutex<Shared>>,
    cancel: &AtomicBool,
    op_id: u64,
    latest: &LatestRelease,
    installed: Installed,
    now: u64,
) {
    if let Err(error) = installed.writable() {
        finish_error(shared, op_id, error, now);
        return;
    }
    let version = latest.version.to_string();
    {
        let mut s = lock(shared);
        if s.active_op != Some(op_id) {
            return;
        }
        s.phase = Phase::Downloading {
            version: version.clone(),
            received: 0,
            total: None,
        };
        s.bump();
    }
    let version_for_progress = version.clone();
    let res = download_and_verify(latest, installed.path(), cancel, |received, total| {
        let mut s = lock(shared);
        if s.active_op != Some(op_id) {
            return;
        }
        let changed = match &s.phase {
            Phase::Downloading {
                received: old_received,
                total: old_total,
                ..
            } => *old_received != received || *old_total != total,
            _ => false,
        };
        if changed {
            s.phase = Phase::Downloading {
                version: version_for_progress.clone(),
                received,
                total,
            };
            s.bump();
        }
    });
    let staged = match res {
        Ok(staged) => staged,
        Err(error) => {
            if cancel.load(Ordering::Relaxed) || stale(shared, cancel, op_id) {
                finish_cancelled(shared, op_id);
            } else {
                finish_error(shared, op_id, error, now);
            }
            return;
        }
    };
    if stale(shared, cancel, op_id) {
        finish_cancelled(shared, op_id);
        return;
    }
    {
        let mut s = lock(shared);
        if s.active_op != Some(op_id) {
            return;
        }
        s.phase = Phase::Verifying {
            version: version.clone(),
        };
        s.bump();
    }
    if cancel.load(Ordering::Relaxed) {
        finish_cancelled(shared, op_id);
        return;
    }
    if let Err(error) = install(installed.path(), &staged) {
        if cancel.load(Ordering::Relaxed) {
            finish_cancelled(shared, op_id);
        } else {
            finish_error(shared, op_id, error, now);
        }
        return;
    }
    let mut s = lock(shared);
    if s.active_op != Some(op_id) {
        return;
    }
    s.phase = Phase::Installed {
        version: version.clone(),
    };
    s.active_op = None;
    s.last_error = false;
    s.publish_persist(PersistUpdate {
        last_check: Some(now),
        available_version: Some(String::new()),
        installed_update_version: Some(version),
    });
}

fn finish_up_to_date(shared: &Arc<Mutex<Shared>>, op_id: u64, version: Version, now: u64) {
    let mut s = lock(shared);
    if s.active_op != Some(op_id) {
        return;
    }
    s.phase = Phase::UpToDate {
        version: version.to_string(),
    };
    s.active_op = None;
    s.last_error = false;
    s.publish_persist(PersistUpdate {
        last_check: Some(now),
        available_version: Some(String::new()),
        installed_update_version: None,
    });
}

fn finish_error(shared: &Arc<Mutex<Shared>>, op_id: u64, message: String, now: u64) {
    let mut s = lock(shared);
    if s.active_op != Some(op_id) {
        return;
    }
    s.phase = Phase::Error(message);
    s.active_op = None;
    s.last_error = true;
    s.publish_persist(PersistUpdate {
        last_check: Some(now),
        available_version: None,
        installed_update_version: None,
    });
}

fn finish_cancelled(shared: &Arc<Mutex<Shared>>, op_id: u64) {
    let mut s = lock(shared);
    if s.active_op != Some(op_id) {
        return;
    }
    s.phase = Phase::Cancelled;
    s.active_op = None;
    s.bump();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_schedule_uses_24h_success_and_6h_error_intervals() {
        assert!(check_due(1_000, 0, false));
        let now = 1_000_000;
        assert!(!check_due(now, now - 23 * 3600, false));
        assert!(check_due(now, now - 24 * 3600, false));
        assert!(!check_due(now, now - 5 * 3600, true));
        assert!(check_due(now, now - 6 * 3600, true));
        // Clock going backwards cannot overflow.
        assert!(!check_due(now, now + 1000, false));
    }

    #[test]
    fn progress_percent_and_byte_formatting() {
        assert_eq!(progress_percent(0, None), None);
        assert_eq!(progress_percent(0, Some(0)), None);
        assert_eq!(progress_percent(0, Some(100)), Some(0));
        assert_eq!(progress_percent(50, Some(100)), Some(50));
        assert_eq!(progress_percent(99, Some(100)), Some(99));
        assert_eq!(progress_percent(100, Some(100)), Some(100));
        assert_eq!(progress_percent(150, Some(100)), Some(100));
        assert_eq!(format_bytes(0), "0 Б");
        assert_eq!(format_bytes(1023), "1023 Б");
        assert_eq!(format_bytes(1024), "1.0 КБ");
        assert_eq!(format_bytes(1024 * 1024), "1.0 МБ");
    }

    #[test]
    fn last_check_formatting_handles_all_ranges() {
        let now = 1_000_000;
        assert_eq!(format_last_check(now, 0), "никогда");
        assert_eq!(format_last_check(now, now), "только что");
        assert_eq!(format_last_check(now, now - 59), "только что");
        assert_eq!(format_last_check(now, now - 60), "1 мин назад");
        assert_eq!(format_last_check(now, now - 3599), "59 мин назад");
        assert_eq!(format_last_check(now, now - 3600), "1 ч назад");
        assert_eq!(format_last_check(now, now - 86_400), "1 дн назад");
        // Future timestamp is clamped to "только что".
        assert_eq!(format_last_check(now, now + 5), "только что");
    }

    #[test]
    fn status_text_covers_phases_and_non_appimage_note() {
        let config = Config {
            last_update_check: 500,
            ..Default::default()
        };
        let now = 1_000;
        let idle = status_text(&Phase::Idle, &config, false, now);
        assert!(idle.headline.contains("Готово"));
        assert!(idle.detail.contains("8 мин назад"));

        let checking = status_text(&Phase::Checking, &config, false, now);
        assert_eq!(checking.headline, "Проверяю обновления…");

        let available = status_text(
            &Phase::Available {
                version: "9.9.9".into(),
            },
            &config,
            false,
            now,
        );
        assert!(available.headline.contains("9.9.9"));
        assert!(available.detail.contains("только при запуске из AppImage"));
        let installable = status_text(
            &Phase::Available {
                version: "9.9.9".into(),
            },
            &config,
            true,
            now,
        );
        assert!(!installable.detail.contains("только при запуске"));

        let downloading = status_text(
            &Phase::Downloading {
                version: "9.9.9".into(),
                received: 512,
                total: Some(1024),
            },
            &config,
            true,
            now,
        );
        assert!(downloading.detail.contains("50%"));
        assert_eq!(downloading.progress, Some((512, Some(1024))));
        let unknown = status_text(
            &Phase::Downloading {
                version: "9.9.9".into(),
                received: 512,
                total: None,
            },
            &config,
            true,
            now,
        );
        assert!(unknown.detail.contains("неизвестен"));

        let installed = status_text(
            &Phase::Installed {
                version: "9.9.9".into(),
            },
            &config,
            true,
            now,
        );
        assert!(installed.headline.contains("перезапустите"));

        let error = status_text(&Phase::Error("boom".into()), &config, true, now);
        assert_eq!(error.tone, StatusTone::Error);
        assert_eq!(error.detail, "boom");
    }

    #[test]
    fn main_notice_prioritizes_restart_and_respects_dismiss_and_off() {
        let cur = Version::current().unwrap();
        let next = Version {
            major: cur.major,
            minor: cur.minor,
            patch: cur.patch + 1,
        }
        .to_string();
        let mut config = Config {
            update_policy: UpdatePolicy::Notify,
            available_version: next.clone(),
            ..Default::default()
        };
        let notice = main_notice(&config).unwrap();
        assert!(notice.contains(&next));
        assert!(notice.contains("Настройки → Обновления"));

        config.dismissed_version = next.clone();
        assert_eq!(main_notice(&config), None);

        config.update_policy = UpdatePolicy::Off;
        config.dismissed_version.clear();
        assert_eq!(main_notice(&config), None);

        config.update_policy = UpdatePolicy::Auto;
        config.installed_update_version = next.clone();
        config.available_version = next.clone();
        let notice = main_notice(&config).unwrap();
        assert!(notice.contains("установлено"));
        assert!(notice.contains("перезапустите"));
    }

    #[test]
    fn available_to_install_requires_newer_persisted_version() {
        let cur = Version::current().unwrap();
        let newer = Version {
            major: cur.major,
            minor: cur.minor,
            patch: cur.patch + 1,
        }
        .to_string();
        assert_eq!(available_to_install(&Config::default()), None);
        let config = Config {
            available_version: cur.to_string(),
            ..Default::default()
        };
        assert_eq!(available_to_install(&config), None);
        let config = Config {
            available_version: newer.clone(),
            ..Default::default()
        };
        assert_eq!(available_to_install(&config), Some(newer));
    }

    #[test]
    fn pending_persist_merges_non_none_fields() {
        let mut a = PersistUpdate {
            last_check: Some(10),
            available_version: Some("1.0.2".into()),
            installed_update_version: None,
        };
        a.merge(PersistUpdate {
            last_check: Some(20),
            available_version: None,
            installed_update_version: Some("1.0.2".into()),
        });
        assert_eq!(a.last_check, Some(20));
        assert_eq!(a.available_version.as_deref(), Some("1.0.2"));
        assert_eq!(a.installed_update_version.as_deref(), Some("1.0.2"));
    }

    #[test]
    fn phase_helpers_distinguish_progress_and_semantic_changes() {
        let a = Phase::Downloading {
            version: "1.0.2".into(),
            received: 1,
            total: Some(10),
        };
        let b = Phase::Downloading {
            version: "1.0.2".into(),
            received: 2,
            total: Some(10),
        };
        assert!(!semantic_change(&a, &b));
        assert!(progress_change(&a, &b));
        let c = Phase::Verifying {
            version: "1.0.2".into(),
        };
        assert!(semantic_change(&b, &c));
        assert!(!progress_change(&b, &c));
        assert!(Phase::Checking.is_busy());
        assert!(Phase::Downloading {
            version: "x".into(),
            received: 0,
            total: None
        }
        .is_busy());
        assert!(!Phase::Idle.is_busy());
        assert!(!Phase::Error("x".into()).is_busy());
    }
}
