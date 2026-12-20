//! Messages between the UI thread and the async backend.
//!
//! * `UiCommand` flows UI -> backend (tokio unbounded channel).
//! * `UiEvent` flows backend -> UI (std channel, drained once per frame).
//!
//! Approval requests carry a oneshot sender, so the agent waits for the user's answer
//! without the UI thread ever blocking.

use std::path::PathBuf;

use tokio::sync::oneshot;

use crate::api::Usage;
use crate::git::GitInfo;
use crate::permissions::PermissionMode;
use crate::session::{SessionMeta, StoredItem};
use crate::tools::Todo;
use crate::update::UpdateInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Approve,
    ApproveForSession,
    Deny,
}

pub struct ApprovalRequest {
    pub title: String,
    pub detail: Option<String>,
    pub diff: Option<String>,
    pub destructive: bool,
    /// Label for the "remember this kind" button; `None` when it is not offered.
    pub session_label: Option<String>,
    pub approve_label: String,
    pub deny_label: String,
    pub respond: oneshot::Sender<Reply>,
}

pub enum UiEvent {
    TurnStarted,
    /// Streamed assistant text.
    Text(String),
    /// The current text block is complete.
    TextDone,
    ToolStarted {
        id: String,
        name: String,
        summary: String,
    },
    ToolProgress {
        id: String,
        line: String,
    },
    ToolFinished {
        id: String,
        ok: bool,
        summary: String,
        output: String,
        diff: Option<String>,
    },
    Approval(ApprovalRequest),
    Todos(Vec<Todo>),
    Usage {
        session_usage: Usage,
        session_cost: f64,
    },
    /// Transient line such as "Retrying in 4s".
    Status(String),
    /// Persistent note in the transcript.
    Notice(String),
    /// Error shown in the transcript.
    Error(String),
    TurnEnded {
        stopped: bool,
    },
    Restored {
        title: String,
        model: String,
        workspace: PathBuf,
        items: Vec<StoredItem>,
        usage: Usage,
        cost: f64,
    },
    Sessions(Vec<SessionMeta>),
    Workspace {
        path: PathBuf,
        git: Option<GitInfo>,
    },
    Compacted,
    KeySaved(Result<String, String>),
    KeyRemoved,
    Balance(Result<f64, String>),
    UpdateCheck(Result<Option<UpdateInfo>, String>),
    UpdateProgress(f32),
    UpdateReady(PathBuf),
    UpdateFailed(String),
}

pub enum UiCommand {
    Send {
        text: String,
        /// What to show in the transcript when it differs from what is sent (e.g. `/init`).
        display: Option<String>,
        model: String,
        mode: PermissionMode,
        /// Session budget in USD; zero disables it.
        budget_usd: f64,
    },
    Stop,
    NewSession,
    ResumeSession(String),
    ListSessions,
    SetWorkspace(PathBuf),
    Compact {
        model: String,
    },
    SaveKey {
        key: String,
        model: String,
    },
    RemoveKey,
    RefreshBalance,
    CheckUpdate {
        repo: String,
    },
    DownloadUpdate(UpdateInfo),
}
