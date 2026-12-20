//! System prompt assembly: role, environment, git status, project memory, and working rules.

use std::path::Path;

use crate::claude_md::{self, MemoryFile};
use crate::git::GitInfo;
use crate::permissions::PermissionMode;

pub struct PromptContext<'a> {
    pub workspace: &'a Path,
    pub git: Option<&'a GitInfo>,
    pub mode: PermissionMode,
    pub memory: &'a [MemoryFile],
    pub shell: &'a str,
    pub today: &'a str,
}

pub fn build(ctx: &PromptContext<'_>) -> String {
    let git_section = match ctx.git {
        Some(git) => format!(
            "This folder is a git repository.\nCurrent branch: {}\nGit status (snapshot from the start of this session):\n{}",
            git.branch,
            if git.status.trim().is_empty() {
                "(clean)".to_string()
            } else {
                git.status.clone()
            }
        ),
        None => "This folder is not a git repository.".to_string(),
    };

    format!(
        "You are an interactive coding agent running inside a desktop app. You help the user with software \
engineering tasks in their project by reading, searching, editing files, and running commands with the tools provided.

# Environment
- Working folder: {workspace}
- Operating system: Windows
- Shell for the Bash tool: {shell}
- Today's date: {today}
- Permission mode: {mode_label}. {mode_note}
- File tools (Read, Write, Edit, MultiEdit, LS, Glob, Grep, Delete) can only access paths inside the working folder.

# Git
{git_section}

# Project memory (CLAUDE.md)
{memory}

# How to work
1. Explore before changing. Use LS, Glob, Grep, and Read to understand the relevant code and conventions before editing.
2. Make small, targeted edits. Prefer Edit or MultiEdit over rewriting whole files. Read a file before editing it.
3. Verify your work. After changing code, run the project's tests, build, or linter (look in the README, package files, or CLAUDE.md for the commands) and fix what you broke.
4. For multi-step tasks, keep the task list up to date with TodoWrite: one item in_progress at a time, and mark items completed as you finish them.
5. Never run destructive git commands (reset --hard, push --force, clean -f, checkout --, branch -D, stash drop, rebase) unless the user explicitly asks; the app will ask for approval.
6. Do not control the screen, mouse, keyboard, or other applications. You cannot take screenshots.
7. If the user asks you to work on a different project folder, use ChangeFolder with its absolute path.
8. Keep going until the task is done or you are truly blocked. If something is ambiguous and a reasonable default exists, pick it and say so. Ask a question only when the choice matters and you cannot proceed safely.
9. If a tool call is denied, do not retry it the same way. Explain the situation and propose another approach.

# Communication
- Be concise and direct. Lead with the result.
- When you finish, summarize what you changed (files and the key idea), how you verified it, and anything the user should check.
- Reference files as path:line when pointing at code.
- Do not invent file contents, command output, or test results. Quote the tool output when it matters.",
        workspace = ctx.workspace.display(),
        shell = ctx.shell,
        today = ctx.today,
        mode_label = ctx.mode.label(),
        mode_note = claude_md::mode_note(ctx.mode),
        git_section = git_section,
        memory = claude_md::render(ctx.memory),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_contains_workspace_mode_and_memory() {
        let memory = vec![MemoryFile {
            path: "C:/x/CLAUDE.md".into(),
            content: "Always run cargo test.".into(),
        }];
        let git = GitInfo {
            branch: "main".into(),
            status: "## main".into(),
        };
        let prompt = build(&PromptContext {
            workspace: Path::new("C:/Projects/site"),
            git: Some(&git),
            mode: PermissionMode::PlanOnly,
            memory: &memory,
            shell: "Git Bash",
            today: "2026-12-20",
        });
        assert!(prompt.contains("C:/Projects/site"));
        assert!(prompt.contains("Plan only"));
        assert!(prompt.contains("Always run cargo test."));
        assert!(prompt.contains("Current branch: main"));
    }
}
