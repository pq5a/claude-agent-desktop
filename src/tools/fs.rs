//! File tools: Read, Write, Edit, MultiEdit, LS, Glob, Grep, Delete, ChangeFolder.
//! Every path goes through `crate::paths`, so nothing outside the working folder is touched.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use globset::{Glob, GlobMatcher};
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use super::{display_path, required_str, str_arg, truncate_output, Preview, ToolOutput};
use crate::paths::{self, TRASH_DIR};
use crate::permissions::ToolKind;

const READ_DEFAULT_LIMIT: usize = 2000;
const LINE_CHAR_LIMIT: usize = 2000;
const MAX_WRITE_BYTES: usize = 5 * 1024 * 1024;
const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct EditSpec {
    pub old_string: String,
    pub new_string: String,
    #[serde(default)]
    pub replace_all: bool,
}

fn file_arg(input: &Value) -> Result<&str, String> {
    required_str(input, &["file_path", "path"])
}

fn opt_usize(input: &Value, key: &str) -> Option<usize> {
    input.get(key).and_then(Value::as_u64).map(|v| v as usize)
}

/// Resolves a folder for ChangeFolder. Absolute paths are allowed here (this is the
/// one tool meant to leave the current folder), but the target must be an existing directory.
pub fn resolve_folder(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(raw.trim().trim_matches('"'));
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        workspace.join(candidate)
    };
    let real =
        dunce::canonicalize(&joined).map_err(|_| format!("The folder '{raw}' does not exist."))?;
    if !real.is_dir() {
        return Err(format!("'{raw}' is a file, not a folder."));
    }
    Ok(real)
}

/// Applies edits to text in order. Any failure returns an error and the caller writes nothing,
/// which is what makes MultiEdit atomic.
pub fn apply_edits(original: &str, edits: &[EditSpec]) -> Result<String, String> {
    let mut text = original.to_string();
    for (index, edit) in edits.iter().enumerate() {
        text = apply_one(&text, edit).map_err(|message| {
            if edits.len() > 1 {
                format!(
                    "Edit {} of {} failed: {message} No changes were made.",
                    index + 1,
                    edits.len()
                )
            } else {
                message
            }
        })?;
    }
    Ok(text)
}

fn apply_one(text: &str, edit: &EditSpec) -> Result<String, String> {
    if edit.old_string.is_empty() {
        return Err(
            "old_string must not be empty. To create or replace a whole file, use Write.".into(),
        );
    }
    if edit.old_string == edit.new_string {
        return Err(
            "old_string and new_string are identical, so there is nothing to change.".into(),
        );
    }
    let count = text.matches(&edit.old_string).count();
    if count == 0 {
        return Err(
            "old_string was not found in the file. Read the file again and copy the text exactly, including whitespace and indentation."
                .into(),
        );
    }
    if count > 1 && !edit.replace_all {
        return Err(format!(
            "old_string appears {count} times in the file, so the edit is ambiguous. Include more surrounding lines to make it unique, or set replace_all to true."
        ));
    }
    Ok(if edit.replace_all {
        text.replace(&edit.old_string, &edit.new_string)
    } else {
        text.replacen(&edit.old_string, &edit.new_string, 1)
    })
}

/// Applies edits to file content while keeping the file's line endings (CRLF stays CRLF).
pub fn apply_to_content(content: &str, edits: &[EditSpec]) -> Result<String, String> {
    let crlf = content.contains("\r\n");
    if !crlf {
        return apply_edits(content, edits);
    }
    let normalized_edits: Vec<EditSpec> = edits
        .iter()
        .map(|e| EditSpec {
            old_string: e.old_string.replace("\r\n", "\n"),
            new_string: e.new_string.replace("\r\n", "\n"),
            replace_all: e.replace_all,
        })
        .collect();
    let normalized = content.replace("\r\n", "\n");
    let out = apply_edits(&normalized, &normalized_edits)?;
    Ok(out.replace('\n', "\r\n"))
}

/// Unified diff plus added/removed line counts.
pub fn diff_text(path_label: &str, old: &str, new: &str) -> (String, usize, usize) {
    let diff = TextDiff::from_lines(old, new);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let text = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{path_label}"), &format!("b/{path_label}"))
        .to_string();
    (text, added, removed)
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(format!(
            "{} looks like a binary file, so it cannot be edited as text.",
            path.display()
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// ---------- Read ----------

pub fn read(workspace: &Path, input: &Value) -> ToolOutput {
    let raw = match file_arg(input) {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(e),
    };
    let path = match paths::resolve_existing(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    if path.is_dir() {
        return ToolOutput::failure(format!("{raw} is a folder. Use LS to list it."));
    }
    let text = match read_text(&path) {
        Ok(t) => t,
        Err(e) => return ToolOutput::failure(e),
    };
    let offset = opt_usize(input, "offset").unwrap_or(1).max(1);
    let limit = opt_usize(input, "limit")
        .unwrap_or(READ_DEFAULT_LIMIT)
        .max(1);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate().skip(offset - 1).take(limit) {
        let shown: String = if line.chars().count() > LINE_CHAR_LIMIT {
            let cut: String = line.chars().take(LINE_CHAR_LIMIT).collect();
            format!("{cut} … [line truncated]")
        } else {
            line.to_string()
        };
        out.push_str(&format!("{:>6}\t{shown}\n", index + 1));
    }
    if out.is_empty() {
        out = "(no lines in this range)".into();
    }
    let rel = display_path(workspace, &path);
    ToolOutput::success(format!("Read {rel} ({total} lines)"), truncate_output(&out))
}

// ---------- Write ----------

pub fn preview_write(workspace: &Path, input: &Value) -> Result<Preview, String> {
    let raw = file_arg(input)?;
    let content = required_str(input, &["content"]).unwrap_or("");
    if content.len() > MAX_WRITE_BYTES {
        return Err("The file is larger than 5 MB, which is too big to write in one step.".into());
    }
    let path = paths::resolve_for_write(workspace, raw)?;
    if paths::is_git_internal(&paths::canonical_root(workspace)?, &path) {
        return Err("Files inside .git cannot be changed by the agent.".into());
    }
    let rel = display_path(workspace, &path);
    let (title, old) = if path.exists() {
        let old = read_text(&path)?;
        (format!("Overwrite {rel}"), old)
    } else {
        (format!("Create {rel}"), String::new())
    };
    let (diff, added, removed) = diff_text(&rel, &old, content);
    Ok(Preview {
        kind: ToolKind::FileEdit,
        title: format!("{title} (+{added} −{removed})"),
        detail: None,
        diff: Some(diff),
        destructive: false,
    })
}

pub fn write(workspace: &Path, input: &Value) -> ToolOutput {
    let raw = match file_arg(input) {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(e),
    };
    let content = str_arg(input, &["content"]).unwrap_or("");
    if content.len() > MAX_WRITE_BYTES {
        return ToolOutput::failure("The file is larger than 5 MB.");
    }
    let path = match paths::resolve_for_write(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    let rel = display_path(workspace, &path);
    let old = if path.exists() {
        match read_text(&path) {
            Ok(t) => t,
            Err(e) => return ToolOutput::failure(e),
        }
    } else {
        String::new()
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            return ToolOutput::failure(format!("Could not create folders for {rel}: {e}"));
        }
    }
    if let Err(e) = std::fs::write(&path, content) {
        return ToolOutput::failure(format!("Could not write {rel}: {e}"));
    }
    let (diff, added, removed) = diff_text(&rel, &old, content);
    let verb = if old.is_empty() { "Created" } else { "Updated" };
    ToolOutput {
        ok: true,
        for_model: format!("File {rel} written successfully."),
        summary: format!("{verb} {rel} (+{added} −{removed})"),
        diff: Some(diff),
        ..Default::default()
    }
}

// ---------- Edit / MultiEdit ----------

fn edits_from_input(name: &str, input: &Value) -> Result<Vec<EditSpec>, String> {
    if name == "Edit" {
        let old_string = input
            .get("old_string")
            .and_then(Value::as_str)
            .ok_or("Missing required argument 'old_string'.")?;
        let new_string = input
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or("Missing required argument 'new_string'.")?;
        let replace_all = input
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        return Ok(vec![EditSpec {
            old_string: old_string.to_string(),
            new_string: new_string.to_string(),
            replace_all,
        }]);
    }
    let list = input
        .get("edits")
        .cloned()
        .ok_or("Missing required argument 'edits'.")?;
    let edits: Vec<EditSpec> =
        serde_json::from_value(list).map_err(|e| format!("Invalid edits list: {e}"))?;
    if edits.is_empty() {
        return Err("The edits list is empty.".into());
    }
    Ok(edits)
}

fn compute_edit(
    workspace: &Path,
    name: &str,
    input: &Value,
) -> Result<(PathBuf, String, String), String> {
    let raw = file_arg(input)?;
    let path = paths::resolve_existing(workspace, raw)?;
    if path.is_dir() {
        return Err(format!("{raw} is a folder, not a file."));
    }
    let edits = edits_from_input(name, input)?;
    let old = read_text(&path)?;
    let new = apply_to_content(&old, &edits)?;
    Ok((path, old, new))
}

pub fn preview_edit(workspace: &Path, name: &str, input: &Value) -> Result<Preview, String> {
    let (path, old, new) = compute_edit(workspace, name, input)?;
    let rel = display_path(workspace, &path);
    let (diff, added, removed) = diff_text(&rel, &old, &new);
    Ok(Preview {
        kind: ToolKind::FileEdit,
        title: format!("Edit {rel} (+{added} −{removed})"),
        detail: None,
        diff: Some(diff),
        destructive: false,
    })
}

pub fn edit(workspace: &Path, name: &str, input: &Value) -> ToolOutput {
    let (path, old, new) = match compute_edit(workspace, name, input) {
        Ok(v) => v,
        Err(e) => return ToolOutput::failure(e),
    };
    let rel = display_path(workspace, &path);
    if let Err(e) = std::fs::write(&path, &new) {
        return ToolOutput::failure(format!("Could not save {rel}: {e}"));
    }
    let (diff, added, removed) = diff_text(&rel, &old, &new);
    ToolOutput {
        ok: true,
        for_model: format!("The file {rel} has been updated successfully."),
        summary: format!("Edited {rel} (+{added} −{removed})"),
        diff: Some(diff),
        ..Default::default()
    }
}

// ---------- LS / Glob / Grep ----------

pub fn ls(workspace: &Path, input: &Value) -> ToolOutput {
    let raw = str_arg(input, &["path", "file_path"]).unwrap_or(".");
    let dir = match paths::resolve_existing(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    if !dir.is_dir() {
        return ToolOutput::failure(format!("{raw} is not a folder."));
    }
    let read = match std::fs::read_dir(&dir) {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(format!("Could not list {raw}: {e}")),
    };
    let mut entries: Vec<(bool, String, u64)> = read
        .filter_map(Result::ok)
        .map(|entry| {
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            (
                is_dir,
                entry.file_name().to_string_lossy().to_string(),
                size,
            )
        })
        .collect();
    entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let total = entries.len();
    let mut out = String::new();
    for (is_dir, name, size) in entries.iter().take(500) {
        if *is_dir {
            out.push_str(&format!("{name}/\n"));
        } else {
            out.push_str(&format!("{name}  ({size} bytes)\n"));
        }
    }
    if out.is_empty() {
        out = "(empty folder)\n".into();
    }
    ToolOutput::success(
        format!("Listed {} ({total} entries)", display_path(workspace, &dir)),
        out,
    )
}

fn walker(base: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(base)
        .hidden(true)
        .git_ignore(true)
        .git_exclude(true)
        .build()
}

pub fn glob(workspace: &Path, input: &Value) -> ToolOutput {
    let pattern = match required_str(input, &["pattern"]) {
        Ok(p) => p.to_string(),
        Err(e) => return ToolOutput::failure(e),
    };
    let raw = str_arg(input, &["path"]).unwrap_or(".");
    let base = match paths::resolve_existing(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    // A bare pattern such as "*.rs" searches the whole tree, like Claude Code's Glob.
    let effective = if pattern.contains('/') || pattern.starts_with("**") {
        pattern.clone()
    } else {
        format!("**/{pattern}")
    };
    let matcher: GlobMatcher = match Glob::new(&effective) {
        Ok(g) => g.compile_matcher(),
        Err(e) => return ToolOutput::failure(format!("Invalid glob pattern: {e}")),
    };
    let mut hits: Vec<(SystemTime, String)> = Vec::new();
    for entry in walker(&base).filter_map(Result::ok).take(200_000) {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = match entry.path().strip_prefix(&base) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        if matcher.is_match(&rel) {
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(UNIX_EPOCH);
            hits.push((modified, display_path(workspace, entry.path())));
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    let total = hits.len();
    let body: String = hits
        .iter()
        .take(200)
        .map(|(_, p)| format!("{p}\n"))
        .collect();
    let body = if body.is_empty() {
        "No files matched.\n".to_string()
    } else {
        body
    };
    ToolOutput::success(format!("Found {total} files for {pattern}"), body)
}

pub fn grep(workspace: &Path, input: &Value) -> ToolOutput {
    let pattern = match required_str(input, &["pattern"]) {
        Ok(p) => p.to_string(),
        Err(e) => return ToolOutput::failure(e),
    };
    let raw = str_arg(input, &["path"]).unwrap_or(".");
    let base = match paths::resolve_existing(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    let case_insensitive = input.get("-i").and_then(Value::as_bool).unwrap_or(false);
    let regex = match RegexBuilder::new(&pattern)
        .case_insensitive(case_insensitive)
        .multi_line(true)
        .size_limit(10 * 1024 * 1024)
        .build()
    {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(format!("Invalid regular expression: {e}")),
    };
    let file_filter: Option<GlobMatcher> = match str_arg(input, &["glob"]) {
        Some(g) => match Glob::new(g) {
            Ok(g) => Some(g.compile_matcher()),
            Err(e) => return ToolOutput::failure(format!("Invalid glob filter: {e}")),
        },
        None => None,
    };
    let mode = str_arg(input, &["output_mode"]).unwrap_or("files_with_matches");
    let limit = opt_usize(input, "head_limit").unwrap_or(250).max(1);

    let mut lines: Vec<String> = Vec::new();
    let mut files_scanned = 0usize;
    let mut total_matches = 0usize;
    for entry in walker(&base).filter_map(Result::ok) {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel_path = entry
            .path()
            .strip_prefix(&base)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if let Some(filter) = &file_filter {
            if !filter.is_match(&rel_path) && !filter.is_match(entry.file_name()) {
                continue;
            }
        }
        if entry.metadata().map(|m| m.len()).unwrap_or(0) > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        if bytes.iter().take(8000).any(|b| *b == 0) {
            continue;
        }
        files_scanned += 1;
        let text = String::from_utf8_lossy(&bytes);
        let shown = display_path(workspace, entry.path());
        match mode {
            "content" => {
                for (index, line) in text.lines().enumerate() {
                    if regex.is_match(line) {
                        total_matches += 1;
                        if lines.len() < limit {
                            let clipped: String = line.chars().take(300).collect();
                            lines.push(format!("{shown}:{}: {clipped}", index + 1));
                        }
                    }
                }
            }
            "count" => {
                let n = text.lines().filter(|l| regex.is_match(l)).count();
                if n > 0 {
                    total_matches += n;
                    if lines.len() < limit {
                        lines.push(format!("{shown}:{n}"));
                    }
                }
            }
            _ => {
                if regex.is_match(&text) {
                    total_matches += 1;
                    if lines.len() < limit {
                        lines.push(shown);
                    }
                }
            }
        }
    }
    let body = if lines.is_empty() {
        "No matches found.\n".to_string()
    } else {
        let mut b = lines.join("\n");
        b.push('\n');
        b
    };
    ToolOutput::success(
        format!("Search \"{pattern}\": {total_matches} matches in {files_scanned} files"),
        truncate_output(&body),
    )
}

// ---------- Delete / ChangeFolder ----------

fn check_deletable(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let path = paths::resolve_existing(workspace, raw)?;
    let root = paths::canonical_root(workspace)?;
    if path == root {
        return Err("The working folder itself cannot be deleted.".into());
    }
    if paths::is_within(&path, &root.join(TRASH_DIR)) {
        return Err("Items already in .trash cannot be deleted by the agent.".into());
    }
    if paths::is_git_internal(&root, &path) {
        return Err("Files inside .git cannot be deleted by the agent.".into());
    }
    Ok(path)
}

pub fn preview_delete(workspace: &Path, input: &Value) -> Result<Preview, String> {
    let raw = file_arg(input)?;
    let path = check_deletable(workspace, raw)?;
    let rel = display_path(workspace, &path);
    let kind = if path.is_dir() { "folder" } else { "file" };
    Ok(Preview {
        kind: ToolKind::Delete,
        title: format!("Move {kind} {rel} to .trash"),
        detail: Some("Nothing is permanently deleted. You can restore it from .trash.".into()),
        diff: None,
        destructive: false,
    })
}

pub fn delete(workspace: &Path, input: &Value) -> ToolOutput {
    let raw = match file_arg(input) {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(e),
    };
    let path = match check_deletable(workspace, raw) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failure(e),
    };
    let trash = workspace.join(TRASH_DIR);
    if let Err(e) = std::fs::create_dir_all(&trash) {
        return ToolOutput::failure(format!("Could not create .trash: {e}"));
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let base_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".into());
    let mut target = trash.join(format!("{stamp}-{base_name}"));
    let mut counter = 1;
    while target.exists() {
        target = trash.join(format!("{stamp}-{counter}-{base_name}"));
        counter += 1;
    }
    let rel = display_path(workspace, &path);
    match std::fs::rename(&path, &target) {
        Ok(()) => {
            let moved = display_path(workspace, &target);
            ToolOutput::success(
                format!("Moved {rel} to {moved}"),
                format!("Moved {rel} to {moved}. It can be restored from there."),
            )
        }
        Err(e) => ToolOutput::failure(format!("Could not move {rel}: {e}")),
    }
}

pub fn change_folder(workspace: &Path, input: &Value) -> ToolOutput {
    let raw = match required_str(input, &["path", "file_path"]) {
        Ok(r) => r,
        Err(e) => return ToolOutput::failure(e),
    };
    match resolve_folder(workspace, raw) {
        Ok(target) => ToolOutput {
            ok: true,
            for_model: format!(
                "The working folder is now {}. File tools are restricted to this folder.",
                target.display()
            ),
            summary: format!("Working folder: {}", target.display()),
            new_workspace: Some(target),
            ..Default::default()
        },
        Err(e) => ToolOutput::failure(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit_spec(old: &str, new: &str, all: bool) -> EditSpec {
        EditSpec {
            old_string: old.into(),
            new_string: new.into(),
            replace_all: all,
        }
    }

    #[test]
    fn single_edit_replaces_unique_match() {
        let out = apply_edits("alpha beta gamma", &[edit_spec("beta", "BETA", false)]).expect("ok");
        assert_eq!(out, "alpha BETA gamma");
    }

    #[test]
    fn edit_fails_when_not_unique_without_replace_all() {
        let err = apply_edits("x = 1\nx = 1\n", &[edit_spec("x = 1", "x = 2", false)])
            .expect_err("ambiguous");
        assert!(err.contains("2 times"));
    }

    #[test]
    fn replace_all_changes_every_occurrence() {
        let out = apply_edits("x = 1\nx = 1\n", &[edit_spec("x = 1", "x = 2", true)]).expect("ok");
        assert_eq!(out, "x = 2\nx = 2\n");
    }

    #[test]
    fn edit_fails_when_text_missing_or_empty_or_noop() {
        assert!(apply_edits("abc", &[edit_spec("zzz", "y", false)]).is_err());
        assert!(apply_edits("abc", &[edit_spec("", "y", false)]).is_err());
        assert!(apply_edits("abc", &[edit_spec("abc", "abc", false)]).is_err());
    }

    #[test]
    fn multi_edit_is_all_or_nothing() {
        let original = "one two three";
        let edits = [
            edit_spec("one", "1", false),
            edit_spec("missing", "x", false),
        ];
        let result = apply_edits(original, &edits);
        assert!(result.is_err(), "second edit should fail the whole batch");
        // The original string is untouched because apply_edits works on a copy and returns Err.
        assert_eq!(original, "one two three");
    }

    #[test]
    fn multi_edit_applies_edits_in_sequence() {
        let edits = [edit_spec("a", "b", false), edit_spec("b", "c", false)];
        assert_eq!(apply_edits("a", &edits).expect("ok"), "c");
    }

    #[test]
    fn crlf_files_keep_crlf_line_endings() {
        let content = "first\r\nsecond\r\n";
        let out =
            apply_to_content(content, &[edit_spec("first\nsecond", "only", false)]).expect("ok");
        assert_eq!(out, "only\r\n");
    }

    #[test]
    fn write_then_read_round_trip_and_path_guard() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path();
        let out = write(
            ws,
            &json!({"file_path": "notes/a.txt", "content": "hello\nworld\n"}),
        );
        assert!(out.ok, "{}", out.for_model);
        let read_out = read(ws, &json!({"file_path": "notes/a.txt"}));
        assert!(read_out.for_model.contains("hello"));
        let escape = write(ws, &json!({"file_path": "../escape.txt", "content": "x"}));
        assert!(!escape.ok);
    }

    #[test]
    fn failed_multi_edit_leaves_file_unchanged() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path();
        std::fs::write(ws.join("f.txt"), "alpha beta").expect("seed");
        let input = json!({
            "file_path": "f.txt",
            "edits": [
                {"old_string": "alpha", "new_string": "ALPHA"},
                {"old_string": "nope", "new_string": "x"}
            ]
        });
        let out = edit(ws, "MultiEdit", &input);
        assert!(!out.ok);
        assert_eq!(
            std::fs::read_to_string(ws.join("f.txt")).expect("read"),
            "alpha beta"
        );
    }

    #[test]
    fn delete_moves_into_trash() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path();
        std::fs::write(ws.join("old.txt"), "bye").expect("seed");
        let out = delete(ws, &json!({"file_path": "old.txt"}));
        assert!(out.ok, "{}", out.for_model);
        assert!(!ws.join("old.txt").exists());
        let trashed: Vec<_> = std::fs::read_dir(ws.join(TRASH_DIR))
            .expect("trash dir")
            .collect();
        assert_eq!(trashed.len(), 1);
    }

    #[test]
    fn grep_and_glob_find_files() {
        let dir = tempfile::tempdir().expect("tmp");
        let ws = dir.path();
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::write(ws.join("src").join("lib.rs"), "fn needle() {}\n").expect("seed");
        let found = grep(ws, &json!({"pattern": "needle", "output_mode": "content"}));
        assert!(found.for_model.contains("lib.rs:1"));
        let globbed = glob(ws, &json!({"pattern": "*.rs"}));
        assert!(globbed.for_model.contains("lib.rs"));
    }
}
