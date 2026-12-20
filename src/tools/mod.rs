//! Agent tools: names, input handling, previews (what the approval card shows),
//! and execution. The agent loop calls `preview` first, asks for permission, then calls `execute`.

pub mod fs;
pub mod schema;
pub mod shell;
pub mod todo;
pub mod web;

use std::path::{Path, PathBuf};

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::permissions::ToolKind;
pub use todo::Todo;

/// Cap on tool output returned to the model (characters).
pub const MAX_OUTPUT_CHARS: usize = 30_000;

/// Describes a tool call before it runs. Shown on approval cards.
#[derive(Debug, Clone)]
pub struct Preview {
    pub kind: ToolKind,
    pub title: String,
    /// Command text, URL, or other detail.
    pub detail: Option<String>,
    /// Unified diff for file changes.
    pub diff: Option<String>,
    /// Destructive git command (always asks, never remembered).
    pub destructive: bool,
}

/// The result of running a tool.
#[derive(Debug, Clone, Default)]
pub struct ToolOutput {
    pub ok: bool,
    /// Text sent back to the model.
    pub for_model: String,
    /// One-line summary shown in the transcript.
    pub summary: String,
    pub diff: Option<String>,
    pub todos: Option<Vec<Todo>>,
    pub new_workspace: Option<PathBuf>,
}

impl ToolOutput {
    pub fn success(summary: impl Into<String>, for_model: impl Into<String>) -> ToolOutput {
        ToolOutput {
            ok: true,
            for_model: for_model.into(),
            summary: summary.into(),
            ..Default::default()
        }
    }

    pub fn failure(message: impl Into<String>) -> ToolOutput {
        let message = message.into();
        ToolOutput {
            ok: false,
            for_model: message.clone(),
            summary: message,
            ..Default::default()
        }
    }
}

/// Maps a tool name to its permission category. `None` for unknown tools.
pub fn kind_of(name: &str) -> Option<ToolKind> {
    Some(match name {
        "Read" | "LS" | "Glob" | "Grep" | "TodoWrite" => ToolKind::ReadOnly,
        "Write" | "Edit" | "MultiEdit" => ToolKind::FileEdit,
        "Delete" => ToolKind::Delete,
        "Bash" => ToolKind::Shell,
        "WebFetch" => ToolKind::Web,
        "ChangeFolder" => ToolKind::Folder,
        _ => return None,
    })
}

/// Reads a string argument, accepting either of two names (e.g. `file_path` or `path`).
pub fn str_arg<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
}

pub fn required_str<'a>(input: &'a Value, keys: &[&str]) -> Result<&'a str, String> {
    str_arg(input, keys)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing required argument '{}'.", keys[0]))
}

/// Path shown to the user: relative to the workspace when possible.
pub fn display_path(workspace: &Path, path: &Path) -> String {
    match path.strip_prefix(workspace) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => path.to_string_lossy().to_string(),
    }
}

/// One-line description of a call, shown while it runs (from its raw input).
pub fn summary_for_input(name: &str, input: &Value) -> String {
    let target =
        str_arg(input, &["file_path", "path", "pattern", "url", "command"]).unwrap_or_default();
    let short: String = target.chars().take(90).collect();
    match name {
        "Bash" => format!("$ {short}"),
        "Grep" => format!("Search for \"{short}\""),
        "Glob" => format!("Find {short}"),
        "WebFetch" => format!("Fetch {short}"),
        "TodoWrite" => "Update task list".to_string(),
        "ChangeFolder" => format!("Change folder to {short}"),
        _ if short.is_empty() => name.to_string(),
        _ => format!("{name} {short}"),
    }
}

/// Computes the preview (approval card contents) without changing anything.
pub fn preview(name: &str, input: &Value, workspace: &Path) -> Result<Preview, String> {
    let kind = kind_of(name).ok_or_else(|| format!("Unknown tool '{name}'."))?;
    match name {
        "Write" => fs::preview_write(workspace, input),
        "Edit" | "MultiEdit" => fs::preview_edit(workspace, name, input),
        "Delete" => fs::preview_delete(workspace, input),
        "Bash" => {
            let command = required_str(input, &["command"])?;
            let destructive = crate::git::is_destructive(command);
            let title = if destructive {
                "Run a destructive git command".to_string()
            } else {
                "Run a shell command".to_string()
            };
            Ok(Preview {
                kind,
                title,
                detail: Some(format!("In {}:\n{command}", workspace.display())),
                diff: None,
                destructive,
            })
        }
        "WebFetch" => {
            let url = required_str(input, &["url"])?;
            let domain = web::domain_of(url)?;
            Ok(Preview {
                kind,
                title: format!("Fetch a web page from {domain}"),
                detail: Some(url.to_string()),
                diff: None,
                destructive: false,
            })
        }
        "ChangeFolder" => {
            let raw = required_str(input, &["path", "file_path"])?;
            let target = fs::resolve_folder(workspace, raw)?;
            Ok(Preview {
                kind,
                title: format!("Change the working folder to {}", target.display()),
                detail: Some("Future file tools will only reach inside this folder.".into()),
                diff: None,
                destructive: false,
            })
        }
        _ => Ok(Preview {
            kind,
            title: summary_for_input(name, input),
            detail: None,
            diff: None,
            destructive: false,
        }),
    }
}

/// Runs a tool. Blocking filesystem work is moved onto the blocking pool.
pub async fn execute(
    name: &str,
    input: Value,
    workspace: PathBuf,
    http: reqwest::Client,
    progress: Option<UnboundedSender<String>>,
    cancel: CancellationToken,
) -> ToolOutput {
    match name {
        "Read" => blocking(move || fs::read(&workspace, &input)).await,
        "Write" => blocking(move || fs::write(&workspace, &input)).await,
        "Edit" | "MultiEdit" => {
            let name = name.to_string();
            blocking(move || fs::edit(&workspace, &name, &input)).await
        }
        "LS" => blocking(move || fs::ls(&workspace, &input)).await,
        "Glob" => blocking(move || fs::glob(&workspace, &input)).await,
        "Grep" => blocking(move || fs::grep(&workspace, &input)).await,
        "Delete" => blocking(move || fs::delete(&workspace, &input)).await,
        "ChangeFolder" => blocking(move || fs::change_folder(&workspace, &input)).await,
        "TodoWrite" => match todo::parse(&input) {
            Ok(list) => {
                let open = list.iter().filter(|t| t.status != "completed").count();
                let mut out = ToolOutput::success(
                    format!("Task list updated ({open} open)"),
                    "Task list updated.",
                );
                out.todos = Some(list);
                out
            }
            Err(e) => ToolOutput::failure(e),
        },
        "Bash" => {
            let command = match required_str(&input, &["command"]) {
                Ok(c) => c.to_string(),
                Err(e) => return ToolOutput::failure(e),
            };
            let timeout = input.get("timeout").and_then(Value::as_u64);
            shell::run(&workspace, &command, timeout, progress, cancel).await
        }
        "WebFetch" => {
            let url = match required_str(&input, &["url"]) {
                Ok(u) => u.to_string(),
                Err(e) => return ToolOutput::failure(e),
            };
            web::fetch(&http, &url, cancel).await
        }
        other => ToolOutput::failure(format!("Unknown tool '{other}'.")),
    }
}

async fn blocking<F>(f: F) -> ToolOutput
where
    F: FnOnce() -> ToolOutput + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(out) => out,
        Err(e) => ToolOutput::failure(format!("The tool crashed: {e}")),
    }
}

/// Trims long text to `MAX_OUTPUT_CHARS`, keeping the start and end.
pub fn truncate_output(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_OUTPUT_CHARS {
        return text.to_string();
    }
    let half = MAX_OUTPUT_CHARS / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - half).collect();
    format!(
        "{head}\n\n… [{} characters omitted] …\n\n{tail}",
        count - MAX_OUTPUT_CHARS
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_tool_has_a_permission_kind() {
        for name in [
            "Read",
            "Write",
            "Edit",
            "MultiEdit",
            "LS",
            "Glob",
            "Grep",
            "Bash",
            "TodoWrite",
            "WebFetch",
            "Delete",
            "ChangeFolder",
        ] {
            assert!(kind_of(name).is_some(), "{name}");
        }
        assert!(kind_of("Screenshot").is_none());
    }

    #[test]
    fn truncation_keeps_head_and_tail() {
        let long = "a".repeat(MAX_OUTPUT_CHARS + 500);
        let out = truncate_output(&long);
        assert!(out.contains("characters omitted"));
        assert!(out.chars().count() < long.chars().count());
        assert_eq!(truncate_output("short"), "short");
    }

    #[test]
    fn summaries_name_the_target() {
        let input = json!({"file_path": "src/main.rs"});
        assert_eq!(summary_for_input("Read", &input), "Read src/main.rs");
        assert_eq!(
            summary_for_input("Bash", &json!({"command": "cargo test"})),
            "$ cargo test"
        );
    }
}
