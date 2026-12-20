//! Git worktree helpers and timestamped branch names.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::DEFAULT_WORKTREE_PATTERN;
use crate::timeutil;

/// Sanitize a branch name for use as a single path component.
pub fn sanitize_branch(branch: &str) -> String {
    branch
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | ' ' | '\t' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect()
}

/// Sanitize a project name for use as a single path component: path
/// separators, control characters and `..` sequences are replaced so the
/// placeholder cannot escape the pattern directory.
pub fn sanitize_project(project: &str) -> String {
    let mut s: String = project
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | ' ' | '\t' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    while s.contains("..") {
        s = s.replace("..", "-");
    }
    if s.is_empty() || s == "." {
        return "project".to_string();
    }
    s
}

/// Validate a branch name: non-empty, no whitespace, no `..`, not starting
/// with `-`, and no characters forbidden in git refs.
pub fn validate_branch(branch: &str) -> Result<(), String> {
    if branch.is_empty() {
        return Err("branch name is empty".into());
    }
    if branch.trim() != branch {
        return Err(format!(
            "branch name has leading/trailing whitespace: {branch:?}"
        ));
    }
    if branch.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "branch name contains whitespace or control characters: {branch:?}"
        ));
    }
    if branch.contains("..") {
        return Err(format!("branch name must not contain '..': {branch}"));
    }
    if branch.starts_with('-') {
        return Err(format!("branch name must not start with '-': {branch}"));
    }
    if branch.starts_with('/') || branch.ends_with('/') {
        return Err(format!(
            "branch name must not start or end with '/': {branch}"
        ));
    }
    if branch.ends_with('.') || branch.ends_with(".lock") || branch == "@" || branch == "HEAD" {
        return Err(format!("invalid branch name: {branch}"));
    }
    if branch.contains("//")
        || branch.contains("@{")
        || branch
            .chars()
            .any(|c| matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Err(format!("invalid branch name: {branch}"));
    }
    Ok(())
}

/// Is `folder` inside a git working tree?
pub fn is_git_repo(folder: &Path) -> bool {
    if folder.join(".git").exists() {
        return true;
    }
    Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false)
}

fn expand_tilde(pattern: &str) -> PathBuf {
    if pattern == "~" {
        return PathBuf::from(env::var_os("HOME").unwrap_or_default());
    }
    if let Some(rest) = pattern.strip_prefix("~/") {
        let mut p = PathBuf::from(env::var_os("HOME").unwrap_or_default());
        p.push(rest);
        return p;
    }
    PathBuf::from(pattern)
}

/// Resolve a worktree path from `pattern`.
///
/// Placeholders: `{repo}` (repository folder basename), `{branch}` (branch
/// sanitized for paths), `{project}` (project sanitized for paths). A leading
/// `~` is expanded to `$HOME`. Relative patterns are resolved against the
/// repository's parent directory. An empty/blank pattern falls back to
/// [`DEFAULT_WORKTREE_PATTERN`].
pub fn worktree_path(repo: &Path, pattern: &str, branch: &str, project: &str) -> PathBuf {
    let repo_name = repo.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let pattern = if pattern.trim().is_empty() {
        DEFAULT_WORKTREE_PATTERN
    } else {
        pattern
    };
    let expanded = pattern
        .replace("{repo}", repo_name)
        .replace("{branch}", &sanitize_branch(branch))
        .replace("{project}", &sanitize_project(project));
    let path = expand_tilde(&expanded);
    if path.is_absolute() {
        path
    } else {
        let parent = repo.parent().filter(|p| !p.as_os_str().is_empty());
        match parent {
            Some(p) => p.join(path),
            None => path,
        }
    }
}

/// Default branch name for a new worktree: `send-YYYYMMDD-HHMMSS` (UTC).
pub fn default_branch() -> String {
    format!("send-{}", timeutil::compact_timestamp())
}

/// Create a new git worktree at `path` on a new branch `branch`.
pub fn create_worktree(repo: &Path, path: &Path, branch: &str) -> Result<PathBuf, String> {
    validate_branch(branch)?;
    if !is_git_repo(repo) {
        return Err(format!("not a git repository: {}", repo.display()));
    }
    let repo_abs = fs::canonicalize(repo)
        .map_err(|e| format!("failed to resolve repo {}: {e}", repo.display()))?;
    let path_abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| format!("failed to get current dir: {e}"))?
            .join(path)
    };

    if path_abs.exists() {
        return Err(format!(
            "worktree path already exists: {}",
            path_abs.display()
        ));
    }
    let branch_ref = format!("refs/heads/{branch}");
    let exists = Command::new("git")
        .arg("-C")
        .arg(&repo_abs)
        .args(["show-ref", "--verify", "--quiet", &branch_ref])
        .status()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if exists.success() {
        return Err(format!("branch already exists: {branch}"));
    }
    if let Some(parent) = path_abs.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create parent dir {}: {e}", parent.display()))?;
        }
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(&repo_abs)
        .args(["worktree", "add", "-b", branch])
        .arg(&path_abs)
        .output()
        .map_err(|e| format!("failed to run git worktree add: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "git worktree add failed: {}{}",
            stderr.trim(),
            if stdout.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", stdout.trim())
            }
        ));
    }
    Ok(path_abs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("stc-wt-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn branch_helpers() {
        assert_eq!(sanitize_branch("fix/issue-1"), "fix-issue-1");
        assert!(validate_branch("fix/1").is_ok());
        for bad in [
            "",
            "has space",
            "a..b",
            "-lead",
            "x/",
            "/x",
            "a~b",
            "a//b",
            "HEAD",
        ] {
            assert!(
                validate_branch(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
        let b = default_branch();
        assert!(b.starts_with("send-"));
        assert_eq!(b.len(), "send-".len() + 15);
    }

    #[test]
    fn worktree_path_patterns() {
        let repo = Path::new("/home/me/src/myproject");
        assert_eq!(
            worktree_path(repo, "{repo}.worktrees/{branch}", "fix/1", "proj"),
            PathBuf::from("/home/me/src/myproject.worktrees/fix-1")
        );
        assert_eq!(
            worktree_path(repo, "/tmp/wt/{project}/{branch}", "b", "p"),
            PathBuf::from("/tmp/wt/p/b")
        );
        let home = env::var("HOME").unwrap_or_default();
        assert_eq!(
            worktree_path(repo, "~/wt/{repo}", "b", "p"),
            PathBuf::from(home).join("wt/myproject")
        );
        // Empty/blank pattern uses the default.
        assert_eq!(
            worktree_path(repo, "", "b", "p"),
            PathBuf::from("/home/me/src/myproject.worktrees/b")
        );
        assert_eq!(
            worktree_path(repo, "   ", "b", "p"),
            PathBuf::from("/home/me/src/myproject.worktrees/b")
        );
        // Project placeholder is sanitized against separators and `..`.
        assert_eq!(
            worktree_path(repo, "/tmp/wt/{project}/{branch}", "b", "../evil"),
            PathBuf::from("/tmp/wt/--evil/b")
        );
        assert_eq!(
            worktree_path(repo, "/tmp/wt/{project}/{branch}", "b", "a/b"),
            PathBuf::from("/tmp/wt/a-b/b")
        );
        assert_eq!(
            worktree_path(repo, "/tmp/wt/{project}/{branch}", "b", ".."),
            PathBuf::from("/tmp/wt/-/b")
        );
        assert_eq!(
            worktree_path(repo, "/tmp/wt/{project}/{branch}", "b", ""),
            PathBuf::from("/tmp/wt/project/b")
        );
        assert_eq!(sanitize_project("v1.2"), "v1.2");
    }

    #[test]
    fn create_worktree_integration() {
        let base = temp_dir("repo");
        let repo = base.join("demo");
        fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let o = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&o.stderr)
            );
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        fs::write(repo.join("README"), "hi").unwrap();
        run(&["add", "README"]);
        run(&["commit", "-q", "-m", "init"]);

        assert!(is_git_repo(&repo));
        assert!(!is_git_repo(&base));

        let path = base.join("demo.worktrees").join("send-test");
        let created = create_worktree(&repo, &path, "send-test").unwrap();
        assert_eq!(created, path);
        assert!(path.join("README").is_file());

        let again_path = base.join("demo.worktrees").join("other");
        let err = create_worktree(&repo, &again_path, "send-test").unwrap_err();
        assert!(err.contains("branch already exists"), "{err}");

        let err2 = create_worktree(&repo, &path, "another").unwrap_err();
        assert!(err2.contains("already exists"), "{err2}");

        let _ = fs::remove_dir_all(&base);
    }
}
