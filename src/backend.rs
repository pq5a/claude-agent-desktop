//! The backend task. It owns the API client and the current session, handles `UiCommand`s,
//! and runs each model turn in its own task so the command loop stays responsive (Stop works).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::{mpsc::UnboundedReceiver, Mutex};
use tokio_util::sync::CancellationToken;

use crate::agent::{self, Deps, Emitter, SessionState, TurnSettings};
use crate::api::{ApiClient, ApiError};
use crate::config::AppConfig;
use crate::events::{UiCommand, UiEvent};
use crate::update::{self, CURRENT_VERSION};
use crate::{secrets, session};

enum Work {
    Turn {
        text: String,
        display: Option<String>,
    },
    Compact,
}

pub struct Backend {
    emit: Arc<Emitter>,
    http: reqwest::Client,
    config: AppConfig,
    sessions_dir: PathBuf,
    client: Option<Arc<ApiClient>>,
    state: Arc<Mutex<SessionState>>,
    busy: Arc<AtomicBool>,
    cancel: CancellationToken,
}

/// Runs until the UI drops its command sender.
pub async fn run(
    mut rx: UnboundedReceiver<UiCommand>,
    emit: Arc<Emitter>,
    http: reqwest::Client,
    config: AppConfig,
    sessions_dir: PathBuf,
    workspace: PathBuf,
    key: Option<String>,
) {
    let model = config.default_model();
    let client = key.map(|k| Arc::new(ApiClient::new(http.clone(), &config.api_base, &k)));
    let mut backend = Backend {
        emit,
        http,
        sessions_dir,
        client,
        state: Arc::new(Mutex::new(SessionState::new(workspace, &model))),
        config,
        busy: Arc::new(AtomicBool::new(false)),
        cancel: CancellationToken::new(),
    };
    while let Some(cmd) = rx.recv().await {
        backend.handle(cmd).await;
    }
}

impl Backend {
    fn notice(&self, text: &str) {
        self.emit.send(UiEvent::Notice(text.to_string()));
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Starts a turn or compaction in a background task. Caller checks `busy` and the client first.
    fn spawn_work(&mut self, client: Arc<ApiClient>, work: Work, settings: TurnSettings) {
        self.cancel = CancellationToken::new();
        self.busy.store(true, Ordering::SeqCst);
        let cancel = self.cancel.clone();
        let state = self.state.clone();
        let busy = self.busy.clone();
        let emit = self.emit.clone();
        let http = self.http.clone();
        let sessions_dir = self.sessions_dir.clone();
        tokio::spawn(async move {
            let mut guard = state.lock().await;
            let deps = Deps {
                client: &client,
                http: &http,
                emit: &emit,
                cancel,
                sessions_dir: &sessions_dir,
            };
            match work {
                Work::Turn { text, display } => {
                    agent::run_turn(&mut guard, text, display, &settings, &deps).await;
                }
                Work::Compact => {
                    agent::compact(&mut guard, &settings.model, settings.max_tokens, &deps).await;
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    fn settings(
        &self,
        model: String,
        mode: crate::permissions::PermissionMode,
        budget_usd: f64,
    ) -> TurnSettings {
        TurnSettings {
            price: self.config.price_for(&model),
            model,
            mode,
            max_tokens: self.config.max_tokens,
            max_iterations: self.config.max_tool_iterations,
            budget_usd,
        }
    }

    async fn handle(&mut self, cmd: UiCommand) {
        match cmd {
            UiCommand::Send {
                text,
                display,
                model,
                mode,
                budget_usd,
            } => {
                if self.is_busy() {
                    return self.notice("Wait for the current response, or press Stop.");
                }
                let Some(client) = self.client.clone() else {
                    return self.emit.send(UiEvent::Error(
                        "Enter your Anthropic API key to continue.".into(),
                    ));
                };
                let settings = self.settings(model, mode, budget_usd);
                self.spawn_work(client, Work::Turn { text, display }, settings);
            }
            UiCommand::Compact { model } => {
                if self.is_busy() {
                    return self.notice("Wait for the current response, or press Stop.");
                }
                let Some(client) = self.client.clone() else {
                    return self.emit.send(UiEvent::Error(
                        "Enter your Anthropic API key to continue.".into(),
                    ));
                };
                let settings = self.settings(
                    model,
                    crate::permissions::PermissionMode::AskBeforeChanges,
                    0.0,
                );
                self.spawn_work(client, Work::Compact, settings);
            }
            UiCommand::Stop => self.cancel.cancel(),
            UiCommand::NewSession => {
                if self.is_busy() {
                    return self.notice("Stop the current response before starting a new chat.");
                }
                let mut state = self.state.lock().await;
                let workspace = state.file.workspace.clone();
                *state = SessionState::new(workspace, &self.config.default_model());
                self.emit.send(UiEvent::Restored {
                    title: state.file.title.clone(),
                    model: state.file.model.clone(),
                    workspace: state.file.workspace.clone(),
                    items: Vec::new(),
                    usage: Default::default(),
                    cost: 0.0,
                });
            }
            UiCommand::ResumeSession(id) => {
                if self.is_busy() {
                    return self.notice("Stop the current response before switching chats.");
                }
                match session::load(&self.sessions_dir, &id) {
                    Ok(file) => {
                        let git = crate::git::snapshot(&file.workspace);
                        let restored = UiEvent::Restored {
                            title: file.title.clone(),
                            model: file.model.clone(),
                            workspace: file.workspace.clone(),
                            items: file.items.clone(),
                            usage: file.usage,
                            cost: file.cost_usd,
                        };
                        *self.state.lock().await = SessionState {
                            file,
                            allowed: Default::default(),
                            git,
                        };
                        self.emit.send(restored);
                    }
                    Err(e) => self.emit.send(UiEvent::Error(e)),
                }
            }
            UiCommand::ListSessions => {
                let list = session::list(&self.sessions_dir);
                self.emit.send(UiEvent::Sessions(list));
            }
            UiCommand::SetWorkspace(path) => {
                if self.is_busy() {
                    return self.notice("Stop the current response before changing folders.");
                }
                let mut state = self.state.lock().await;
                let git = crate::git::snapshot(&path);
                state.file.workspace = path.clone();
                state.git = git.clone();
                self.emit.send(UiEvent::Workspace { path, git });
            }
            UiCommand::SaveKey { key, model } => {
                if !secrets::looks_like_key(&key) {
                    return self.emit.send(UiEvent::KeySaved(Err(
                        "That does not look like an Anthropic API key (Anthropic keys are long strings copied from the Console)."
                            .into(),
                    )));
                }
                let candidate = ApiClient::new(self.http.clone(), &self.config.api_base, &key);
                match candidate.validate(&model).await {
                    Ok(()) => match secrets::save_key(&key) {
                        Ok(()) => {
                            self.client = Some(Arc::new(candidate));
                            self.emit.send(UiEvent::KeySaved(Ok(secrets::mask(&key))));
                        }
                        Err(e) => self.emit.send(UiEvent::KeySaved(Err(e))),
                    },
                    Err(e) => self.emit.send(UiEvent::KeySaved(Err(e.user_message()))),
                }
            }
            UiCommand::RemoveKey => match secrets::delete_key() {
                Ok(()) => {
                    self.client = None;
                    self.emit.send(UiEvent::KeyRemoved);
                }
                Err(e) => self.emit.send(UiEvent::Error(e)),
            },
            UiCommand::RefreshBalance => {
                let result = match &self.client {
                    Some(client) => client.admin_month_spend_usd().await,
                    None => Err(ApiError::Network("no key".into()).user_message()),
                };
                self.emit.send(UiEvent::Balance(result));
            }
            UiCommand::CheckUpdate { repo } => {
                let http = self.http.clone();
                let emit = self.emit.clone();
                tokio::spawn(async move {
                    let result = update::check_latest(&http, &repo, CURRENT_VERSION).await;
                    emit.send(UiEvent::UpdateCheck(result));
                });
            }
            UiCommand::DownloadUpdate(info) => {
                let http = self.http.clone();
                let emit = self.emit.clone();
                tokio::spawn(async move {
                    let cancel = CancellationToken::new();
                    let progress_emit = emit.clone();
                    let mut progress = move |f: f32| progress_emit.send(UiEvent::UpdateProgress(f));
                    match update::download_verified(&http, &info, &cancel, &mut progress).await {
                        Ok(path) => emit.send(UiEvent::UpdateReady(path)),
                        Err(e) => emit.send(UiEvent::UpdateFailed(e)),
                    }
                });
            }
        }
    }
}
