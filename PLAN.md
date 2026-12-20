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
2. **Phase 2: X11 overlay**
   - Capture screen immediately on startup, open an override-redirect
     fullscreen window (`DISPLAY` / `x11rb`), draw the frozen screenshot,
     dim it, show crosshair + live selection rectangle, support Esc cancel and
     mouse drag.
   - On release: crop selection (clamped), save shot via `save_shot`, proceed.
3. **Phase 3: form window**
   - Left: cropped screenshot preview (scaled with `scale_bilinear`).
   - Right: project name <-> repo folder picker/link, branch field +
     "create worktree" toggle, prompt textarea, agent command line, template
     preview (optional).
   - Custom framebuffer grid rendered with `RgbaImage`, blitted via
     `x11rb` + XPutImage; text via `ab_glyph` + `paths::find_font()`.
   - Keyboard/mouse focus handling, scroll in prompt, clipboard paste if
     available (X11 selection).
4. **Phase 4: launch + polish**
   - Ensure project exists in config (`find_or_create_project_for_folder`),
     optionally create worktree (`create_worktree`), render prompt with saved
     shot path, expand template, launch detached, save config if changed,
     exit.
   - Error dialog/state for failed git worktree creation or empty agent.
   - Release build, binary size check, manual end-to-end run.

## UX flow

1. Global hotkey launches `send-to-claude`.
2. App immediately captures the full screen via portal (blocking; ~fast).
3. Fullscreen overlay shows frozen screen with dimming and crosshair/selection.
4. On mouse-up, crop selection and save it to
   `<data>/shots/shot-YYYYMMDD-HHMMSS.png` (UTC timestamp, unique suffix).
5. Form window:
   - preview of cropped selection;
   - project name and folder (choose existing config project, or type folder
     and derive project name from its basename);
   - branch (default `send-YYYYMMDD-HHMMSS`) and worktree toggle/pattern;
   - prompt textarea;
   - agent command (default from config).
6. "Start":
   - resolve/create project entry;
   - if worktree enabled: `worktree_path` + `create_worktree` (errors shown
     clearly);
   - effective `worktree` = created path or original folder;
   - `render_prompt(user_prompt, shot_path)`, `expand_template`, `launch`.
7. Exit the app; the terminal with the agent is now running.

Global hotkey (GNOME): Settings -> Keyboard -> Custom Shortcuts -> add command
`/path/to/send-to-claude` bound to a spare shortcut. GNOME runs it on the
Wayland session; screenshot goes through the portal (single permission prompt
may appear the first time).

## Module map (`src/`)

- `lib.rs` — re-exports modules for the UI binary.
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
- `main.rs` — phase-1 CLI stub; later hosts GUI wiring.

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
- `Config::save` creates parent directories; loading never writes.

## Worktrees

- `worktree_path(repo, pattern, branch, project)`: `{repo}` = repo basename,
  `{branch}` = branch with `/` and other unsafe chars replaced by `-`,
  `{project}` = project name. Leading `~` expands to `$HOME`; relative patterns
  resolve against repo's parent; absolute paths kept.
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
