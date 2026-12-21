use std::path::Path;
use std::process::Command;

fn git_commit_version(manifest_dir: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(manifest_dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let count = String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    if count == 0 {
        return None;
    }
    Some(format!("1.0.{count}"))
}

fn main() {
    println!("cargo:rerun-if-env-changed=SEND_TO_CLAUDE_VERSION");
    println!("cargo:rerun-if-changed=packaging/send-to-claude.png");
    println!("cargo:rerun-if-changed=packaging/send-to-claude-256.png");

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let git_dir = Path::new(&manifest_dir).join(".git");
    if git_dir.is_dir() {
        for rel in [
            "HEAD",
            "packed-refs",
            "refs/heads/main",
            "refs/heads/master",
            "logs/HEAD",
        ] {
            println!("cargo:rerun-if-changed={}", git_dir.join(rel).display());
        }
    } else if git_dir.exists() {
        // Worktrees/submodules use a .git file pointing at the real git dir.
        println!("cargo:rerun-if-changed={}", git_dir.display());
        if let Ok(contents) = std::fs::read_to_string(&git_dir) {
            if let Some(path) = contents.trim().strip_prefix("gitdir:") {
                let real = Path::new(&manifest_dir).join(path.trim());
                for rel in ["HEAD", "packed-refs", "refs/heads/main", "logs/HEAD"] {
                    println!("cargo:rerun-if-changed={}", real.join(rel).display());
                }
            }
        }
    }

    let version = std::env::var("SEND_TO_CLAUDE_VERSION")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| git_commit_version(&manifest_dir))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    println!("cargo:rustc-env=SEND_TO_CLAUDE_VERSION={version}");
}
