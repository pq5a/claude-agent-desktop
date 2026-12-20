//! CLAUDE.md project memory: discovery in the global folder and in the working folder and its parents.

use std::path::{Path, PathBuf};

use crate::permissions::PermissionMode;

const MAX_FILE_CHARS: usize = 40_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryFile {
    pub path: PathBuf,
    pub content: String,
}

/// Finds CLAUDE.md files in this order: the user's global `~/.claude/CLAUDE.md`,
/// then each folder from the drive root down to the working folder.
/// Missing or unreadable files are skipped.
pub fn discover(workspace: &Path, home: Option<&Path>) -> Vec<MemoryFile> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(home) = home {
        candidates.push(home.join(".claude").join("CLAUDE.md"));
    }
    let start = dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let mut ancestors: Vec<&Path> = start.ancestors().collect();
    ancestors.reverse();
    for dir in ancestors {
        candidates.push(dir.join("CLAUDE.md"));
    }

    let mut seen: Vec<PathBuf> = Vec::new();
    let mut files = Vec::new();
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let key = dunce::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let content: String = raw.chars().take(MAX_FILE_CHARS).collect();
            if !content.trim().is_empty() {
                files.push(MemoryFile { path, content });
            }
        }
    }
    files
}

/// Formats discovered memory for the system prompt.
pub fn render(files: &[MemoryFile]) -> String {
    if files.is_empty() {
        return "No CLAUDE.md files were found. Suggest running /init if the user wants project notes."
            .to_string();
    }
    files
        .iter()
        .map(|f| {
            format!(
                "Contents of {} (project instructions):\n\n{}",
                f.path.display(),
                f.content
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n---\n\n")
}

/// The prompt sent for `/init`. It asks the agent to explore and write a CLAUDE.md.
pub fn init_prompt() -> String {
    "Please analyze this codebase and create a CLAUDE.md file in the working folder containing: \
     build, test, and lint commands; the high-level architecture and important directories; \
     code style conventions you can see in the code; and any setup notes. Keep it concise and \
     accurate. If a CLAUDE.md already exists, read it and improve it rather than replacing useful \
     content. Explore first with LS, Glob, and Read, then write the file with Write."
        .to_string()
}

/// Human-readable mode note for the system prompt.
pub fn mode_note(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::AskBeforeChanges => "Ask before changes: the user approves every write, delete, command, and web fetch.",
        PermissionMode::AcceptEdits => "Accept edits: file edits inside the working folder run automatically; commands and deletions need approval.",
        PermissionMode::FullAuto => "Full auto: tools run without approval. Still avoid destructive actions unless the user asked for them.",
        PermissionMode::PlanOnly => "Plan only: you may read and search but must not change anything. Finish with a plan for the user to approve.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_global_and_ancestor_files_in_order() {
        let root = tempfile::tempdir().expect("tmp");
        let home = root.path().join("home");
        let project = root.path().join("projects").join("site");
        std::fs::create_dir_all(home.join(".claude")).expect("mkdir");
        std::fs::create_dir_all(&project).expect("mkdir");
        std::fs::write(home.join(".claude").join("CLAUDE.md"), "global rule").expect("write");
        std::fs::write(
            root.path().join("projects").join("CLAUDE.md"),
            "parent rule",
        )
        .expect("write");
        std::fs::write(project.join("CLAUDE.md"), "project rule").expect("write");

        let found = discover(&project, Some(&home));
        let texts: Vec<&str> = found.iter().map(|f| f.content.as_str()).collect();
        assert_eq!(texts, vec!["global rule", "parent rule", "project rule"]);
    }

    #[test]
    fn skips_missing_and_empty_files() {
        let dir = tempfile::tempdir().expect("tmp");
        std::fs::write(dir.path().join("CLAUDE.md"), "   \n").expect("write");
        assert!(discover(dir.path(), None)
            .iter()
            .all(|f| !f.content.trim().is_empty()));
    }

    #[test]
    fn render_mentions_when_nothing_is_found() {
        assert!(render(&[]).contains("No CLAUDE.md"));
    }
}
