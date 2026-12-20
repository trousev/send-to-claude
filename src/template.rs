//! Prompt rendering, shell-safe template expansion and process launching.
//!
//! Template placeholders are `$name` or `${name}`. Every value is wrapped in
//! single quotes (shell-escaped), except `$agent`, which is inserted raw so it
//! may carry flags such as `--dangerously-skip-permissions`. Unknown variables
//! are left untouched so shell variables like `$HOME` continue to work.

use std::process::{Child, Command, Stdio};

const DEFAULT_EMPTY_PROMPT: &str = "Look at the screenshot and fix the issue shown.";

/// Data needed to render a launch command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchContext {
    pub project: String,
    /// Project folder (also used as the launch working directory).
    pub folder: String,
    /// User prompt (without the screenshot suffix).
    pub prompt: String,
    /// Agent command line, inserted raw into the template.
    pub agent: String,
    pub title: String,
    /// Screenshot file path (may be empty).
    pub image: String,
}

/// Combine the user's prompt with the screenshot path.
pub fn render_prompt(user_prompt: &str, image_path: &str) -> String {
    let trimmed = user_prompt.trim();
    let base = if trimmed.is_empty() {
        DEFAULT_EMPTY_PROMPT
    } else {
        trimmed
    };
    let image_path = image_path.trim();
    if image_path.is_empty() {
        base.to_string()
    } else {
        format!("{base}\n\nScreenshot: {image_path}")
    }
}

/// Single-quote a value for POSIX `sh`.
pub fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

const PLACEHOLDERS: [(&str, bool); 6] = [
    // (name, insert raw instead of shell-quoted)
    ("project", false),
    ("folder", false),
    ("prompt", false),
    ("agent", true),
    ("title", false),
    ("image", false),
];

fn placeholder_value(name: &str, ctx: &LaunchContext) -> Option<String> {
    Some(match name {
        "project" => shell_quote(&ctx.project),
        "folder" => shell_quote(&ctx.folder),
        "prompt" => shell_quote(&ctx.prompt),
        "agent" => ctx.agent.clone(),
        "title" => shell_quote(&ctx.title),
        "image" => shell_quote(&ctx.image),
        _ => return None,
    })
}

/// Expand a launch template for `ctx`.
///
/// Errors if the agent is empty (when the template references it or in
/// general: launching without an agent is never useful).
pub fn expand_template(template: &str, ctx: &LaunchContext) -> Result<String, String> {
    if ctx.agent.trim().is_empty() {
        return Err("agent command is empty; set `agent` in the config".to_string());
    }
    let mut out = String::with_capacity(template.len() + 64);
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            // Copy one UTF-8 char.
            let ch = template[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // `${name}` form.
        if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(rel_end) = template[i + 2..].find('}') {
                let name = &template[i + 2..i + 2 + rel_end];
                if let Some(value) = placeholder_value(name, ctx) {
                    out.push_str(&value);
                    i = i + 2 + rel_end + 1;
                    continue;
                }
            }
            out.push('$');
            i += 1;
            continue;
        }
        // `$name` form: longest name, followed by a non-identifier boundary.
        let rest = &template[i + 1..];
        let mut matched = false;
        for (name, _) in PLACEHOLDERS {
            if !rest.starts_with(name) {
                continue;
            }
            let after = rest[name.len()..].chars().next();
            let boundary = match after {
                None => true,
                Some(c) => !(c.is_ascii_alphanumeric() || c == '_'),
            };
            if !boundary {
                continue;
            }
            if let Some(value) = placeholder_value(name, ctx) {
                out.push_str(&value);
                i += 1 + name.len();
                matched = true;
                break;
            }
        }
        if !matched {
            out.push('$');
            i += 1;
        }
    }
    Ok(out)
}

/// Expand the template and spawn it detached via `sh -c`.
///
/// Output streams are connected to `/dev/null`; the working directory is
/// `ctx.folder`. Also exports `SEND_TO_CLAUDE_*` environment variables for the
/// launched command.
pub fn launch(ctx: &LaunchContext, template: &str) -> Result<Child, String> {
    let expanded = expand_template(template, ctx)?;
    let cwd = ctx.folder.as_str();

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&expanded);
    if !cwd.is_empty() {
        cmd.current_dir(cwd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.env("SEND_TO_CLAUDE_PROJECT", &ctx.project)
        .env("SEND_TO_CLAUDE_FOLDER", &ctx.folder)
        .env("SEND_TO_CLAUDE_PROMPT", &ctx.prompt)
        .env("SEND_TO_CLAUDE_AGENT", &ctx.agent)
        .env("SEND_TO_CLAUDE_TITLE", &ctx.title)
        .env("SEND_TO_CLAUDE_IMAGE", &ctx.image);

    cmd.spawn()
        .map_err(|e| format!("failed to launch `sh -c {expanded}` in {cwd}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LaunchContext {
        LaunchContext {
            project: "my project".into(),
            folder: "/home/me/src/my project".into(),
            prompt: "fix it's $HOME `x`\nsecond line".into(),
            agent: "claude --dangerously-skip-permissions".into(),
            title: "my project — fix".into(),
            image: "/tmp/shot.png".into(),
        }
    }

    #[test]
    fn render_prompt_cases() {
        assert_eq!(
            render_prompt("  hello  ", "/tmp/a.png"),
            "hello\n\nScreenshot: /tmp/a.png"
        );
        assert_eq!(render_prompt("hello", ""), "hello");
        assert_eq!(
            render_prompt("   ", "/tmp/a.png"),
            "Look at the screenshot and fix the issue shown.\n\nScreenshot: /tmp/a.png"
        );
        assert_eq!(
            render_prompt("", ""),
            "Look at the screenshot and fix the issue shown."
        );
    }

    #[test]
    fn shell_quote_handles_quotes_and_dollars() {
        assert_eq!(shell_quote("abc"), "'abc'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("it's $HOME\n`x`"), "'it'\\''s $HOME\n`x`'");
    }

    #[test]
    fn expand_all_placeholders_and_forms() {
        let c = ctx();
        let tpl =
            "title=$title folder=$folder proj=${project} agent=$agent image=$image prompt=$prompt";
        let out = expand_template(tpl, &c).unwrap();
        let expected = format!(
            "title='{}' folder='{}' proj='{}' agent={} image='{}' prompt='{}'",
            c.title,
            c.folder,
            c.project,
            c.agent,
            c.image,
            c.prompt.replace('\'', "'\\''"),
        );
        assert_eq!(out, expected);
        // Prompt with spaces/quotes/newlines/$ survives shell quoting.
        assert!(out.contains("'fix it'\\''s $HOME `x`\nsecond line'"));
    }

    #[test]
    fn unknown_vars_are_left_untouched_and_boundaries_respected() {
        let c = ctx();
        let out = expand_template(
            "echo $HOME $promptX ${nope} $1 $$ $worktree $branch $title",
            &c,
        )
        .unwrap();
        assert_eq!(
            out,
            format!(
                "echo $HOME $promptX ${{nope}} $1 $$ $worktree $branch '{}'",
                c.title
            )
        );
    }

    #[test]
    fn empty_agent_is_an_error() {
        let mut c = ctx();
        c.agent = "  ".into();
        assert!(expand_template("$agent -p $prompt", &c).is_err());
    }

    #[test]
    fn launch_sets_cwd_and_env() {
        let dir = std::env::temp_dir().join(format!("stc-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.txt");
        let c = LaunchContext {
            project: "proj".into(),
            folder: dir.display().to_string(),
            prompt: "hello".into(),
            agent: "echo".into(),
            title: "t".into(),
            image: "/tmp/i.png".into(),
        };
        let script = format!(
            "printf '%s|%s|%s|%s|%s|%s|%s' \"$PWD\" \"$SEND_TO_CLAUDE_PROJECT\" \"$SEND_TO_CLAUDE_FOLDER\" \"$SEND_TO_CLAUDE_PROMPT\" \"$SEND_TO_CLAUDE_AGENT\" \"$SEND_TO_CLAUDE_TITLE\" \"$SEND_TO_CLAUDE_IMAGE\" > {}",
            shell_quote(&out.display().to_string())
        );
        let mut child = launch(&c, &script).unwrap();
        let _ = child.wait();
        let got = std::fs::read_to_string(&out).unwrap();
        let expected = format!(
            "{}|proj|{}|hello|echo|t|/tmp/i.png",
            dir.display(),
            dir.display()
        );
        assert_eq!(got, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_is_shell_safe() {
        let c = LaunchContext {
            project: "p".into(),
            folder: "/tmp/f".into(),
            prompt: "a'; touch /tmp/pwned; echo '".into(),
            agent: "echo".into(),
            ..Default::default()
        };
        let out = expand_template("printf %s $prompt", &c).unwrap();
        let output = Command::new("sh").arg("-c").arg(out).output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), c.prompt);
    }
}
