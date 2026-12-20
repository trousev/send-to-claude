//! Prompt rendering, shell-safe template expansion and process launching.
//!
//! Template placeholders are `$name` or `${name}`. Every value is wrapped in
//! single quotes (shell-escaped), except `$agent`, which is inserted raw so it
//! may carry flags such as `--dangerously-skip-permissions`. The `*_json`
//! placeholders provide JSON string content (without surrounding quotes) that
//! is also safe inside a single-quoted shell string; `$agent_json` is a complete
//! JSON array of argv tokens (without outer quotes). Unknown variables are left
//! untouched so shell variables like `$HOME` continue to work.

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

// Longer names first so `$prompt_json` is not shadowed by a shorter prefix
// (boundary checks also prevent that, but ordering makes the intent explicit).
const PLACEHOLDERS: [&str; 12] = [
    "project_json",
    "folder_json",
    "prompt_json",
    "agent_json",
    "title_json",
    "image_json",
    "project",
    "folder",
    "prompt",
    "agent",
    "title",
    "image",
];

/// Escape string content for JSON per RFC 8259 (no surrounding quotes).
/// Non-ASCII UTF-8 is kept as-is.
fn json_escape_content(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Escape content for a value already inside a shell single-quoted string.
/// Only `'` needs escaping; no outer quotes are added.
fn shell_single_quote_content(value: &str) -> String {
    value.replace('\'', "'\\''")
}

/// JSON string content (without quotes), safe inside a single-quoted shell
/// string that wraps the JSON document.
fn json_placeholder(value: &str) -> String {
    shell_single_quote_content(&json_escape_content(value))
}

/// Split an agent command into shell-like argv tokens. Supports whitespace,
/// single quotes, double quotes and backslash escapes. Does not expand
/// variables or globs.
fn split_agent_argv(input: &str) -> Result<Vec<String>, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote = Quote::None;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match quote {
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                } else {
                    current.push(c);
                }
            }
            Quote::Double => match c {
                '"' => quote = Quote::None,
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    } else {
                        return Err("unterminated backslash in agent command".to_string());
                    }
                }
                _ => current.push(c),
            },
            Quote::None => {
                if c.is_whitespace() {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else {
                    match c {
                        '\'' => {
                            quote = Quote::Single;
                            in_token = true;
                        }
                        '"' => {
                            quote = Quote::Double;
                            in_token = true;
                        }
                        '\\' => {
                            if let Some(next) = chars.next() {
                                current.push(next);
                                in_token = true;
                            } else {
                                return Err("unterminated backslash in agent command".to_string());
                            }
                        }
                        _ => {
                            current.push(c);
                            in_token = true;
                        }
                    }
                }
            }
        }
    }
    match quote {
        Quote::Single => {
            return Err("unbalanced single quote in agent command".to_string());
        }
        Quote::Double => {
            return Err("unbalanced double quote in agent command".to_string());
        }
        Quote::None => {}
    }
    if in_token {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return Err("agent command has an empty argv".to_string());
    }
    Ok(tokens)
}

/// Build a complete JSON array of argv strings, then make it safe inside a
/// shell single-quoted JSON document (apostrophes become `'\''`).
fn agent_argv_json(agent: &str) -> Result<String, String> {
    let argv = split_agent_argv(agent)?;
    let mut json = String::from("[");
    for (i, token) in argv.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        json.push('"');
        json.push_str(&json_escape_content(token));
        json.push('"');
    }
    json.push(']');
    Ok(shell_single_quote_content(&json))
}

fn placeholder_value(name: &str, ctx: &LaunchContext) -> Result<Option<String>, String> {
    Ok(Some(match name {
        "project" => shell_quote(&ctx.project),
        "folder" => shell_quote(&ctx.folder),
        "prompt" => shell_quote(&ctx.prompt),
        "agent" => ctx.agent.clone(),
        "title" => shell_quote(&ctx.title),
        "image" => shell_quote(&ctx.image),
        "project_json" => json_placeholder(&ctx.project),
        "folder_json" => json_placeholder(&ctx.folder),
        "prompt_json" => json_placeholder(&ctx.prompt),
        "agent_json" => agent_argv_json(&ctx.agent)?,
        "title_json" => json_placeholder(&ctx.title),
        "image_json" => json_placeholder(&ctx.image),
        _ => return Ok(None),
    }))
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
                if let Some(value) = placeholder_value(name, ctx)? {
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
        for name in PLACEHOLDERS {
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
            if let Some(value) = placeholder_value(name, ctx)? {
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
    fn json_escaping_and_shell_single_quote() {
        assert_eq!(json_escape_content("a\"b\\c"), "a\\\"b\\\\c");
        assert_eq!(
            json_escape_content("\u{08}\u{0c}\n\r\t\u{01}\u{1f}"),
            "\\b\\f\\n\\r\\t\\u0001\\u001f"
        );
        assert_eq!(json_escape_content("Привет"), "Привет");
        assert_eq!(shell_single_quote_content("a'b"), "a'\\''b");
        assert_eq!(
            json_placeholder("it's \"x\"\nПривет"),
            "it'\\''s \\\"x\\\"\\nПривет"
        );
    }

    #[test]
    fn agent_tokenizer_handles_quotes_backslashes_and_cyrillic() {
        assert_eq!(
            split_agent_argv("limited 4G 2CPU -- pi").unwrap(),
            vec!["limited", "4G", "2CPU", "--", "pi"]
        );
        assert_eq!(
            split_agent_argv("claude --dangerously-skip-permissions").unwrap(),
            vec!["claude", "--dangerously-skip-permissions"]
        );
        assert_eq!(
            split_agent_argv(r#"sh -c "echo it's""#).unwrap(),
            vec!["sh", "-c", "echo it's"]
        );
        assert_eq!(
            split_agent_argv(r#"echo 'hello world' "a b" c\ d"#).unwrap(),
            vec!["echo", "hello world", "a b", "c d"]
        );
        assert_eq!(
            split_agent_argv(r#"one\ two\\three "a\"b""#).unwrap(),
            vec!["one two\\three", "a\"b"]
        );
        assert_eq!(
            split_agent_argv("агент --модель \"привет мир\"").unwrap(),
            vec!["агент", "--модель", "привет мир"]
        );
        assert_eq!(split_agent_argv(r#"cmd """#).unwrap(), vec!["cmd", ""]);
    }

    #[test]
    fn agent_tokenizer_reports_errors() {
        assert!(split_agent_argv("").unwrap_err().contains("empty argv"));
        assert!(split_agent_argv("   ").unwrap_err().contains("empty argv"));
        assert!(split_agent_argv("claude 'oops")
            .unwrap_err()
            .contains("unbalanced single quote"));
        assert!(split_agent_argv("claude \"oops")
            .unwrap_err()
            .contains("unbalanced double quote"));
        assert!(split_agent_argv("claude \\")
            .unwrap_err()
            .contains("unterminated backslash"));
    }

    #[test]
    fn expand_json_placeholders_and_agent_array() {
        let c = ctx();
        let out = expand_template(
            "$folder_json|${project_json}|$prompt_json|${title_json}|$image_json|$agent_json",
            &c,
        )
        .unwrap();
        assert!(out.starts_with(&format!(
            "{}|{}|{}|{}|{}|[",
            json_placeholder(&c.folder),
            json_placeholder(&c.project),
            json_placeholder(&c.prompt),
            json_placeholder(&c.title),
            json_placeholder(&c.image),
        )));
        assert!(out.ends_with("\"claude\",\"--dangerously-skip-permissions\"]"));
        // JSON placeholders must not be shadowed by shorter names, and
        // unknown longer names stay untouched.
        let out = expand_template("$title_jsonX $prompt_jsonX", &c).unwrap();
        assert_eq!(out, "$title_jsonX $prompt_jsonX");
    }

    #[test]
    fn expand_agent_json_escapes_apostrophe_for_single_quoted_json() {
        let c = LaunchContext {
            agent: r#"sh -c "echo it's""#.into(),
            ..ctx()
        };
        let expanded = expand_template(r#"printf '%s' '{"argv":${agent_json}}'"#, &c).unwrap();
        assert!(expanded.contains("it'\\''s"));
        let output = Command::new("sh").arg("-c").arg(expanded).output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            r#"{"argv":["sh","-c","echo it's"]}"#
        );
    }

    #[test]
    fn expand_agent_json_propagates_tokenizer_errors() {
        let c = LaunchContext {
            agent: "claude 'unbalanced".into(),
            ..ctx()
        };
        let err = expand_template("echo $agent_json", &c).unwrap_err();
        assert!(err.contains("unbalanced single quote"));
    }

    #[test]
    fn herdr_template_roundtrips_through_sh_without_injection() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);

        let dir = std::env::temp_dir().join(format!(
            "stc-herdr-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("herdr-app");
        std::fs::write(&stub, "#!/bin/sh\nprintf '%s' \"$2\" > \"$STC_OUT\"\n").unwrap();
        let mut perms = std::fs::metadata(&stub).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).unwrap();
        let out_path = dir.join("arg.txt");

        let nasty = "It's \"bad\" \\ $HOME `touch pwned-marker`\nПривет";
        let image = "/tmp/shot '1'.png";
        let c = LaunchContext {
            project: "my 'proj'".into(),
            folder: "/home/me/src/my repo".into(),
            prompt: render_prompt(nasty, image),
            agent: "limited 4G 2CPU -- pi".into(),
            title: "ignored".into(),
            image: image.into(),
        };
        let template = r#"herdr-app do 'worktree.new {"repo":"$folder_json","name":"$project_json","argv":$agent_json,"task":"$prompt_json"}'"#;
        let expanded = expand_template(template, &c).unwrap();

        let path_env = format!(
            "{}:{}",
            dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let output = Command::new("sh")
            .arg("-c")
            .arg(&expanded)
            .current_dir(&dir)
            .env("PATH", path_env)
            .env("STC_OUT", &out_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "sh failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !dir.join("pwned-marker").exists(),
            "prompt executed shell code"
        );

        let got = std::fs::read_to_string(&out_path).unwrap();
        let expected = r#"worktree.new {"repo":"/home/me/src/my repo","name":"my 'proj'","argv":["limited","4G","2CPU","--","pi"],"task":"It's \"bad\" \\ $HOME `touch pwned-marker`\nПривет\n\nScreenshot: /tmp/shot '1'.png"}"#;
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
