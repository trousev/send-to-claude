# send-to-claude — implementation plan

A tiny, fast, pure-Rust Linux app: take a screenshot, drag a selection,
describe the task, pick a project/folder, and launch a coding agent in a
terminal. Worktree creation is intentionally out of scope and belongs to an
external orchestrator or the user launch template.

- Target environment: Ubuntu GNOME on Wayland with XWayland (`DISPLAY=:0`,
  3840x2160). Override-redirect X11 fullscreen windows are verified to show
  above everything.
- Dependencies: `zbus` (portal screenshot), `png` (codec), `x11rb` (X11),
  `ab_glyph` (text). No gtk/egui/winit/serde/toml/clap/anyhow.
- Binary profile: `opt-level = "z"`, LTO, single codegen unit, `panic = "abort"`,
  stripped.

## Milestones

1. **Phase 1 (this commit): core library + CLI stub**
   - Config load/save, XDG paths, font discovery, UTC timestamp helpers.
   - Screenshot via `org.freedesktop.portal.Screenshot` (blocking `zbus`,
     10 s timeout, temp file read + deleted, PNG decoded to RGBA).
   - Image ops: decode/encode PNG, crop with clamping, bilinear/nearest scale,
     timestamped shot saving.
   - Prompt rendering, shell-safe template expansion, detached launcher.
   - Minimal CLI for testing: `--capture`, `--screenshot`, `--print-config`,
     `--dry-run`, `--help`, `--version`.
2. **Phase 2: X11 overlay — DONE**
   - Immediate capture on startup (portal), override-redirect fullscreen
     window, frozen screenshot, 50% X11 stipple dimming, hint banner,
     crosshair cursor, live selection rectangle with incremental bright/dim
     redraws; Esc/right-click cancel, tiny click resets, drag selects.
   - Window->image coordinate mapping proportional with clamping; crop on
     release; `--select x,y,w,h` skips the overlay.
3. **Phase 3: form window — DONE**
   - Logical 1600x900 layout scaled by `clamp(root_h/1440, 1..2)` and capped
     to fit the screen; dark card UI with bilinear preview, dimensions,
     project field + dropdown, folder field + built-in directory picker,
     prompt textarea with wrapping +
     scroll + click caret, agent, template + placeholder hint, status line,
     Отмена/Начать buttons.
   - Custom RGBA framebuffer blitted via `x11rb` in strips; `ab_glyph` text
     with regular/bold system font (Cyrillic supported); X11 keymap +
     embedded legacy Cyrillic keysym table; Tab focus cycle, mouse hover/click,
     wheel scroll, X11 CLIPBOARD paste (Ctrl+V), blinking-free bright caret.
4. **Phase 4: launch + polish — DONE**
   - Validation errors stay in form (red); save shot via `save_shot`;
     project auto-derived from folder basename; config upsert + save
     best-effort; detached launch with cwd `$folder`; app exits immediately.
   - Release build (~1.7 MB), unit tests for UI logic, manual real-display
     end-to-end checks (drag selection, Russian typing, folder picker,
     project dropdown, error state, clipboard paste).
   - Built-in git worktree feature removed: creation is out of scope and is
     handled by an external orchestrator or the launch template.
5. **Phase 5: independent review fixes — DONE**
   - `--select` consistently documented/tested as source-image pixels.
   - Config: symmetric quoted/escaped project keys (`=`, `#`, spaces, Cyrillic),
     project name validation, atomic save; UI Start validation with red error.
   - Directory picker: symlinked dirs, padding-safe hit testing (shared
     hover/click helper), full-window modal scrim, larger centered panel,
     hidden background hover states.
   - Paste into Project clears auto-project; clipboard pending events processed
     in order (VecDeque).
   - Status area fits 3 lines with descenders, clipped + ellipsis.
   - X11 blit: visual/depth/byte-order/mask validation, zero-width guard,
     max-request width guard, source bounds checks, pure strip-math tests.
   - Portal timeout no longer joins a possibly-blocked reader; MIT LICENSE
     added.
6. **Phase 6: remove built-in worktree — DONE**
   - Removed `worktree` module, `--branch`, worktree/branch placeholders
     (`$worktree`, `$branch`), env vars and form UI.
   - Config ignores old `worktree`/`worktree_pattern` keys and migrates
     `$worktree`/`${worktree}` in old templates to `$folder` on load.
   - Default template and docs use `$folder`; README documents external
     worktree orchestration via launch template/scripts.


7. **Phase 7: full desktop text editing — DONE**
   - `TextEdit` selection model (anchor + active cursor, UTF-8 boundaries),
     selection-aware insert/delete/paste, word/line/buffer navigation,
     preferred-column vertical movement, bounded undo/redo (100 snapshots,
     consecutive typing coalesced), mouse click/drag/double-click/Shift+click
     mapping from actual rendered layout incl. prompt soft-wrap and scrolling.
   - Keyboard action mapping refactored to pure `key_action(keysym, modifiers,
     multiline)`: Ctrl+A/C/X/V/Z/Y, Insert/Shift+Delete aliases, Ctrl+arrows,
     Ctrl+Backspace/Delete, Shift selection, Home/End, Ctrl+Home/End,
     PageUp/PageDown; Ctrl/Alt/Super combos never insert printable chars;
     single-line Enter moves to next field, prompt Enter inserts newline.
   - X11 CLIPBOARD ownership: set_selection_owner, stored local text,
     SelectionRequest responses for UTF8_STRING/TEXT/STRING/TARGETS with
     change_property8/send_event, SelectionClear drops ownership; SelectionRequest
     handled in the main loop and while waiting for paste. Selection rendering
     highlight in single-line and wrapped prompt fields.
   - README controls and limitations updated; real-display ydotoold/ydotool
     verification (typing, selection, mouse drag/double-click, clipboard,
     undo/redo, Ctrl+Enter launch).

8. **Phase B1: core model (profiles + AI metadata) — DONE**
   - Config model replaced inline `agent`/`template`/project tuples with
     ordered `AgentProfile { name, command }` and
     `ProjectProfile { name, folder, title }`; adds `api_key`, `last_agent`,
     `last_project`; new `[agents]`, `[projects]`, `[project_titles]` format
     with quoted/escaped keys round-tripping spaces/Cyrillic/`#`/`=`/quotes.
   - Legacy config migration on load: `agent`/`template` → `Default` profile
     with `$agent` and `$agent_json` (JSON argv array) inlined; old projects
     get `title = name`; `last_*` initialized; old worktree keys ignored.
   - Config helpers: agent/project names, get/upsert/remove, selection with
     fallback, atomic save validation, API key precedence
     (`api_key` → `DEEPINFRA_API_KEY` env → `~/.secrets`, testable path helper).
   - Template context: project/folder/title/prompt/problem_title/branch_name/image
     with shell-quoted and `_json` variants; removed `$agent`, `$agent_json`
     and `SEND_TO_CLAUDE_AGENT`; added PROBLEM_TITLE/BRANCH_NAME env vars.
   - `ai.rs`: one-shot DeepInfra vision call via `curl` (no new crates),
     hand-rolled JSON parser/base64/request builder, robust content extraction
     (fences/prose/unicode escapes), branch slug sanitization + title fallback,
     `encode_png_bytes`; live HTTP test verified latency ~1.9 s.
   - CLI `--dry-run` uses selected/new profiles with `--agent`, `--project`,
     `--problem-title`, `--branch-name`; README/PLAN core docs updated.
   - UI settings/form screens are deferred to phase B2; old form adapted
     minimally to compile and keep launching roughly working.

9. **Phase B2: full UI (profiles + settings + AI metadata) — DONE**
   - Main form replaced with exactly three choices: Agent dropdown (selected
     name + muted truncated command preview), Project dropdown (selected name +
     muted `Папка: … · Заголовок: …` preview), auto-focused multiline Prompt;
     Settings (Ctrl+,/button), Cancel, primary Start buttons; empty-profile
     hints and missing-selection errors. Last agent/project preselected,
     persisted on selection change and on Start, invalid stored last falls back
     to first.
   - Settings modal (`ui/form.rs`): scrim + large centered panel, tabs Агенты /
     Проекты / DeepInfra; scrollable profile lists with «+ Новый», full-text
     editors (single-line and wrapped multiline command with scroll), dirty
     marker, Save/Delete with two-click confirm, explicit validation (required
     fields, duplicate/rename rules, project directory exists, auto-fill from
     directory picker only when empty/auto), atomic config save, key-preserving
     selection fallback, DeepInfra key editor + fallback detection without
     printing secrets.
   - Unsaved-editor semantics: Save applies immediately; Done/Esc/tab/list
     switch auto-apply valid dirty edits, otherwise show validation error and
     stay (no silent data loss); directory picker opens above settings and Esc
     closes it first. Typing in settings fields uses field-rect dirty redraw;
     modal open/close/tab/list/popup changes redraw fully; clipboard, selection
     drag/double-click, undo/redo, wrapped navigation and shortcuts work in all
     settings fields.
   - Start flow: validate profiles/folder, resolve key, show status before
     blocking AI call, encode PNG, `generate_problem_meta`, redacted `AI:`
     errors with retry, save shot, `render_prompt`, `LaunchContext` from project
     profile + AI metadata, `expand_template`, persist config, detached
     `launch`, immediate exit(0); errors stay in form.
   - Unit tests for settings validation/commit/rename/delete, selection
     fallback, auto-fill, API trim/empty, shortcut detection, secret redaction;
     real-display release tests (menus/modals/dropdowns/picker/errors, profile
     CRUD persistence, relaunch preselect, live DeepInfra metadata + harmless
     agent output, fake-key error stay/no leak, no-key error, legacy migration
     smoke); README/PLAN updated; release binary ~1.8 MB.

10. **Phase U1: auto-update core + release checksums — DONE**
    - `src/update.rs`: strict `Version` (`X.Y.Z`, numeric ordering) and
      `standing` (never downgrades); `UpdatePolicy { Off, Notify, Auto }`;
      permanent `SHA256SUMS` source (`releases/latest/download/SHA256SUMS`),
      pure `parse_sums` for `send-to-claude-<ver>-x86_64.AppImage` (standard
      or `*` marker, CRLF, x86_64 filter) and `v<version>` asset URLs;
      `check_latest(curl_cmd)`; pure-Rust streaming SHA-256 with NIST vectors;
      AppImage detect via `$APPIMAGE` + symlink canonicalization; writability
      check; cancellable `curl` download with progress and safe HTTPS/timeouts,
      checksum + ELF/`AI\x02` magic verification, reuse of verified `.update`,
      executable mode preservation, fsync; atomic `install` with `.old` hard
      link, backup discard/startup cleanup; tests with fake curl script.
    - Config: `update_policy` (default `auto`), `last_update_check` (0),
      `available_version`, `installed_update_version`, `dismissed_version`
      with old-config defaults and round-trip tests.
    - Release workflow/script generate, verify and publish `SHA256SUMS` next to
      the AppImage (idempotent `--clobber` updates both assets); release notes
      document checksum verification and policy.
    - UI/settings sync for update checks deferred to phase U2.

11. **Phase U2: auto-update UI + background startup updater — DONE**
    - Settings modal tab «Обновления» alongside Агенты / Проекты / DeepInfra
      (space left for future «Горячая клавиша» tab): current version, last
      check age, three policy cards saved immediately (`auto` / `notify` /
      `off`), phase status card (idle, checking, available, downloading with
      progress bar/bytes/percent, verifying, installed-restart, up-to-date,
      cancelled, red wrapped error), installability note for non-AppImage /
      read-only image, and buttons «Проверить сейчас» (shows «Проверяю…»),
      «Скачать и установить» / «Установить», «Отменить», «Не напоминать».
    - Background updater (`ui/updater.rs`): detached worker threads only
      publish phase/progress/persist fields into `Arc<Mutex<Shared>>`; UI
      thread owns `Config`, drains results, normalizes update state and saves
      atomically (never clobbering unsaved profile drafts). Per-operation
      cancel flag kills download `curl`; stale workers cannot publish after
      cancel/restart. Event loop polls at 20 ms only while updater work/startup
      grace/result is pending, otherwise blocks in `wait_for_event`; progress
      redraws are throttled (~100 ms) and only when the Обновления tab is open;
      main form notice redraws only on persisted changes.
    - Startup: cleanup of stale `.old`/zero `.update` when AppImage detected;
      delayed (~2.5 s) non-blocking check after form opens; due schedule 24 h
      after success, 6 h after error (manual check always runs; `off` skips
      background check). `auto` downloads+verifies+installs when image is
      writable (silent otherwise, notifies); `notify` only checks. Config
      persists `last_update_check`, `available_version`,
      `installed_update_version` via UI thread; errors are transient. Startup
      `Installed::detect()` + writability drives the AppImage-only note.
    - Main form: tiny version label in header; footer notice for installed
      restart (`Обновление X установлено — перезапустите приложение`) and
      available update (`Доступно обновление X — Настройки → Обновления`),
      dismissed version hidden, form errors/status take priority.
    - Unit tests for due scheduling, progress percent/byte format, last-check
      age, status texts/phases, notice priority/dismiss/off, canceled vs
      semantic transitions, persist merge, config normalization; real-display
      X11 tests with fake `curl` (Notify available no replace, Auto background
      install + config preserved + responsiveness, manual download/install,
      slow download progress + cancel cleanup, checksum/404 errors, Off skips
      check, non-AppImage note/no install, policy clicks save immediately,
      dismiss, unsaved editor preserved across background save, real `curl`
      404 graceful error); screenshots `/tmp/s2c-u2-*.png`; README/PLAN updated;
      release binary size reported.

12. **Phase H: configurable global hotkey via GNOME gsettings + in-app recorder — DONE**
    - New `src/hotkey.rs` (library module): GTK/GNOME accelerator
      parse/validate/canonicalize (`<Control><Alt><Shift><Super>key`, `<Ctrl>`
      alias accepted, require Ctrl/Alt/Super, friendly UI display), layout
      group-0 X11 keypress → accelerator conversion (Latin physical key
      independent of Russian layout, raw X11 masks, punctuation/special keys,
      modifier-only waits, Shift-only rejected), GIO shell-style command
      quoting (`'` → `'\''`), `$APPIMAGE`/current_exe resolution, GVariant
      string/string-array parse/format, gsettings wrapper (no shell, `/usr/bin`
      fallback, `SEND_TO_CLAUDE_GSETTINGS` test override), collision check
      against other custom keybindings, idempotent `apply_hotkey` (set
      name/command/binding/enable-in-lockscreen; append our path preserving
      existing list/order), idempotent `remove_hotkey` (drop only our path,
      reset our keys), `query_status`, best-effort `sync_on_startup`.
    - Config: global `hotkey` (default empty, old configs default empty,
      round-trip/migration tests).
    - Settings modal: fifth tab «Горячая клавиша» with 5 fitted tabs; current
      combo, large recorder button/box with recording state, «Очистить»,
      GNOME registration status/error card, hints; recorder key interception
      before Esc/Ctrl+,/field handling (Esc cancels recording only,
      modifier-only waits, valid combo applies+registers+saves atomically,
      collision/gsettings/invalid errors keep previous state; clear removes
      only our binding; startup background thread self-heals AppImage command).
    - Tests: accelerator/keypress/quoting/GVariant unit tests, fake gsettings
      integration (collision/apply/update/remove preserves other entries,
      idempotency, missing binary error), config hotkey tests; real-display
      X11 screenshots and live gsettings add/update/remove with original
      custom-keybindings restored.

13. **Phase I: window icon in X11 taskbar/dock/alt-tab — DONE**
    - Embedded `packaging/send-to-claude-256.png` and
      `packaging/send-to-claude.png` (512×512) at compile time; `build.rs`
      reruns when either changes.
    - Pure `encode_net_wm_icon` packs RGBA→ARGB CARDINALs with
      `[width, height, pixels...]` per icon, concatenated 256 then 512;
      decoded once lazily via `OnceLock` and set as EWMH `_NET_WM_ICON`
      (CARDINAL/32) before mapping both overlay and form windows. Property
      errors are non-fatal warnings.
    - Unit tests for encoding/packing, lengths and embedded image decoding;
      real-display verification on headless Sway + rootful Xwayland confirmed
      `WM_CLASS=("send-to-claude","SendToClaude")`, `_NET_WM_ICON` type
      CARDINAL/format 32, 327684 items with 256×256 and 512×512 entries on
      both windows; AppImage `.desktop` (`Icon=send-to-claude`,
      `StartupWMClass=SendToClaude`) and hicolor icons unchanged.

## UX flow (phase B2 implemented)

1. Global hotkey launches `send-to-claude`.
2. App immediately captures the full screen via portal (blocking; ~fast).
3. Fullscreen overlay shows frozen screen with dimming and crosshair/selection.
4. On mouse-up, crop selection (image is saved later, on successful Start, to
   `<data>/shots/shot-YYYYMMDD-HHMMSS.png`).
5. Form window exposes exactly three choices: **Агент** (dropdown profile),
   **Проект** (dropdown profile), **Промпт** (multiline, auto-focused). Last
   used agent/project are preselected; selection changes persist immediately.
   Profiles are created/edited in the Settings modal (tabs Агенты, Проекты,
   DeepInfra, Горячая клавиша, Обновления; Ctrl+, or «Настройки» button; Esc/Готово;
   dirty-region typing, auto-apply valid dirty on Done/Esc/tab/selection
   change, inline validation). The Обновления tab manages update policy,
   manual check, background download/install/cancel and dismiss; with `auto`
   a delayed background check/install starts after the form opens.
6. "Start" (`Ctrl+Enter` or button):
   - validate selected agent and project (folder exists and is a directory);
     prompt may be empty;
   - resolve API key (config → env → ~/.secrets); missing key shows a clear red
     error and does not call network;
   - encode PNG, show «Анализирую скриншот…» and present before the blocking
     call;
   - generate AI metadata once via DeepInfra: `generate_problem_meta(key, png,
     raw_user_prompt)` → `problem_title`, `branch_name`; errors show red
     `AI: ...` with the key redacted and stay open for retry;
   - `save_shot`, `render_prompt(raw_prompt, shot_path)`, build `LaunchContext`
     from the project profile (`project`, `folder`, `title`) + AI metadata,
     `expand_template(agent.command, ctx)`, `launch` (cwd = `$folder`);
   - persist `last_agent`/`last_project` (and all settings changes were saved
     atomically); config save failure shows a clear error and stays;
   - worktree creation, if desired, happens inside the profile command or an
     external orchestrator.
7. Exit the app; the terminal/agent is now running.

Global hotkey (GNOME): Settings → «Горячая клавиша» → «Записать комбинацию»;
the app registers a GNOME custom keybinding via `gsettings`
(`org.gnome.settings-daemon.plugins.media-keys` custom-keybindings path
`.../send-to-claude/`), updating the command on startup for AppImage. GNOME
runs it on the Wayland session; screenshot goes through the portal (single
permission prompt may appear the first time).

## Module map (`src/`)

- `lib.rs` — re-exports core modules for the UI binary.
- `hotkey.rs` — GNOME hotkey: accelerator parse/validate/format, keysym → hotkey
  mapping, GIO command quoting, GVariant list parse/format, gsettings custom
  keybinding apply/remove/status/startup sync.
- `config.rs` — `Config` load/parse/to_text/atomic save; `AgentProfile`,
  `ProjectProfile`; legacy migration; last-selection and profile CRUD helpers;
  API key resolution (`api_key` → env → `~/.secrets`) and secrets parser.
- `update.rs` — AppImage auto-update core: `Version`, `Standing`, `standing`,
  `UpdatePolicy`, `LatestRelease`, `check_latest`, `parse_sums`, `sums_url`,
  `asset_url`, `asset_name`, `Installed`, `sha256`/`sha256_hex`/`sha256_file`,
  `looks_like_appimage`, `download_and_verify*`, `install`, `discard_backup`,
  `cleanup_stale`.
- `ai.rs` — DeepInfra one-shot metadata via `curl`; hand-rolled JSON parser,
  base64, request builder, response/content extraction, branch slugify,
  `ProblemMeta`, `generate_problem_meta`, `parse_problem_meta`.
- `paths.rs` — `config_dir`, `config_path`, `secrets_path`, `data_dir`,
  `shots_dir`, `font_candidates`, `find_font`.
- `timeutil.rs` — UTC `YYYYMMDD-HHMMSS` formatting from `SystemTime`,
  Unix seconds/nanos (no chrono).
- `screenshot.rs` — portal capture, URI percent decoding, PNG decode.
- `image.rs` — `RgbaImage`, `decode_png`, `load_png`, `save_png`,
  `encode_png_bytes`, `crop_rect`, `scale_bilinear`, `scale_nearest`,
  `save_shot`.
- `template.rs` — `LaunchContext`, `render_prompt`, `shell_quote`,
  `json_escape_content`, `shell_single_quote_content`, `tokenize_agent`,
  `agent_argv_json`, `expand_template`, `launch`.
- `main.rs` — thin CLI: argument parsing + dispatch to CLI helpers or `ui::run`.
- `ui/mod.rs` — GUI entry (`UiOptions`, capture/load, `--select`, run overlay →
  form).
- `ui/x11.rs` — X11 connection/window/GC/cursor/stipple, strip blits, keymap,
  clipboard request.
- `ui/keys.rs` — keysym→Unicode (ASCII/Unicode/legacy Cyrillic), keymap lookup,
  UTF-8 `TextEdit`, soft wrapping and vertical cursor movement.
- `ui/keysym_cyrillic.rs` — generated from `/usr/include/X11/keysymdef.h`.
- `ui/gfx.rs` — RGBA canvas primitives (rounded cards/buttons) and `ab_glyph`
  text rendering/measuring.
- `ui/selection.rs` — fullscreen overlay state machine, dim/bright redraws,
  coordinate mapping, hint.
- `ui/form.rs` — three-choice main form, settings modal (agents/projects/
  DeepInfra/Обновления), dropdowns, directory picker above settings, per-field
  dirty redraw, generalized text editing/clipboard in all fields, AI metadata
  start flow and launch integration, main-form update notice.
- `ui/updater.rs` — U2 background updater controller: shared phase/progress,
  delayed startup scheduling (24 h / 6 h error retry), manual check/install,
  cancel token, UI-thread persist polling, status/main-notice formatting.

## Placeholders

Available in the launch template as `$name` or `${name}`. Regular values are
single-quoted shell-escaped. Unknown variables such as `$HOME` are left
untouched. `$name` requires a boundary after the name (not alphanumeric/`_`);
use `${name}` when concatenating. Longer names (`*_json`) are matched before
short prefixes. Removed legacy placeholders `$agent`, `$agent_json`, `$worktree`
(and braced forms) are no longer expanded.

JSON placeholders (`*_json`) substitute JSON string **content** without
surrounding quotes, escaped per RFC 8259 (`"`, `\`, `\b`, `\f`, `\n`, `\r`,
`\t`, other `<0x20` as `\u00xx`; non-ASCII UTF-8 preserved), and are also
single-quote-shell-safe: every `'` becomes `'\''` for a context already inside
a single-quoted shell string. Use them inside single-quoted JSON, e.g.
`herdr-app do 'worktree.new {"repo":"$folder_json","task":"$prompt_json"}'`
(not double-quoted shell strings, no extra quotes around the placeholder).

| Placeholder | Value | Quoting / context |
|---|---|---|
| `$project` | project profile name | shell-quoted |
| `$folder` | project folder / launch cwd | shell-quoted |
| `$title` | project profile title | shell-quoted |
| `$prompt` | rendered prompt (may contain newlines) | shell-quoted |
| `$problem_title` | AI human-readable problem title | shell-quoted |
| `$branch_name` | AI branch slug (`[a-z0-9-]`) | shell-quoted |
| `$image` | screenshot file path | shell-quoted |
| `$folder_json` | folder as JSON string content, no quotes | inside single-quoted JSON |
| `$project_json` | project name as JSON string content, no quotes | inside single-quoted JSON |
| `$title_json` | project title as JSON string content, no quotes | inside single-quoted JSON |
| `$prompt_json` | prompt as JSON string content, no quotes | inside single-quoted JSON |
| `$problem_title_json` | problem title as JSON string content, no quotes | inside single-quoted JSON |
| `$branch_name_json` | branch slug as JSON string content, no quotes | inside single-quoted JSON |
| `$image_json` | screenshot path as JSON string content, no quotes | inside single-quoted JSON |

Prompt rendering (`render_prompt`): trims user prompt; if non-empty and image
path present appends `\n\nScreenshot: <path>`; if empty uses
`Look at the screenshot and fix the issue shown.` plus the same suffix when
an image path is present.

Launch sets environment variables
`SEND_TO_CLAUDE_{PROJECT,FOLDER,TITLE,PROMPT,PROBLEM_TITLE,BRANCH_NAME,IMAGE}`,
runs `sh -c <expanded>` with cwd `folder`, stdin/stdout/stderr redirected to
`/dev/null`, and returns the spawned child.

## Config format

Path: `$XDG_CONFIG_HOME/send-to-claude/config.toml` (default
`~/.config/send-to-claude/config.toml`). Missing file -> defaults. Hand-rolled,
no serde/toml dependencies.

```text
# send-to-claude config
api_key =
last_agent = Claude
last_project = icarus

[agents]
Claude = gnome-terminal --title $title --working-directory $folder -- claude -p $prompt

[projects]
icarus = /home/trousev/src/icarus

[project_titles]
icarus = Icarus
```

- Split key/value on first `=`; trim both. Optional surrounding double quotes
  with `\"`, `\\`, `\n`, `\r`, `\t` escapes. `#` only starts a comment at line
  start. Blank lines ignored. Invalid lines ignored.
- `[agents]`: profile name -> full command. `[projects]`: profile name ->
  folder. `[project_titles]`: profile name -> user title (defaults to name).
  Duplicate keys update in place, preserving order. Unknown sections/keys are
  ignored on load and not preserved on save.
- Fresh defaults: one `Claude` profile with the GNOME terminal command, empty
  projects, `last_agent = Claude`, `last_project = ""`, `api_key = ""`.
- `Config::selected_agent/selected_project` return last if present else first;
  remove of selected profile falls back to first remaining or `""`.
- API key precedence: non-empty `api_key`, non-empty `DEEPINFRA_API_KEY` env,
  `DEEPINFRA_API_KEY=...` in `~/.secrets` (quotes/whitespace stripped; other
  keys not read); otherwise `None`.
- Legacy migration on load: old top-level `agent`/`template` (or `[projects]`
  without `[agents]`/`[project_titles]`) creates profile `Default` with old
  template where `$agent_json`/`${agent_json}` become the shell-safe JSON argv
  array from the old agent command and `$agent`/`${agent}` become the old agent
  raw; old projects get `{name, folder, title: name}`; `last_*` initialized;
  `worktree`/`worktree_pattern` ignored and `$worktree`/`${worktree}` → `$folder`.
- Profile names may be quoted/escaped symmetrically (`=`, leading `#`, spaces,
  Cyrillic, quotes); validation rejects empty/untrimmed/control names in UI and
  `Config::save`.
- `Config::save` creates parent directories and writes atomically (temp file +
  rename); loading never writes.

## AI metadata (DeepInfra)

`ai::generate_problem_meta(api_key, screenshot_png, user_prompt)` makes one
HTTP request through the system `curl` binary (runtime dependency, not a Cargo
crate; 60 s timeout) to
`https://api.deepinfra.com/v1/openai/chat/completions`, model
`deepseek-ai/DeepSeek-V4.1-Flash`, `reasoning_effort: "low"`, `temperature: 0.2`,
`max_tokens: 1024`. The single user message has a text instruction plus the
screenshot as `data:image/png;base64,...`; the raw user prompt (without
screenshot path) is included. The instruction asks for ONLY a JSON object with
`problem_title` (short English Title Case) and `branch_name` (lowercase
kebab-case slug). Response parsing handles nested JSON/escapes/Unicode, code
fences and surrounding prose; missing/invalid branch names are sanitized or
derived via `slugify_branch` (fallback `bug-fix`, max 64 chars, `[a-z0-9-]`).
Errors never include the API key; a missing curl gives a clear message.

## Интеграция с Herdr (worktree.new)

Default profile remains the generic terminal launcher. For the external
orchestrator Herdr CLI, use a full command profile such as:

```toml
[agents]
Herdr Pi = herdr-app do 'worktree.new {"repo":"$folder_json","name":"$problem_title_json","branch":"$branch_name_json","argv":["limited","4G","2CPU","--","pi"],"task":"$prompt_json"}'
```

- `repo` = `$folder_json` (Herdr expands `~`); `name`/`branch` can use the AI
  `$problem_title_json` / `$branch_name_json` (or `$project_json`/`$title_json`);
  optional `"folder":"Common"` may be added inside the JSON for a sidebar folder.
- `argv` is the complete JSON array stored directly in the profile command
  (legacy configs containing `$agent_json` are migrated by inlining it).
- `task` = `$prompt_json`, which includes `\n\nScreenshot: <path>` when an
  image is passed (via `render_prompt`).
- JSON placeholders return string content without outer quotes and are safe
  inside a single-quoted shell JSON document; do not use double-quoted shell
  strings for the JSON document.
- `herdr-app do` returns immediately and Herdr creates the worktree/space/agent
  asynchronously; `send-to-claude` exits immediately after spawning it.

## Worktrees (external)

Built-in worktree creation is out of scope and intentionally removed. Users who
want a worktree create it in their agent profile command or through an external
orchestrator (such as Herdr above); `send-to-claude` launches with cwd
`$folder` and exposes `$project`, `$folder`, `$title`, `$prompt`,
`$problem_title`, `$branch_name`, `$image` plus the `*_json` variants (and
matching `SEND_TO_CLAUDE_*` env vars).

## Screenshot details

- D-Bus: `org.freedesktop.portal.Desktop` `/org/freedesktop/portal/desktop`,
  `org.freedesktop.portal.Screenshot.Screenshot(sa{sv})` with
  `handle_token` (from pid + nanos) and `interactive=false`.
- Match rule for `org.freedesktop.portal.Request.Response` on the predicted
  request path is installed *before* the method call; response `(u, a{sv})`,
  `uri` is percent-decoded from `file://`.
- PNG bytes read into memory, portal temp file deleted, decoded with
  `png` (8-bit RGB/RGBA/gray/gray-alpha; palette expanded via
  `Transformations::normalize_to_color8`).
- Timeout 10 s returns a clear error; portal cancellation code 1 reported.

## Testing strategy

- Unit tests (`cargo test`): config parsing/round-trip/order/quotes/special
  profile names (spaces/Cyrillic/`=`/`#`/quotes); legacy migration including
  Herdr `$agent_json` inlining; last-selection fallback; API key precedence and
  secrets parsing with temp files; template placeholder expansion (including
  `problem_title`/`branch_name` and `_json` variants) and Herdr round-trip
  through `sh` without injection; AI JSON parser/base64/request body/response
  extraction, fences/prose/unicode, slugify and error cases; tiny in-memory PNG
  encode/decode for RGBA/RGB/gray/gray-alpha and `encode_png_bytes`; crop
  clamping; scaling; prompt rendering; shell quoting; launch cwd/env; URI
  decoding; legacy worktree migration; UI focus/layout/hit tests.
- Live HTTP (manual, not unit): `generate_problem_meta` with a small generated
  PNG and sample bug prompt resolved key via `Config::resolve_api_key`; verified
  one-shot response in ~1.9 s with valid `problem_title` + `branch_name`.
- Manual/CLI: `cargo run -- --capture /tmp/shot.png` verifies live portal
  capture (expect 3840x2160 PNG on this machine, no leftover file in
  `~/Изображения`); `--screenshot` verifies PNG loading;
  `--dry-run --project ... --prompt ... --screenshot ...` prints the expanded
  command without creating files or launching.
- GUI phases B2: unit tests for settings validation/commit/delete/fallback,
  dirty marker/redraw, shortcuts and secret redaction; manual real-display
  checks on XWayland overlay/form (three-choice form, dropdowns, settings tabs,
  directory picker, profile CRUD persistence, relaunch preselection, live
  DeepInfra metadata + harmless agent output, fake-key/no-key error paths,
  legacy migration smoke).
- Phase H: unit tests for accelerator canonicalization/validation, keysym
  conversion (letters/digits/punctuation/F-keys/modifiers, group 0 with ru
  layout, modifier-only, Shift-only rejected), command quoting with spaces and
  apostrophes, GVariant array parse/format, fake gsettings integration
  (collision, apply/update preserves other entries, remove/idempotency, missing
  gsettings error), config hotkey round-trip; real-display screenshots and live
  gsettings add/update/remove with original custom-keybindings list restored.
- GUI phase U2: real-display tests with fake `curl` script and fixture
  AppImage (`$APPIMAGE` temp path) covering Notify available/no-replace, Auto
  background install and config preservation, manual check/install, slow
  download progress + cancel cleanup, checksum/404 errors, Off skipping
  startup check, non-AppImage disabled install note, immediate policy save,
  dismiss, unsaved profile edit preserved while background updater saves, and
  real `curl` missing SHA256SUMS 404 graceful error; screenshots in
  `/tmp/s2c-u2-*.png`.
