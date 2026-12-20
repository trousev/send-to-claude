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

## UX flow

1. Global hotkey launches `send-to-claude`.
2. App immediately captures the full screen via portal (blocking; ~fast).
3. Fullscreen overlay shows frozen screen with dimming and crosshair/selection.
4. On mouse-up, crop selection (image is saved later, on successful Start, to
   `<data>/shots/shot-YYYYMMDD-HHMMSS.png`).
5. Form window:
   - preview of cropped selection;
   - project name and folder (choose existing config project, or type folder
     and derive project name from its basename);
   - prompt textarea;
   - agent command (default from config);
   - launch template (default from config).
6. "Start":
   - validate project name, folder (exists and is a directory), agent and
     template;
   - resolve/create project entry;
   - save shot via `save_shot`;
   - `render_prompt(user_prompt, shot_path)`, `expand_template`, `launch`
     (cwd = `$folder`); worktree creation, if desired, happens inside the
     template or an external orchestrator.
7. Exit the app; the terminal with the agent is now running.

Global hotkey (GNOME): Settings -> Keyboard -> Custom Shortcuts -> add command
`/path/to/send-to-claude` bound to a spare shortcut. GNOME runs it on the
Wayland session; screenshot goes through the portal (single permission prompt
may appear the first time).

## Module map (`src/`)

- `lib.rs` — re-exports core modules for the UI binary.
- `config.rs` — `Config` load/save/parse; defaults; projects as ordered
  `Vec<(String, String)>`; project lookup/upsert/find-or-create helpers.
- `paths.rs` — `config_dir`, `config_path`, `data_dir`, `shots_dir`,
  `font_candidates`, `find_font`.
- `timeutil.rs` — UTC `YYYYMMDD-HHMMSS` formatting from `SystemTime`,
  Unix seconds/nanos (no chrono).
- `screenshot.rs` — portal capture, URI percent decoding, PNG decode.
- `image.rs` — `RgbaImage`, `decode_png`, `load_png`, `save_png`,
  `crop_rect`, `scale_bilinear`, `scale_nearest`, `save_shot`.
- `template.rs` — `LaunchContext`, `render_prompt`, `shell_quote`,
  `expand_template`, `launch`.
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
- `ui/form.rs` — form layout, rendering, hit-testing, popups (project dropdown,
  directory picker), editing/shortcuts, start/validation/launch logic.

## Placeholders

Available in the launch template as `$name` or `${name}`. Regular values are
single-quoted shell-escaped except `$agent`, which is inserted raw so it may
include flags (e.g. `claude --dangerously-skip-permissions`). Unknown
variables such as `$HOME` are left untouched. `$name` requires a boundary
after the name (not alphanumeric/`_`); use `${name}` when concatenating.
Longer names (`*_json`) are matched before short prefixes.

JSON placeholders (`*_json`) substitute JSON string **content** without
surrounding quotes, escaped per RFC 8259 (`"`, `\`, `\b`, `\f`, `\n`, `\r`,
`\t`, other `<0x20` as `\u00xx`; non-ASCII UTF-8 preserved), and are also
single-quote-shell-safe: every `'` becomes `'\''` for a context already inside
a single-quoted shell string. Use them inside single-quoted JSON, e.g.
`herdr-app do 'worktree.new {"repo":"$folder_json","task":"$prompt_json"}'`
(not double-quoted shell strings, no extra quotes around the placeholder).
`$agent_json` substitutes a complete JSON array of argv tokens (no outer
quotes) from shell-like splitting of the agent command (whitespace, single and
double quotes, backslash escapes; unbalanced quotes/empty argv are errors).
Its JSON text is also `'` → `'\''` shell-safe inside single-quoted JSON, so an
apostrophe in an agent arg stays valid JSON after shell parsing. Write it as
`"argv":$agent_json`.

| Placeholder | Value | Quoting / context |
|---|---|---|
| `$project` | project name | shell-quoted |
| `$folder` | repository folder | shell-quoted |
| `$prompt` | rendered prompt (may contain newlines) | shell-quoted |
| `$agent` | agent command | **raw** (trusted, non-empty required) |
| `$title` | window title | shell-quoted |
| `$image` | screenshot file path | shell-quoted |
| `$folder_json` | folder as JSON string content, no quotes | inside single-quoted JSON |
| `$project_json` | project name as JSON string content, no quotes | inside single-quoted JSON |
| `$prompt_json` | prompt as JSON string content, no quotes | inside single-quoted JSON |
| `$agent_json` | full JSON array of agent argv tokens | inside single-quoted JSON, no outer quotes |
| `$title_json` | title as JSON string content, no quotes | inside single-quoted JSON |
| `$image_json` | screenshot path as JSON string content, no quotes | inside single-quoted JSON |

Prompt rendering (`render_prompt`): trims user prompt; if non-empty and image
path present appends `\n\nScreenshot: <path>`; if empty uses
`Look at the screenshot and fix the issue shown.` plus the same suffix when
an image path is present.

Launch sets environment variables `SEND_TO_CLAUDE_{PROJECT,FOLDER,PROMPT,AGENT,TITLE,IMAGE}`,
runs `sh -c <expanded>` with cwd `folder`, stdin/stdout/stderr redirected to
`/dev/null`, and returns the spawned child.

## Config format

Path: `$XDG_CONFIG_HOME/send-to-claude/config.toml` (default
`~/.config/send-to-claude/config.toml`). Missing file -> defaults. Hand-rolled,
no serde/toml dependencies.

```text
# comments at line start
agent = claude
template = gnome-terminal --title $title --working-directory $folder -- $agent -p $prompt

[projects]
myproject = /home/trousev/src/myproject
```

- Split key/value on first `=`; trim both. Optional surrounding double quotes
  with `\"`, `\\`, `\n`, `\r`, `\t` escapes. `#` only starts a comment at line
  start. Blank lines ignored. Invalid lines ignored.
- `[projects]`: project name -> folder; duplicate names update in place,
  preserving order. Unknown sections/keys are ignored on load and not
  preserved on save (known settings are rewritten with a header). Legacy
  `worktree` / `worktree_pattern` keys are ignored; legacy `$worktree` /
  `${worktree}` references in `template` are migrated to `$folder` on load.
- Project names may be quoted/escaped symmetrically (`=`, leading `#`, spaces,
  Cyrillic); validation rejects empty/untrimmed/control names in UI and save.
- `Config::save` creates parent directories and writes atomically (temp file +
  rename); loading never writes.

## Интеграция с Herdr (worktree.new)

Default template remains the generic terminal launcher. For the real external
orchestrator Herdr CLI, use this ready-to-use config (no Herdr-specific code in
the app; it is generic template support):

```text
agent = limited 4G 2CPU -- pi
template = herdr-app do 'worktree.new {"repo":"$folder_json","name":"$project_json","argv":$agent_json,"task":"$prompt_json"}'
```

- `repo` = `$folder_json` (Herdr expands `~`); `name` = `$project_json` (space
  title and branch slug); optional `"folder":"Common"` may be added inside the
  JSON for a sidebar folder.
- `$agent_json` splits the agent string shell-like into a JSON argv array:
  `limited 4G 2CPU -- pi` → `["limited","4G","2CPU","--","pi"]`.
- `task` = `$prompt_json`, which includes `\n\nScreenshot: <path>` when an
  image is passed (via `render_prompt`).
- JSON placeholders return string content without outer quotes and are safe
  inside a single-quoted shell JSON document; write `"key":"$prompt_json"` and
  `"argv":$agent_json` (the latter is already an array). Do not use
  double-quoted shell strings for the JSON document.
- `herdr-app do` returns immediately and Herdr creates the worktree/space/agent
  asynchronously; `send-to-claude` exits immediately after spawning it.

## Worktrees (external)

Built-in worktree creation is out of scope and intentionally removed. Users who
want a worktree create it in their launch template or through an external
orchestrator (such as Herdr above); `send-to-claude` launches with cwd
`$folder` and exposes `$project`, `$folder`, `$prompt`, `$agent`, `$title`,
`$image` plus the `*_json` variants (and matching `SEND_TO_CLAUDE_*` env vars).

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

- Unit tests (`cargo test`): config parsing/round-trip/order/quotes/project
  helpers; tiny in-memory PNG encode/decode for RGBA/RGB/gray/gray-alpha;
  crop clamping; scaling; prompt rendering; shell quoting/expansion including
  spaces, quotes, `$`, newlines, unknown vars and shell-safety; JSON
  placeholders, shell single-quote escaping, agent argv tokenizer and Herdr
  `worktree.new` round-trip through `sh` without injection; URI decoding;
  config legacy worktree migration; launch cwd/env; UI focus/layout/hit tests.
- Manual/CLI: `cargo run -- --capture /tmp/shot.png` verifies live portal
  capture (expect 3840x2160 PNG on this machine, no leftover file in
  `~/Изображения`); `--screenshot` verifies PNG loading;
  `--dry-run --project ... --prompt ... --screenshot ...` prints the expanded
  command without creating files or launching.
- Later GUI phases: manual checks on XWayland fullscreen overlay and form,
  plus pure-function tests for hit-testing/layout.
