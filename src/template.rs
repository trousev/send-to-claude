//! Prompt rendering, shell-safe template expansion and process launching.
//!
//! Template placeholders are `$name` or `${name}`. Every string value is
//! wrapped in single quotes (shell-escaped). The `*_json` placeholders provide
//! JSON string content (without surrounding quotes) that is also safe inside a
//! single-quoted shell string. Unknown variables are left untouched so shell
//! variables like `$HOME` continue to work.

use std::process::{Child, Command, Stdio};

const DEFAULT_EMPTY_PROMPT: &str = "Look at the screenshot and fix the issue shown.";

/// Data needed to render a launch command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchContext {
    /// Project profile name.
    pub project: String,
    /// Project folder (also used as the launch working directory).
    pub folder: String,
    /// Project profile title.
    pub title: String,
    /// Rendered prompt (user text plus screenshot suffix, if present).
    pub prompt: String,
    /// AI-generated human-readable problem title.
    pub problem_title: String,
    /// AI-generated branch slug.
    pub branch_name: String,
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
const PLACEHOLDERS: [&str; 14] = [
    "problem_title_json",
    "branch_name_json",
    "project_json",
    "folder_json",
    "prompt_json",
    "title_json",
    "image_json",
    "problem_title",
    "branch_name",
    "project",
    "folder",
    "prompt",
    "title",
    "image",
];

/// Escape string content for JSON per RFC 8259 (no surrounding quotes).
/// Non-ASCII UTF-8 is kept as-is.
pub fn json_escape_content(value: &str) -> String {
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
pub fn shell_single_quote_content(value: &str) -> String {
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
pub fn tokenize_agent(input: &str) -> Result<Vec<String>, String> {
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
pub fn agent_argv_json(agent: &str) -> Result<String, String> {
    let argv = tokenize_agent(agent)?;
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
        "title" => shell_quote(&ctx.title),
        "prompt" => shell_quote(&ctx.prompt),
        "problem_title" => shell_quote(&ctx.problem_title),
        "branch_name" => shell_quote(&ctx.branch_name),
        "image" => shell_quote(&ctx.image),
        "project_json" => json_placeholder(&ctx.project),
        "folder_json" => json_placeholder(&ctx.folder),
        "title_json" => json_placeholder(&ctx.title),
        "prompt_json" => json_placeholder(&ctx.prompt),
        "problem_title_json" => json_placeholder(&ctx.problem_title),
        "branch_name_json" => json_placeholder(&ctx.branch_name),
        "image_json" => json_placeholder(&ctx.image),
        _ => return Ok(None),
    }))
}

/// Expand a launch template for `ctx`.
pub fn expand_template(template: &str, ctx: &LaunchContext) -> Result<String, String> {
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
        .env("SEND_TO_CLAUDE_TITLE", &ctx.title)
        .env("SEND_TO_CLAUDE_PROMPT", &ctx.prompt)
        .env("SEND_TO_CLAUDE_PROBLEM_TITLE", &ctx.problem_title)
        .env("SEND_TO_CLAUDE_BRANCH_NAME", &ctx.branch_name)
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
            title: "my project — fix".into(),
            prompt: "fix it's $HOME `x`\nsecond line".into(),
            problem_title: "Red Color Is Not Really Red".into(),
            branch_name: "red-color-is-not-really-red".into(),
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
        let tpl = "title=$title folder=$folder proj=${project} image=$image prompt=$prompt problem=$problem_title branch=$branch_name";
        let out = expand_template(tpl, &c).unwrap();
        let expected = format!(
            "title='{}' folder='{}' proj='{}' image='{}' prompt='{}' problem='{}' branch='{}'",
            c.title,
            c.folder,
            c.project,
            c.image,
            c.prompt.replace('\'', "'\\''"),
            c.problem_title,
            c.branch_name,
        );
        assert_eq!(out, expected);
        // Prompt with spaces/quotes/newlines/$ survives shell quoting.
        assert!(out.contains("'fix it'\\''s $HOME `x`\nsecond line'"));
    }

    #[test]
    fn unknown_vars_are_left_untouched_and_boundaries_respected() {
        let c = ctx();
        let out = expand_template(
            "echo $HOME $promptX ${nope} $1 $$ $worktree $branch $agent $agent_json ${agent} $title",
            &c,
        )
        .unwrap();
        assert_eq!(
            out,
            format!(
                "echo $HOME $promptX ${{nope}} $1 $$ $worktree $branch $agent $agent_json ${{agent}} '{}'",
                c.title
            )
        );
        let out = expand_template("$problem_titleX $branch_nameX", &c).unwrap();
        assert_eq!(out, "$problem_titleX $branch_nameX");
    }

    #[test]
    fn launch_sets_cwd_and_env() {
        let dir = std::env::temp_dir().join(format!("stc-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.txt");
        let c = LaunchContext {
            project: "proj".into(),
            folder: dir.display().to_string(),
            title: "t".into(),
            prompt: "hello".into(),
            problem_title: "Problem".into(),
            branch_name: "problem".into(),
            image: "/tmp/i.png".into(),
        };
        let script = format!(
            "printf '%s|%s|%s|%s|%s|%s|%s|%s' \"$PWD\" \"$SEND_TO_CLAUDE_PROJECT\" \"$SEND_TO_CLAUDE_FOLDER\" \"$SEND_TO_CLAUDE_PROMPT\" \"$SEND_TO_CLAUDE_PROBLEM_TITLE\" \"$SEND_TO_CLAUDE_BRANCH_NAME\" \"$SEND_TO_CLAUDE_TITLE\" \"$SEND_TO_CLAUDE_IMAGE\" > {}",
            shell_quote(&out.display().to_string())
        );
        let mut child = launch(&c, &script).unwrap();
        let _ = child.wait();
        let got = std::fs::read_to_string(&out).unwrap();
        let expected = format!(
            "{}|proj|{}|hello|Problem|problem|t|/tmp/i.png",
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
            tokenize_agent("limited 4G 2CPU -- pi").unwrap(),
            vec!["limited", "4G", "2CPU", "--", "pi"]
        );
        assert_eq!(
            tokenize_agent("claude --dangerously-skip-permissions").unwrap(),
            vec!["claude", "--dangerously-skip-permissions"]
        );
        assert_eq!(
            tokenize_agent(r#"sh -c "echo it's""#).unwrap(),
            vec!["sh", "-c", "echo it's"]
        );
        assert_eq!(
            tokenize_agent(r#"echo 'hello world' "a b" c\ d"#).unwrap(),
            vec!["echo", "hello world", "a b", "c d"]
        );
        assert_eq!(
            tokenize_agent(r#"one\ two\\three "a\"b""#).unwrap(),
            vec!["one two\\three", "a\"b"]
        );
        assert_eq!(
            tokenize_agent("агент --модель \"привет мир\"").unwrap(),
            vec!["агент", "--модель", "привет мир"]
        );
        assert_eq!(tokenize_agent(r#"cmd """#).unwrap(), vec!["cmd", ""]);
    }

    #[test]
    fn agent_tokenizer_reports_errors() {
        assert!(tokenize_agent("").unwrap_err().contains("empty argv"));
        assert!(tokenize_agent("   ").unwrap_err().contains("empty argv"));
        assert!(tokenize_agent("claude 'oops")
            .unwrap_err()
            .contains("unbalanced single quote"));
        assert!(tokenize_agent("claude \"oops")
            .unwrap_err()
            .contains("unbalanced double quote"));
        assert!(tokenize_agent("claude \\")
            .unwrap_err()
            .contains("unterminated backslash"));
    }

    #[test]
    fn expand_json_placeholders() {
        let c = ctx();
        let out = expand_template(
            "$folder_json|${project_json}|$prompt_json|${title_json}|$image_json|$problem_title_json|$branch_name_json",
            &c,
        )
        .unwrap();
        assert_eq!(
            out,
            format!(
                "{}|{}|{}|{}|{}|{}|{}",
                json_placeholder(&c.folder),
                json_placeholder(&c.project),
                json_placeholder(&c.prompt),
                json_placeholder(&c.title),
                json_placeholder(&c.image),
                json_placeholder(&c.problem_title),
                json_placeholder(&c.branch_name),
            )
        );
        // JSON placeholders must not be shadowed by shorter names, and
        // unknown longer names stay untouched.
        let out = expand_template("$title_jsonX $prompt_jsonX", &c).unwrap();
        assert_eq!(out, "$title_jsonX $prompt_jsonX");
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
            title: "ignored 'title'".into(),
            prompt: render_prompt(nasty, image),
            problem_title: "Bug's \"Title\"".into(),
            branch_name: "bug-s-title".into(),
            image: image.into(),
        };
        let template = r#"herdr-app do 'worktree.new {"repo":"$folder_json","name":"$problem_title_json","branch":"$branch_name_json","task":"$prompt_json"}'"#;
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
        let expected = r#"worktree.new {"repo":"/home/me/src/my repo","name":"Bug's \"Title\"","branch":"bug-s-title","task":"It's \"bad\" \\ $HOME `touch pwned-marker`\nПривет\n\nScreenshot: /tmp/shot '1'.png"}"#;
        assert_eq!(got, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_is_shell_safe() {
        let c = LaunchContext {
            project: "p".into(),
            folder: "/tmp/f".into(),
            prompt: "a'; touch /tmp/pwned; echo '".into(),
            ..Default::default()
        };
        let out = expand_template("printf %s $prompt", &c).unwrap();
        let output = Command::new("sh").arg("-c").arg(out).output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), c.prompt);
    }
}
