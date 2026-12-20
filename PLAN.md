# send-to-claude — implementation plan

A tiny, fast, pure-Rust Linux app: take a screenshot, drag a selection,
describe the task, pick a project/worktree, and launch a coding agent in a
terminal.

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
   - Git worktree helpers (validation, path pattern, creation, default branch).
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
     worktree checkbox/branch/path preview, prompt textarea with wrapping +
     scroll + click caret, agent, template + placeholder hint, status line,
     Отмена/Начать buttons.
   - Custom RGBA framebuffer blitted via `x11rb` in strips; `ab_glyph` text
     with regular/bold system font (Cyrillic supported); X11 keymap +
     embedded legacy Cyrillic keysym table; Tab focus cycle, mouse hover/click,
     wheel scroll, X11 CLIPBOARD paste (Ctrl+V), blinking-free bright caret.
4. **Phase 4: launch + polish — DONE**
   - Validation errors stay in form (red); save shot via `save_shot`;
     worktree creation with "Создаю worktree…" progress; project auto-derived
     from folder basename; config upsert + save best-effort; detached launch;
     app exits immediately.
   - Release build (~1.7 MB), unit tests for UI logic, manual real-display
     end-to-end checks (drag selection, Russian typing, folder picker,
     project dropdown, error state, clipboard paste, worktree creation).
5. **Phase 5: independent review fixes — DONE**
   - `--select` consistently documented/tested as source-image pixels.
   - Config: symmetric quoted/escaped project keys (`=`, `#`, spaces, Cyrillic),
     project name validation, atomic save; UI Start validation with red error.
   - Directory picker: symlinked dirs, padding-safe hit testing (shared
     hover/click helper), full-window modal scrim, larger centered panel,
     hidden background hover states.
   - Paste into Project clears auto-project; paste into disabled Branch skipped;
     clipboard pending events processed in order (VecDeque).
   - Status area fits 3 lines with descenders, clipped + ellipsis.
   - X11 blit: visual/depth/byte-order/mask validation, zero-width guard,
     max-request width guard, source bounds checks, pure strip-math tests.
   - Worktree: path placeholder sanitized against `/`/`..`, blank pattern
     defaults; screenshot saved only after worktree success; dry-run validates
     branch only when worktree enabled; portal timeout no longer joins a
     possibly-blocked reader; MIT LICENSE added.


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
   - branch (default `send-YYYYMMDD-HHMMSS`) and worktree toggle/pattern;
   - prompt textarea;
   - agent command (default from config).
6. "Start":
   - validate project name/folder/branch (when worktree enabled);
   - resolve/create project entry;
   - if worktree enabled: `worktree_path` + `create_worktree` (errors shown
     clearly);
   - effective `worktree` = created path or original folder;
   - only after worktree success: save shot via `save_shot`;
   - `render_prompt(user_prompt, shot_path)`, `expand_template`, `launch`.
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
- `worktree.rs` — `sanitize_branch`, `validate_branch`, `is_git_repo`,
  `worktree_path`, `default_branch`, `create_worktree`.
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
  directory picker), editing/shortcuts, start/validation/worktree/launch logic.

## Placeholders

Available in the launch template as `$name` or `${name}`. All values are
single-quoted shell-escaped except `$agent`, which is inserted raw so it may
include flags (e.g. `claude --dangerously-skip-permissions`). Unknown
variables such as `$HOME` are left untouched. `$name` requires a boundary
after the name (not alphanumeric/`_`); use `${name}` when concatenating.

| Placeholder | Value | Quoting |
|---|---|---|
| `$project` | project name | shell-quoted |
| `$folder` | repository folder | shell-quoted |
| `$prompt` | rendered prompt (may contain newlines) | shell-quoted |
| `$agent` | agent command | **raw** (trusted, non-empty required) |
| `$worktree` | effective worktree path (or folder if worktree disabled) | shell-quoted |
| `$branch` | branch name | shell-quoted |
| `$title` | window title | shell-quoted |
| `$image` | screenshot file path | shell-quoted |

Prompt rendering (`render_prompt`): trims user prompt; if non-empty and image
path present appends `\n\nScreenshot: <path>`; if empty uses
`Look at the screenshot and fix the issue shown.` plus the same suffix when
an image path is present.

Launch sets environment variables `SEND_TO_CLAUDE_{PROJECT,FOLDER,PROMPT,AGENT,WORKTREE,BRANCH,TITLE,IMAGE}`,
runs `sh -c <expanded>` with cwd `worktree` (or `folder` if empty), stdin/
stdout/stderr redirected to `/dev/null`, and returns the spawned child.

## Config format

Path: `$XDG_CONFIG_HOME/send-to-claude/config.toml` (default
`~/.config/send-to-claude/config.toml`). Missing file -> defaults. Hand-rolled,
no serde/toml dependencies.

```text
# comments at line start
agent = claude
template = gnome-terminal --title $title --working-directory $worktree -- $agent -p $prompt
worktree = true
worktree_pattern = {repo}.worktrees/{branch}

[projects]
myproject = /home/trousev/src/myproject
```

- Split key/value on first `=`; trim both. Optional surrounding double quotes
  with `\"`, `\\`, `\n`, `\r`, `\t` escapes. `#` only starts a comment at line
  start. Blank lines ignored. Invalid lines ignored.
- `worktree` accepts true/false (also yes/no/1/0/on/off).
- `[projects]`: project name -> folder; duplicate names update in place,
  preserving order. Unknown sections/keys are ignored on load and not
  preserved on save (known settings are rewritten with a header).
- Project names may be quoted/escaped symmetrically (`=`, leading `#`, spaces,
  Cyrillic); validation rejects empty/untrimmed/control names in UI and save.
- `Config::save` creates parent directories and writes atomically (temp file +
  rename); loading never writes.

## Worktrees

- `worktree_path(repo, pattern, branch, project)`: `{repo}` = repo basename,
  `{branch}` = branch with `/` and other unsafe chars replaced by `-`,
  `{project}` = project name sanitized against `/`, `\`, control chars and `..`.
  Leading `~` expands to `$HOME`; relative patterns resolve against repo's
  parent; absolute paths kept; blank pattern falls back to the default.
- `create_worktree(repo, path, branch)`: validates branch (non-empty, no
  whitespace, no `..`, no leading `-`, no invalid ref chars), checks git repo,
  path not existing, branch not existing, creates parent dirs, runs
  `git -C repo worktree add -b branch path`, returns absolute path or clear
  error. Default branch: `send-YYYYMMDD-HHMMSS` (UTC).
- If worktree is disabled, effective working directory is the original folder.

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
  spaces, quotes, `$`, newlines, unknown vars and shell-safety; URI decoding;
  branch validation/sanitization/path patterns; real temp git repo worktree
  creation and error cases.
- Manual/CLI: `cargo run -- --capture /tmp/shot.png` verifies live portal
  capture (expect 3840x2160 PNG on this machine, no leftover file in
  `~/Изображения`); `--screenshot` verifies PNG loading;
  `--dry-run --project ... --prompt ... --screenshot ...` prints the expanded
  command without creating worktrees or launching.
- Later GUI phases: manual checks on XWayland fullscreen overlay and form,
  plus pure-function tests for hit-testing/layout.
