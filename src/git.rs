//! Git awareness: branch and status at session start, and detection of destructive commands.

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use regex::Regex;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitInfo {
    pub branch: String,
    /// Output of `git status --short --branch`, capped in length.
    pub status: String,
}

const MAX_STATUS_CHARS: usize = 4000;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string(),
    )
}

/// Returns branch and status when `dir` is inside a git work tree; `None` otherwise
/// (including when git is not installed).
pub fn snapshot(dir: &Path) -> Option<GitInfo> {
    if git(dir, &["rev-parse", "--is-inside-work-tree"])? != "true" {
        return None;
    }
    let branch =
        git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let mut status = git(dir, &["status", "--short", "--branch"]).unwrap_or_default();
    if status.chars().count() > MAX_STATUS_CHARS {
        status = status.chars().take(MAX_STATUS_CHARS).collect();
        status.push_str("\n… (status truncated)");
    }
    Some(GitInfo { branch, status })
}

fn destructive_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)\bgit\b[^;&|\n]*?(\breset\s+--hard\b|\bclean\b[^;&|\n]*?\s-[a-z]*f|\bpush\b[^;&|\n]*?(--force|\s-f\b|\s\+\S)|\bcheckout\s+(--\s|-f\b|\.(\s|$))|\brestore\b|\bbranch\s+-[dD]\b|\bstash\s+(drop|clear)\b|\brebase\b|\bfilter-(branch|repo)\b|\breflog\s+expire\b|\bgc\s+--prune|\bupdate-ref\s+-d\b|\btag\s+-d\b|\bworktree\s+remove\b)",
        )
        .expect("static regex")
    })
}

/// True for git commands that discard work or rewrite history. These always need approval.
pub fn is_destructive(command: &str) -> bool {
    destructive_pattern().is_match(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_destructive_git_commands() {
        for cmd in [
            "git reset --hard HEAD~1",
            "git push --force origin main",
            "git push -f",
            "git clean -fd",
            "git checkout -- src/main.rs",
            "git branch -D old",
            "cd repo && git stash drop",
            "git rebase main",
        ] {
            assert!(is_destructive(cmd), "should flag: {cmd}");
        }
    }

    #[test]
    fn allows_ordinary_git_commands() {
        for cmd in [
            "git status",
            "git diff HEAD",
            "git add -A",
            "git commit -m \"fix login\"",
            "git push origin main",
            "git log --oneline -5",
            "cargo test",
        ] {
            assert!(!is_destructive(cmd), "should allow: {cmd}");
        }
    }
}
