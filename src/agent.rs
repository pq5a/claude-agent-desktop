//! The agent loop: streams a model response, runs the requested tools under the permission
//! mode, feeds the results back, and saves the session after each turn.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use serde_json::{json, Value};
use tokio::sync::{mpsc::unbounded_channel, oneshot};
use tokio_util::sync::CancellationToken;

use crate::api::{ApiClient, ApiError, Completion, Message, StreamUpdate, Usage};
use crate::claude_md;
use crate::config::Price;
use crate::cost::cost_usd;
use crate::events::{ApprovalRequest, Reply, UiEvent};
use crate::git::{self, GitInfo};
use crate::permissions::{decide, Decision, PermissionMode, ToolKind};
use crate::prompt::{self, PromptContext};
use crate::session::{self, SessionFile, StoredItem};
use crate::tools::{self, schema, shell};

/// Sends events to the UI and wakes it up.
pub struct Emitter {
    pub tx: Sender<UiEvent>,
    pub ctx: egui::Context,
}

impl Emitter {
    pub fn send(&self, event: UiEvent) {
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

/// The session the agent is working in.
pub struct SessionState {
    pub file: SessionFile,
    /// Kinds the user approved "for this session".
    pub allowed: HashSet<ToolKind>,
    pub git: Option<GitInfo>,
}

impl SessionState {
    pub fn new(workspace: PathBuf, model: &str) -> SessionState {
        let now = chrono::Utc::now();
        SessionState {
            file: SessionFile {
                id: session::new_id(),
                title: "New chat".into(),
                created: now,
                updated: now,
                workspace: workspace.clone(),
                model: model.to_string(),
                messages: Vec::new(),
                items: Vec::new(),
                usage: Usage::default(),
                cost_usd: 0.0,
            },
            allowed: HashSet::new(),
            git: git::snapshot(&workspace),
        }
    }
}

/// Settings that apply to one turn, copied from the UI when the turn starts.
pub struct TurnSettings {
    pub model: String,
    pub mode: PermissionMode,
    pub max_tokens: u32,
    pub max_iterations: usize,
    pub price: Option<Price>,
    /// Zero disables the budget.
    pub budget_usd: f64,
}

/// Everything a turn needs besides the session itself.
pub struct Deps<'a> {
    pub client: &'a ApiClient,
    pub http: &'a reqwest::Client,
    pub emit: &'a Emitter,
    pub cancel: CancellationToken,
    pub sessions_dir: &'a Path,
}

fn content_text(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
}

fn block_ids(blocks: &[Value], kind: &str, key: &str) -> Vec<String> {
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some(kind))
        .filter_map(|b| b.get(key).and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// Makes sure every `tool_use` in an assistant message has a matching `tool_result` in the
/// next user message. Needed after an interruption, otherwise the API rejects the history.
pub fn repair_tool_results(messages: &mut Vec<Message>) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < messages.len() {
        if messages[i].role == "assistant" {
            let ids = block_ids(&messages[i].content, "tool_use", "id");
            if !ids.is_empty() {
                let next_is_user = matches!(messages.get(i + 1), Some(m) if m.role == "user");
                let answered: HashSet<String> = if next_is_user {
                    block_ids(&messages[i + 1].content, "tool_result", "tool_use_id")
                        .into_iter()
                        .collect()
                } else {
                    HashSet::new()
                };
                let missing: Vec<Value> = ids
                    .iter()
                    .filter(|id| !answered.contains(*id))
                    .map(|id| {
                        json!({
                            "type": "tool_result",
                            "tool_use_id": id,
                            "content": "Interrupted before this tool finished.",
                            "is_error": true
                        })
                    })
                    .collect();
                if !missing.is_empty() {
                    changed = true;
                    if next_is_user {
                        // tool_result blocks must come first in the user message.
                        let rest = std::mem::take(&mut messages[i + 1].content);
                        messages[i + 1].content = missing.into_iter().chain(rest).collect();
                    } else {
                        messages.insert(
                            i + 1,
                            Message {
                                role: "user".into(),
                                content: missing,
                            },
                        );
                    }
                }
            }
        }
        i += 1;
    }
    changed
}

fn system_prompt(state: &SessionState, mode: PermissionMode, shell_name: &str) -> String {
    let home = dirs::home_dir();
    let memory = claude_md::discover(&state.file.workspace, home.as_deref());
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    prompt::build(&PromptContext {
        workspace: &state.file.workspace,
        git: state.git.as_ref(),
        mode,
        memory: &memory,
        shell: shell_name,
        today: &today,
    })
}

/// Shows an approval card and waits for the answer. Cancelling counts as a denial.
async fn ask(
    emit: &Emitter,
    cancel: &CancellationToken,
    request: ApprovalRequest,
    rx: oneshot::Receiver<Reply>,
) -> Reply {
    emit.send(UiEvent::Approval(request));
    tokio::select! {
        _ = cancel.cancelled() => Reply::Deny,
        r = rx => r.unwrap_or(Reply::Deny),
    }
}

/// Runs one user turn to completion (or until stopped), then saves the session.
pub async fn run_turn(
    state: &mut SessionState,
    text: String,
    display: Option<String>,
    settings: &TurnSettings,
    deps: &Deps<'_>,
) {
    let emit = deps.emit;
    emit.send(UiEvent::TurnStarted);

    if state.file.items.is_empty() {
        state.file.title = session::title_from(&text);
    }
    repair_tool_results(&mut state.file.messages);
    state.file.messages.push(Message::user_text(text));
    state.file.items.push(StoredItem::User {
        text: display.unwrap_or_else(|| {
            state
                .file
                .messages
                .last()
                .map(|m| content_text(&m.content))
                .unwrap_or_default()
        }),
    });

    let stopped = run_loop(state, settings, deps).await;

    state.file.updated = chrono::Utc::now();
    if let Err(e) = session::save(deps.sessions_dir, &state.file) {
        emit.send(UiEvent::Error(e));
    }
    emit.send(UiEvent::TurnEnded { stopped });
}

/// Returns true when the turn was stopped by the user or by a budget decision.
async fn run_loop(state: &mut SessionState, settings: &TurnSettings, deps: &Deps<'_>) -> bool {
    let emit = deps.emit;
    let shell_name = shell::detect_shell().name();
    let mut budget_waived = false;

    for _ in 0..settings.max_iterations {
        if deps.cancel.is_cancelled() {
            return true;
        }

        // Budget check before each model call.
        if settings.budget_usd > 0.0 && state.file.cost_usd >= settings.budget_usd && !budget_waived
        {
            let (tx, rx) = oneshot::channel();
            let reply = ask(
                emit,
                &deps.cancel,
                ApprovalRequest {
                    title: format!(
                        "Session cost has reached the ${:.2} budget.",
                        settings.budget_usd
                    ),
                    detail: Some("Continue to spend more on this session?".into()),
                    diff: None,
                    destructive: false,
                    session_label: None,
                    approve_label: "Continue".into(),
                    deny_label: "Stop".into(),
                    respond: tx,
                },
                rx,
            )
            .await;
            if reply != Reply::Approve {
                emit.send(UiEvent::Notice("Stopped at the budget limit.".into()));
                return true;
            }
            budget_waived = true;
        }

        let system = system_prompt(state, settings.mode, shell_name);
        let body = json!({
            "model": settings.model,
            "max_tokens": settings.max_tokens,
            "system": system,
            "tools": schema::definitions(shell_name),
            "messages": state.file.messages,
        });

        let mut on_update = |u: StreamUpdate| match u {
            StreamUpdate::Text(t) => emit.send(UiEvent::Text(t)),
        };
        let mut on_retry = |s: String| emit.send(UiEvent::Status(s));
        let completion: Completion = match deps
            .client
            .stream(&body, &deps.cancel, &mut on_update, &mut on_retry)
            .await
        {
            Ok(c) => c,
            Err(ApiError::Cancelled) => {
                emit.send(UiEvent::TextDone);
                return true;
            }
            Err(e) => {
                emit.send(UiEvent::TextDone);
                emit.send(UiEvent::Error(e.user_message()));
                return false;
            }
        };
        emit.send(UiEvent::TextDone);
        if completion.stop_reason.as_deref() == Some("max_tokens") {
            emit.send(UiEvent::Notice(
                "The response hit the output limit and was cut short.".into(),
            ));
        }

        state.file.usage.add(&completion.usage);
        state.file.cost_usd += cost_usd(settings.price, &completion.usage);
        emit.send(UiEvent::Usage {
            session_usage: state.file.usage,
            session_cost: state.file.cost_usd,
        });

        let answer = content_text(&completion.content);
        if !answer.trim().is_empty() {
            state
                .file
                .items
                .push(StoredItem::Assistant { text: answer });
        }
        state.file.messages.push(Message {
            role: "assistant".into(),
            content: completion.content.clone(),
        });

        let tool_uses: Vec<(String, String, Value)> = completion
            .content
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .map(|b| {
                (
                    b.get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    b.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    b.get("input").cloned().unwrap_or_else(|| json!({})),
                )
            })
            .collect();

        if tool_uses.is_empty() {
            return false;
        }

        let mut results: Vec<Value> = Vec::new();
        for (id, name, input) in tool_uses {
            if deps.cancel.is_cancelled() {
                return true;
            }
            let (ok, for_model, summary, output, diff) =
                run_one_tool(state, settings, deps, &id, &name, input).await;
            emit.send(UiEvent::ToolFinished {
                id: id.clone(),
                ok,
                summary: summary.clone(),
                output: output.clone(),
                diff: diff.clone(),
            });
            state.file.items.push(StoredItem::Tool {
                name: name.clone(),
                summary,
                ok,
                output,
                diff,
            });
            results.push(json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": for_model,
                "is_error": !ok,
            }));
        }
        state.file.messages.push(Message {
            role: "user".into(),
            content: results,
        });
    }

    emit.send(UiEvent::Notice(format!(
        "Stopped after {} tool steps. Send a message to continue.",
        settings.max_iterations
    )));
    false
}

/// Previews, asks for permission if needed, executes, and reports one tool call.
/// Returns (ok, text for the model, summary, transcript output, diff).
async fn run_one_tool(
    state: &mut SessionState,
    settings: &TurnSettings,
    deps: &Deps<'_>,
    id: &str,
    name: &str,
    input: Value,
) -> (bool, String, String, String, Option<String>) {
    let emit = deps.emit;
    emit.send(UiEvent::ToolStarted {
        id: id.to_string(),
        name: name.to_string(),
        summary: tools::summary_for_input(name, &input),
    });

    let workspace = state.file.workspace.clone();
    let preview = match tools::preview(name, &input, &workspace) {
        Ok(p) => p,
        Err(e) => return (false, e.clone(), e, String::new(), None),
    };

    let remembered = state.allowed.contains(&preview.kind);
    match decide(settings.mode, preview.kind, preview.destructive, remembered) {
        Decision::Deny(msg) => return (false, msg.clone(), msg, String::new(), None),
        Decision::Allow => {}
        Decision::Ask => {
            let (tx, rx) = oneshot::channel();
            let session_label = if preview.destructive || preview.kind == ToolKind::Folder {
                None
            } else {
                Some("Approve this type for this session".to_string())
            };
            let reply = ask(
                emit,
                &deps.cancel,
                ApprovalRequest {
                    title: preview.title.clone(),
                    detail: preview.detail.clone(),
                    diff: preview.diff.clone(),
                    destructive: preview.destructive,
                    session_label,
                    approve_label: "Approve".into(),
                    deny_label: "Deny".into(),
                    respond: tx,
                },
                rx,
            )
            .await;
            match reply {
                Reply::Approve => {}
                Reply::ApproveForSession => {
                    if !preview.destructive && preview.kind != ToolKind::Folder {
                        state.allowed.insert(preview.kind);
                    }
                }
                Reply::Deny => {
                    let msg = "The user denied this action.".to_string();
                    return (false, msg.clone(), msg, String::new(), None);
                }
            }
        }
    }

    let (ptx, mut prx) = unbounded_channel::<String>();
    let fut = tools::execute(
        name,
        input,
        workspace,
        deps.http.clone(),
        Some(ptx),
        deps.cancel.clone(),
    );
    tokio::pin!(fut);
    let out = loop {
        tokio::select! {
            out = &mut fut => break out,
            Some(line) = prx.recv() => emit.send(UiEvent::ToolProgress { id: id.to_string(), line }),
        }
    };
    while let Ok(line) = prx.try_recv() {
        emit.send(UiEvent::ToolProgress {
            id: id.to_string(),
            line,
        });
    }

    if let Some(todos) = out.todos.clone() {
        emit.send(UiEvent::Todos(todos));
    }
    if let Some(path) = out.new_workspace.clone() {
        state.git = git::snapshot(&path);
        state.file.workspace = path.clone();
        emit.send(UiEvent::Workspace {
            path,
            git: state.git.clone(),
        });
    }

    let for_model = tools::truncate_output(&out.for_model);
    let output = tools::truncate_output(&out.for_model);
    (out.ok, for_model, out.summary, output, out.diff)
}

/// Replaces the history with a summary so the conversation can continue in less context.
pub async fn compact(state: &mut SessionState, model: &str, max_tokens: u32, deps: &Deps<'_>) {
    let emit = deps.emit;
    emit.send(UiEvent::TurnStarted);
    if state.file.messages.is_empty() {
        emit.send(UiEvent::Notice("Nothing to compact yet.".into()));
        emit.send(UiEvent::TurnEnded { stopped: false });
        return;
    }
    repair_tool_results(&mut state.file.messages);
    let mut request = state.file.messages.clone();
    request.push(Message::user_text(
        "Summarise this conversation so far for your own future reference: the user's goals, decisions made, files changed, and open tasks. Be concise and factual. Reply with the summary only.",
    ));
    let body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "system": "You summarise conversations accurately and concisely.",
        "messages": request,
    });
    let mut on_update = |u: StreamUpdate| match u {
        StreamUpdate::Text(t) => emit.send(UiEvent::Text(t)),
    };
    let mut on_retry = |s: String| emit.send(UiEvent::Status(s));
    match deps
        .client
        .stream(&body, &deps.cancel, &mut on_update, &mut on_retry)
        .await
    {
        Ok(done) => {
            emit.send(UiEvent::TextDone);
            let summary = content_text(&done.content);
            state.file.usage.add(&done.usage);
            state.file.messages = vec![
                Message::user_text(format!("Summary of the conversation so far:\n\n{summary}")),
                Message {
                    role: "assistant".into(),
                    content: vec![
                        json!({"type": "text", "text": "Understood. I will continue from this summary."}),
                    ],
                },
            ];
            state.file.items.push(StoredItem::Notice {
                text: "Conversation compacted.".into(),
            });
            emit.send(UiEvent::Compacted);
            emit.send(UiEvent::Notice("Conversation compacted.".into()));
        }
        Err(ApiError::Cancelled) => emit.send(UiEvent::Notice("Compact cancelled.".into())),
        Err(e) => emit.send(UiEvent::Error(e.user_message())),
    }
    state.file.updated = chrono::Utc::now();
    if let Err(e) = session::save(deps.sessions_dir, &state.file) {
        emit.send(UiEvent::Error(e));
    }
    emit.send(UiEvent::TurnEnded {
        stopped: deps.cancel.is_cancelled(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, content: Vec<Value>) -> Message {
        Message {
            role: role.into(),
            content,
        }
    }

    #[test]
    fn dangling_tool_use_gets_a_result() {
        let mut messages = vec![
            Message::user_text("hi"),
            msg(
                "assistant",
                vec![json!({"type": "tool_use", "id": "t1", "name": "LS", "input": {}})],
            ),
        ];
        assert!(repair_tool_results(&mut messages));
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].role, "user");
        assert_eq!(messages[2].content[0]["tool_use_id"], "t1");
        assert_eq!(messages[2].content[0]["is_error"], true);
        // Second pass changes nothing.
        assert!(!repair_tool_results(&mut messages));
    }

    #[test]
    fn partial_results_are_completed_at_the_front() {
        let mut messages = vec![
            msg(
                "assistant",
                vec![
                    json!({"type": "tool_use", "id": "a", "name": "LS", "input": {}}),
                    json!({"type": "tool_use", "id": "b", "name": "LS", "input": {}}),
                ],
            ),
            msg(
                "user",
                vec![
                    json!({"type": "tool_result", "tool_use_id": "a", "content": "ok"}),
                    json!({"type": "text", "text": "note"}),
                ],
            ),
        ];
        assert!(repair_tool_results(&mut messages));
        assert_eq!(messages.len(), 2);
        let ids: Vec<&str> = messages[1]
            .content
            .iter()
            .filter_map(|b| b["tool_use_id"].as_str())
            .collect();
        assert_eq!(ids, vec!["b", "a"]);
        assert_eq!(messages[1].content.len(), 3);
    }

    #[test]
    fn plain_conversation_is_untouched() {
        let mut messages = vec![
            Message::user_text("hi"),
            msg("assistant", vec![json!({"type": "text", "text": "hello"})]),
        ];
        assert!(!repair_tool_results(&mut messages));
        assert_eq!(messages.len(), 2);
    }
}
