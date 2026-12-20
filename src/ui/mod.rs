//! The eframe window: top bar, transcript, approval cards, input bar, todo panel, and dialogs.
//! The UI never blocks: it drains `UiEvent`s once per frame and sends `UiCommand`s.

mod anim;
mod theme;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, FontId, Frame, Margin, RichText, Stroke};
use tokio::sync::mpsc::UnboundedSender;

use crate::api::Usage;
use crate::claude_md;
use crate::commands::{self, SlashCommand, HELP_TEXT, SUGGESTIONS};
use crate::config::{AppConfig, Settings};
use crate::cost::format_usd;
use crate::events::{ApprovalRequest, Reply, UiCommand, UiEvent};
use crate::git::GitInfo;
use crate::permissions::PermissionMode;
use crate::session::{SessionMeta, StoredItem};
use crate::tools::{fs as tool_fs, Todo};
use crate::update::{self, UpdateInfo, CURRENT_VERSION};

use theme::{blend, card_shadow, with_alpha, Palette};

/// Starter prompts shown on the empty screen. Clicking one fills the input.
const STARTERS: [&str; 4] = [
    "Explain how this project is structured",
    "Find and fix the TODOs in this folder",
    "Write tests for the code I just changed",
    "/init",
];

/// Width of the slide-in drawer, in points.
const DRAWER_WIDTH: f32 = 340.0;

/// What the drawer shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawer {
    Settings,
    Chats,
}

pub struct App {
    rx: Receiver<UiEvent>,
    cmd: UnboundedSender<UiCommand>,
    config: AppConfig,
    settings: Settings,
    settings_path: PathBuf,
    repo: String,

    has_key: bool,
    key_input: String,
    key_error: Option<String>,
    key_checking: bool,

    items: Vec<StoredItem>,
    /// Maps a tool call id to its row in `items`, so results update the right row.
    tool_rows: HashMap<String, usize>,
    streaming: String,
    status: Option<String>,
    approvals: Vec<ApprovalRequest>,
    todos: Vec<Todo>,
    busy: bool,
    usage: Usage,
    cost: f64,
    session_title: String,

    input: String,
    workspace: PathBuf,
    git: Option<GitInfo>,
    sessions: Vec<SessionMeta>,
    /// Which content the right-hand drawer shows. Kept while the drawer slides closed.
    drawer: Drawer,
    drawer_open: bool,
    balance: Option<String>,
    update_offer: Option<UpdateInfo>,
    update_progress: Option<f32>,
    update_note: Option<String>,

    // Motion state.
    /// The OS "Show animations" setting, read once at startup.
    os_motion: bool,
    theme_light: Option<bool>,
    /// Time each streamed character was revealed. Its length is the number of revealed chars.
    reveal_times: Vec<f64>,
    reveal_budget: f32,
    last_frame: f64,
    /// Time each transcript item appeared, for its fade-in.
    item_births: Vec<f64>,
    last_input_len: usize,
    /// The last typed character and when it was typed, for the pop above the caret.
    pop: Option<(f64, char)>,
    /// Time of the last keystroke, for the input border glow.
    input_kick: f64,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rx: Receiver<UiEvent>,
        cmd: UnboundedSender<UiCommand>,
        config: AppConfig,
        settings: Settings,
        settings_path: PathBuf,
        has_key: bool,
        workspace: PathBuf,
        repo: String,
    ) -> App {
        let _ = cmd.send(UiCommand::CheckUpdate { repo: repo.clone() });
        App {
            rx,
            cmd,
            config,
            settings,
            settings_path,
            repo,
            has_key,
            key_input: String::new(),
            key_error: None,
            key_checking: false,
            items: Vec::new(),
            tool_rows: HashMap::new(),
            streaming: String::new(),
            status: None,
            approvals: Vec::new(),
            todos: Vec::new(),
            busy: false,
            usage: Usage::default(),
            cost: 0.0,
            session_title: "New chat".into(),
            input: String::new(),
            workspace,
            git: None,
            sessions: Vec::new(),
            drawer: Drawer::Settings,
            drawer_open: false,
            balance: None,
            update_offer: None,
            update_progress: None,
            update_note: None,
            os_motion: anim::windows_animations_enabled(),
            theme_light: None,
            reveal_times: Vec::new(),
            reveal_budget: 0.0,
            last_frame: 0.0,
            item_births: Vec::new(),
            last_input_len: 0,
            pop: None,
            input_kick: f64::NEG_INFINITY,
        }
    }

    fn open_drawer(&mut self, kind: Drawer) {
        self.drawer = kind;
        self.drawer_open = true;
    }

    fn send(&self, command: UiCommand) {
        let _ = self.cmd.send(command);
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.settings_path) {
            self.items.push(StoredItem::Notice {
                text: format!("Could not save settings: {e}"),
            });
        }
    }

    fn notice(&mut self, text: impl Into<String>) {
        self.items.push(StoredItem::Notice { text: text.into() });
    }

    /// Whether animations should run. The app setting wins; "Follow Windows" uses the OS setting.
    fn motion(&self) -> bool {
        match self.settings.reduce_motion {
            Some(reduced) => !reduced,
            None => self.os_motion,
        }
    }

    /// Moves the typewriter reveal forward. Returns true while streamed text is still hidden.
    fn advance_typing(&mut self, now: f64, motion: bool) -> bool {
        let total = self.streaming.chars().count();
        self.reveal_times.truncate(total);
        let dt = (now - self.last_frame).clamp(0.0, 0.1) as f32;
        self.last_frame = now;
        let pending = total - self.reveal_times.len();
        if pending == 0 {
            self.reveal_budget = 0.0;
            return false;
        }
        let reveal = if motion {
            // Speed up when the backlog grows, so the reveal keeps up with the stream.
            let boost = 1.0 + pending as f32 / 80.0;
            self.reveal_budget += self.settings.typing_chars_per_second.max(10.0) * boost * dt;
            let whole = (self.reveal_budget as usize).min(pending);
            self.reveal_budget -= whole as f32;
            whole
        } else {
            pending
        };
        self.reveal_times.extend(std::iter::repeat_n(now, reveal));
        self.reveal_times.len() < total
    }

    /// Applies one backend event to the view state.
    fn apply(&mut self, event: UiEvent) {
        match event {
            UiEvent::TurnStarted => {
                self.busy = true;
                self.streaming.clear();
                self.reveal_times.clear();
                self.reveal_budget = 0.0;
                self.status = None;
            }
            UiEvent::Text(t) => self.streaming.push_str(&t),
            UiEvent::TextDone => {
                let text = std::mem::take(&mut self.streaming);
                self.reveal_times.clear();
                if !text.trim().is_empty() {
                    self.items.push(StoredItem::Assistant { text });
                }
            }
            UiEvent::ToolStarted { id, name, summary } => {
                self.items.push(StoredItem::Tool {
                    name,
                    summary,
                    ok: true,
                    output: String::new(),
                    diff: None,
                });
                self.tool_rows.insert(id, self.items.len() - 1);
            }
            UiEvent::ToolProgress { id, line } => {
                if let Some(&idx) = self.tool_rows.get(&id) {
                    if let Some(StoredItem::Tool { output, .. }) = self.items.get_mut(idx) {
                        output.push_str(&line);
                        output.push('\n');
                    }
                }
            }
            UiEvent::ToolFinished {
                id,
                ok,
                summary,
                output,
                diff,
            } => {
                if let Some(&idx) = self.tool_rows.get(&id) {
                    if let Some(StoredItem::Tool {
                        ok: row_ok,
                        summary: row_summary,
                        output: row_output,
                        diff: row_diff,
                        ..
                    }) = self.items.get_mut(idx)
                    {
                        *row_ok = ok;
                        *row_summary = summary;
                        *row_output = output;
                        *row_diff = diff;
                    }
                }
            }
            UiEvent::Approval(request) => self.approvals.push(request),
            UiEvent::Todos(todos) => self.todos = todos,
            UiEvent::Usage {
                session_usage,
                session_cost,
            } => {
                self.usage = session_usage;
                self.cost = session_cost;
            }
            UiEvent::Status(s) => self.status = Some(s),
            UiEvent::Notice(s) => self.notice(s),
            UiEvent::Error(s) => self.notice(format!("⚠ {s}")),
            UiEvent::TurnEnded { stopped } => {
                self.busy = false;
                self.status = None;
                self.approvals.clear();
                if stopped {
                    self.notice("Stopped.");
                }
            }
            UiEvent::Restored {
                title,
                model,
                workspace,
                items,
                usage,
                cost,
                ..
            } => {
                self.session_title = title;
                if self.config.models.iter().any(|m| m.id == model) {
                    self.settings.model = model;
                }
                self.workspace = workspace;
                self.items = items;
                self.item_births.clear();
                self.tool_rows.clear();
                self.streaming.clear();
                self.reveal_times.clear();
                self.todos.clear();
                self.approvals.clear();
                self.usage = usage;
                self.cost = cost;
                self.busy = false;
            }
            UiEvent::Sessions(list) => self.sessions = list,
            UiEvent::Workspace { path, git } => {
                self.notice(format!("Working folder: {}", path.display()));
                self.workspace = path.clone();
                self.git = git;
                self.settings.last_workspace = Some(path);
                self.save_settings();
            }
            UiEvent::Compacted => {}
            UiEvent::KeySaved(result) => {
                self.key_checking = false;
                match result {
                    Ok(masked) => {
                        self.has_key = true;
                        self.key_input.clear();
                        self.key_error = None;
                        self.notice(format!("API key saved ({masked})."));
                    }
                    Err(e) => self.key_error = Some(e),
                }
            }
            UiEvent::KeyRemoved => {
                self.has_key = false;
                self.notice("API key removed from this computer.");
            }
            UiEvent::Balance(result) => {
                self.balance = Some(match result {
                    Ok(v) => format!("Month-to-date spend (Admin API): {}", format_usd(v)),
                    Err(e) => format!("Balance not available: {e}"),
                });
            }
            UiEvent::UpdateCheck(result) => match result {
                Ok(Some(info)) => {
                    if self.settings.skipped_version.as_deref() != Some(info.version.as_str()) {
                        self.update_offer = Some(info);
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!("Update check failed: {e}"),
            },
            UiEvent::UpdateProgress(f) => self.update_progress = Some(f),
            UiEvent::UpdateReady(path) => {
                self.update_progress = None;
                match std::env::current_exe()
                    .map_err(|e| e.to_string())
                    .and_then(|target| update::start_replace_helper(&path, &target))
                {
                    Ok(()) => std::process::exit(0),
                    Err(e) => self.update_note = Some(e),
                }
            }
            UiEvent::UpdateFailed(e) => {
                self.update_progress = None;
                self.update_note = Some(e);
            }
        }
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.busy {
            return;
        }
        self.input.clear();
        if let Some(command) = commands::parse(&text) {
            self.run_slash(command);
            return;
        }
        self.send(UiCommand::Send {
            text,
            display: None,
            model: self.settings.model.clone(),
            mode: self.settings.mode,
            budget_usd: self.settings.budget_limit_usd,
        });
    }

    fn run_slash(&mut self, command: SlashCommand) {
        match command {
            SlashCommand::Model(None) => {
                let list: Vec<String> = self
                    .config
                    .models
                    .iter()
                    .map(|m| format!("{} ({})", m.label, m.id))
                    .collect();
                self.notice(format!(
                    "Models: {}. Use /model <id or label>.",
                    list.join(", ")
                ));
            }
            SlashCommand::Model(Some(arg)) => {
                let needle = arg.to_lowercase();
                let found = self
                    .config
                    .models
                    .iter()
                    .find(|m| m.id.to_lowercase() == needle || m.label.to_lowercase() == needle)
                    .map(|m| m.id.clone());
                match found {
                    Some(id) => {
                        self.settings.model = id;
                        self.save_settings();
                    }
                    None => self.notice(format!("No model called '{arg}'.")),
                }
            }
            SlashCommand::Permissions(None) => {
                let modes: Vec<String> = PermissionMode::ALL
                    .iter()
                    .map(|m| format!("{} ({})", m.label(), m.description()))
                    .collect();
                self.notice(format!("Permission modes: {}", modes.join("; ")));
            }
            SlashCommand::Permissions(Some(arg)) => match PermissionMode::from_arg(&arg) {
                Some(mode) => {
                    self.settings.mode = mode;
                    self.save_settings();
                    self.notice(format!("Permission mode: {}", mode.label()));
                }
                None => self.notice(format!("Unknown permission mode '{arg}'.")),
            },
            SlashCommand::Clear => self.send(UiCommand::NewSession),
            SlashCommand::Cost => {
                let text = format!(
                    "Session cost: {} ({} input, {} output, {} cache-write, {} cache-read tokens). {}",
                    format_usd(self.cost),
                    self.usage.input_tokens,
                    self.usage.output_tokens,
                    self.usage.cache_creation_input_tokens,
                    self.usage.cache_read_input_tokens,
                    "Prices come from config.yaml and are estimates."
                );
                self.notice(text);
            }
            SlashCommand::Compact => {
                if self.busy {
                    self.notice("Wait for the current response first.");
                } else {
                    self.send(UiCommand::Compact {
                        model: self.settings.model.clone(),
                    });
                }
            }
            SlashCommand::Resume(None) => {
                self.send(UiCommand::ListSessions);
                self.open_drawer(Drawer::Chats);
            }
            SlashCommand::Resume(Some(id)) => self.send(UiCommand::ResumeSession(id)),
            SlashCommand::Init => {
                self.send(UiCommand::Send {
                    text: claude_md::init_prompt(),
                    display: Some("/init".into()),
                    model: self.settings.model.clone(),
                    mode: self.settings.mode,
                    budget_usd: self.settings.budget_limit_usd,
                });
            }
            SlashCommand::Cd(path) => match tool_fs::resolve_folder(&self.workspace, &path) {
                Ok(target) => self.send(UiCommand::SetWorkspace(target)),
                Err(e) => self.notice(e),
            },
            SlashCommand::Help => self.notice(HELP_TEXT),
            SlashCommand::Unknown(name) => {
                self.notice(format!("Unknown command /{name}. Type /help."))
            }
        }
    }

    fn answer_approval(&mut self, index: usize, reply: Reply) {
        if index < self.approvals.len() {
            let request = self.approvals.remove(index);
            let _ = request.respond.send(reply);
        }
    }
}

fn mode_color(mode: PermissionMode, p: &Palette) -> Color32 {
    match mode {
        PermissionMode::FullAuto => p.danger,
        PermissionMode::PlanOnly => p.info,
        PermissionMode::AcceptEdits => p.success,
        PermissionMode::AskBeforeChanges => p.weak,
    }
}

fn show_diff(ui: &mut egui::Ui, p: &Palette, diff: &str) {
    Frame::NONE
        .fill(p.panel)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            for line in diff.lines() {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    p.success
                } else if line.starts_with('-') && !line.starts_with("---") {
                    p.danger
                } else {
                    p.weak
                };
                ui.label(RichText::new(line).monospace().color(color));
            }
        });
}

/// Renders a finished assistant message. Fenced code blocks get their own panel.
fn render_message(ui: &mut egui::Ui, p: &Palette, text: &str) {
    for (n, part) in text.split("```").enumerate() {
        if n % 2 == 0 {
            let prose = part.trim_matches('\n');
            if !prose.trim().is_empty() {
                ui.label(RichText::new(prose).color(p.text));
            }
        } else {
            let code = part
                .split_once('\n')
                .map(|(_, body)| body)
                .unwrap_or(part)
                .trim_end();
            Frame::NONE
                .fill(p.raised)
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.label(RichText::new(code).monospace().color(p.text));
                });
        }
    }
}

/// Renders one transcript item. `born` is when it appeared; with `motion` on, a fresh user
/// message or notice types in character by character.
fn render_item(
    ui: &mut egui::Ui,
    p: &Palette,
    item: &StoredItem,
    index: usize,
    born: f64,
    now: f64,
    motion: bool,
) {
    match item {
        StoredItem::User { text } => {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                Frame::NONE
                    .fill(p.user_bubble)
                    .corner_radius(18)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        let font = FontId::proportional(15.0);
                        if motion {
                            anim::entrance_text(ui, text, born, now, &font, p.text);
                        } else {
                            ui.label(RichText::new(text).font(font).color(p.text));
                        }
                    });
            });
        }
        StoredItem::Assistant { text } => {
            ui.label(RichText::new("Claude").small().strong().color(p.accent));
            render_message(ui, p, text);
        }
        StoredItem::Tool {
            name,
            summary,
            ok,
            output,
            diff,
        } => {
            let (icon, color) = if *ok {
                ("●", p.text)
            } else {
                ("✖", p.danger)
            };
            Frame::NONE
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    egui::CollapsingHeader::new(
                        RichText::new(format!("{icon} {summary}")).color(color),
                    )
                    .id_salt(("tool", index))
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(RichText::new(name).small().color(p.weak));
                        if let Some(diff) = diff {
                            show_diff(ui, p, diff);
                        }
                        if !output.is_empty() {
                            Frame::NONE
                                .fill(p.panel)
                                .corner_radius(6)
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(output).monospace().color(p.weak));
                                });
                        }
                    });
                });
        }
        StoredItem::Notice { text } => {
            let color = if text.starts_with('⚠') {
                p.danger
            } else {
                p.weak
            };
            ui.vertical_centered(|ui| {
                Frame::NONE
                    .fill(p.raised)
                    .corner_radius(14)
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        let font = FontId::proportional(12.0);
                        if motion {
                            anim::entrance_text(ui, text, born, now, &font, color);
                        } else {
                            ui.label(RichText::new(text).font(font).color(color));
                        }
                    });
            });
        }
    }
}

/// A small pulsing dot that shows the assistant is working.
fn pulse_dot(ui: &mut egui::Ui, color: Color32, now: f64) {
    let pulse = anim::pulse(now, 5.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(
        rect.center(),
        3.0 + 2.0 * pulse,
        with_alpha(color, 0.45 + 0.55 * pulse),
    );
}

/// The solid accent button used for the main action in each area.
fn primary_button(label: &str, fill: Color32) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
        .fill(fill)
        .corner_radius(10)
        .min_size(egui::vec2(72.0, 34.0))
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.rx.try_recv() {
            self.apply(event);
        }
        if self.theme_light != Some(self.settings.light_theme) {
            theme::apply(ctx, self.settings.light_theme);
            self.theme_light = Some(self.settings.light_theme);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(self.settings.light_theme);
        let now = ctx.input(|i| i.time);
        let motion = self.motion();
        let typing_left = self.advance_typing(now, motion);
        while self.item_births.len() < self.items.len() {
            self.item_births.push(now);
        }
        self.item_births.truncate(self.items.len());

        // Top bar: model, permission mode, folder, and buttons.
        egui::Panel::top("top_bar")
            .frame(
                Frame::NONE
                    .fill(p.surface)
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(p.accent).size(16.0));
                    ui.label(RichText::new("Claude Agent").strong().color(p.text));
                    ui.add_space(10.0);

                    let current = self.settings.model.clone();
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("model")
                        .selected_text(self.config.label_for(&current))
                        .show_ui(ui, |ui| {
                            for m in &self.config.models {
                                if ui.selectable_label(m.id == current, &m.label).clicked() {
                                    chosen = Some(m.id.clone());
                                }
                            }
                        });
                    if let Some(id) = chosen {
                        self.settings.model = id;
                        self.save_settings();
                    }

                    let mut mode = self.settings.mode;
                    egui::ComboBox::from_id_salt("mode")
                        .selected_text(
                            RichText::new(mode.label())
                                .color(mode_color(mode, &p))
                                .strong(),
                        )
                        .show_ui(ui, |ui| {
                            for m in PermissionMode::ALL {
                                ui.selectable_value(&mut mode, m, m.label())
                                    .on_hover_text(m.description());
                            }
                        });
                    if mode != self.settings.mode {
                        self.settings.mode = mode;
                        self.save_settings();
                    }

                    ui.add_space(10.0);
                    ui.label(RichText::new(self.workspace.display().to_string()).color(p.weak));
                    if let Some(git) = &self.git {
                        Frame::NONE
                            .fill(p.raised)
                            .corner_radius(10)
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!("⎇ {}", git.branch))
                                        .small()
                                        .color(p.info),
                                );
                            });
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Settings").clicked() {
                            self.open_drawer(Drawer::Settings);
                        }
                        if ui.button("Chats").clicked() {
                            self.send(UiCommand::ListSessions);
                            self.open_drawer(Drawer::Chats);
                        }
                        if anim::press_button(ui, "New chat", p.accent, !self.busy, motion)
                            .clicked()
                        {
                            self.send(UiCommand::NewSession);
                        }
                        ui.label(RichText::new(&self.session_title).small().color(p.weak));
                    });
                });
            });

        // Bottom: status line, suggestions, and the floating input card.
        egui::Panel::bottom("input_bar")
            .frame(Frame::NONE.fill(p.surface).inner_margin(Margin::symmetric(16, 10)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.busy && motion {
                        pulse_dot(ui, p.accent, now);
                    }
                    if let Some(status) = &self.status {
                        ui.label(RichText::new(status).color(p.weak));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} tokens · {}",
                                self.usage.input_tokens + self.usage.output_tokens,
                                format_usd(self.cost)
                            ))
                            .small()
                            .color(p.weak),
                        );
                    });
                });
                if self.input.starts_with('/') {
                    ui.horizontal_wrapped(|ui| {
                        for (name, help) in SUGGESTIONS.iter() {
                            if ui.small_button(*name).on_hover_text(*help).clicked() {
                                self.input = format!("{name} ");
                            }
                        }
                    });
                }

                // The border flashes accent on each keystroke and settles back.
                let glow = if motion {
                    1.0 - anim::progress(now, self.input_kick, 0.35)
                } else {
                    0.0
                };
                let border = blend(p.border, p.accent, glow);
                Frame::NONE
                    .fill(p.raised)
                    .corner_radius(18)
                    .stroke(Stroke::new(1.0 + glow, border))
                    .shadow(card_shadow(self.settings.light_theme, 0.6))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // Enter sends; Shift+Enter inserts a newline. Consume Enter before the editor sees it.
                            let enter_sends = ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                            });
                            let editable = !self.busy && self.has_key;
                            let width = (ui.available_width() - 100.0).max(120.0);
                            let out = ui
                                .add_enabled_ui(editable, |ui| {
                                    egui::TextEdit::multiline(&mut self.input)
                                        .frame(Frame::NONE)
                                        .hint_text(
                                            "Message Claude… (Enter to send, Shift+Enter for a new line)",
                                        )
                                        .desired_rows(2)
                                        .desired_width(width)
                                        .show(ui)
                                })
                                .inner;

                            // A character typed this frame pops up above the caret.
                            let len = self.input.chars().count();
                            if len != self.last_input_len {
                                if len > self.last_input_len {
                                    if let Some(c) = self.input.chars().last() {
                                        self.pop = Some((now, c));
                                    }
                                    self.input_kick = now;
                                }
                                self.last_input_len = len;
                            }
                            if let (true, Some((t0, ch)), Some(cursor)) =
                                (motion, self.pop, out.cursor_range)
                            {
                                let t = anim::progress(now, t0, anim::ENTER_SECS);
                                if t < 1.0 {
                                    let caret = out
                                        .galley
                                        .pos_from_cursor(cursor.primary)
                                        .translate(out.galley_pos.to_vec2());
                                    let lift =
                                        6.0 + 16.0 * anim::back_out_with(t, anim::ENTER_OVERSHOOT);
                                    let _ = ctx.debug_painter().text(
                                        egui::pos2(caret.center().x, caret.top() - lift),
                                        Align2::CENTER_BOTTOM,
                                        ch.to_string(),
                                        FontId::proportional(18.0),
                                        with_alpha(p.accent, 1.0 - t),
                                    );
                                }
                            }

                            if self.busy {
                                let stop = egui::Button::new(
                                    RichText::new("Stop").color(Color32::WHITE).strong(),
                                )
                                .fill(p.danger)
                                .corner_radius(10)
                                .min_size(egui::vec2(72.0, 34.0));
                                if ui.add(stop).clicked() {
                                    self.send(UiCommand::Stop);
                                }
                            } else {
                                let clicked = anim::press_button(
                                    ui,
                                    "Send",
                                    p.accent,
                                    self.has_key,
                                    motion,
                                )
                                .clicked();
                                if (clicked || enter_sends) && self.has_key {
                                    self.submit();
                                }
                            }
                        });
                    });
            });

        // Right: task list with progress. It slides in when there are todos.
        let mut tasks_expanded = !self.todos.is_empty();
        egui::Panel::right("tasks")
            .resizable(false)
            .exact_size(260.0)
            .frame(Frame::NONE.fill(p.surface).inner_margin(Margin::same(16)))
            .show_collapsible(ui, &mut tasks_expanded, |ui| {
                let total = self.todos.len();
                let done = self
                    .todos
                    .iter()
                    .filter(|t| t.status == "completed")
                    .count();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Tasks").strong().size(16.0).color(p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{done}/{total}"))
                                .small()
                                .color(p.weak),
                        );
                    });
                });
                ui.add(egui::ProgressBar::new(done as f32 / total as f32).fill(p.success));
                ui.add_space(8.0);
                for todo in &self.todos {
                    let (mark, color) = match todo.status.as_str() {
                        "completed" => ("✔", p.success),
                        "in_progress" => ("●", p.accent),
                        _ => ("○", p.weak),
                    };
                    let text = if todo.status == "in_progress" {
                        todo.active_form
                            .clone()
                            .unwrap_or_else(|| todo.content.clone())
                    } else {
                        todo.content.clone()
                    };
                    let mut rich = RichText::new(text);
                    match todo.status.as_str() {
                        "completed" => rich = rich.color(p.weak).strikethrough(),
                        "in_progress" => rich = rich.strong().color(p.text),
                        _ => rich = rich.color(p.text),
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(mark).color(color));
                        ui.label(rich);
                    });
                    ui.add_space(4.0);
                }
            });

        // Centre: transcript and approval cards.
        egui::CentralPanel::default().show(ui, |ui| {
            let mut answer: Option<(usize, Reply)> = None;
            let mut picked: Option<&str> = None;
            let empty = self.items.is_empty()
                && self.streaming.is_empty()
                && self.approvals.is_empty()
                && !self.busy;

            if empty {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.26);
                    ui.label(
                        RichText::new("What should we build today?")
                            .size(28.0)
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Working in {}", self.workspace.display()))
                            .color(p.weak),
                    );
                    ui.add_space(22.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        for text in STARTERS {
                            let chip = egui::Button::new(RichText::new(text).color(p.text))
                                .fill(p.raised)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(14)
                                .min_size(egui::vec2(0.0, 30.0));
                            if ui.add(chip).clicked() {
                                picked = Some(text);
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("Enter sends · Shift+Enter for a new line · type / for commands")
                            .small()
                            .color(p.weak),
                    );
                });
            } else {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.set_max_width(760.0);
                            ui.add_space(12.0);
                            for (i, item) in self.items.iter().enumerate() {
                                let born = self
                                    .item_births
                                    .get(i)
                                    .copied()
                                    .unwrap_or(f64::NEG_INFINITY);
                                let t = if motion {
                                    anim::progress(now, born, 0.22)
                                } else {
                                    1.0
                                };
                                let e = anim::ease_out_cubic(t);
                                if e < 1.0 {
                                    ui.add_space((1.0 - e) * 10.0);
                                }
                                ui.scope(|ui| {
                                    if e < 1.0 {
                                        ui.multiply_opacity(e);
                                    }
                                    render_item(ui, &p, item, i, born, now, motion);
                                });
                                ui.add_space(12.0);
                            }

                            if !self.streaming.is_empty() || self.busy {
                                if !self.streaming.is_empty() {
                                    ui.label(
                                        RichText::new("Claude").small().strong().color(p.accent),
                                    );
                                }
                                let shown: String = self
                                    .streaming
                                    .chars()
                                    .take(self.reveal_times.len())
                                    .collect();
                                let caret = self.busy.then(|| {
                                    let alpha = if motion {
                                        0.35 + 0.65 * anim::pulse(now, 6.0)
                                    } else {
                                        1.0
                                    };
                                    with_alpha(p.accent, alpha)
                                });
                                anim::typewriter(
                                    ui,
                                    &shown,
                                    &self.reveal_times,
                                    now,
                                    &FontId::proportional(15.0),
                                    p.text,
                                    caret,
                                );
                            }

                            for (i, req) in self.approvals.iter().enumerate() {
                                let border = if req.destructive { p.danger } else { p.accent };
                                Frame::NONE
                                    .fill(p.surface)
                                    .stroke(Stroke::new(1.5, border))
                                    .corner_radius(14)
                                    .shadow(card_shadow(self.settings.light_theme, 0.5))
                                    .inner_margin(Margin::same(16))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(&req.title).strong().color(p.text));
                                        if req.destructive {
                                            ui.colored_label(
                                                p.danger,
                                                "⚠ Destructive git command. Always asks, even in Full auto.",
                                            );
                                        }
                                        if let Some(detail) = &req.detail {
                                            ui.label(RichText::new(detail).monospace().color(p.weak));
                                        }
                                        if let Some(diff) = &req.diff {
                                            egui::ScrollArea::vertical()
                                                .max_height(260.0)
                                                .show(ui, |ui| {
                                                    show_diff(ui, &p, diff);
                                                });
                                        }
                                        ui.horizontal(|ui| {
                                            if ui.add(primary_button(&req.approve_label, p.accent)).clicked() {
                                                answer = Some((i, Reply::Approve));
                                            }
                                            if let Some(label) = &req.session_label {
                                                if ui.button(label).clicked() {
                                                    answer = Some((i, Reply::ApproveForSession));
                                                }
                                            }
                                            let deny = egui::Button::new(
                                                RichText::new(&req.deny_label).color(p.danger),
                                            )
                                            .stroke(Stroke::new(1.0, p.danger));
                                            if ui.add(deny).clicked() {
                                                answer = Some((i, Reply::Deny));
                                            }
                                        });
                                    });
                                ui.add_space(8.0);
                            }
                        });
                    });
            }
            if let Some((i, reply)) = answer {
                self.answer_approval(i, reply);
            }
            if let Some(text) = picked {
                self.input = format!("{text} ");
            }
        });

        // Dialogs.
        if !self.has_key {
            egui::Window::new("Enter your Anthropic API key to continue.")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.label(
                        RichText::new("The key is stored in the Windows Credential Manager. Only its last 4 characters are shown later.")
                            .color(p.weak),
                    );
                    ui.add_space(6.0);
                    let edit = egui::TextEdit::singleline(&mut self.key_input)
                        .password(true)
                        .hint_text("Paste your key")
                        .desired_width(360.0);
                    ui.add_enabled(!self.key_checking, edit);
                    if let Some(err) = &self.key_error {
                        ui.colored_label(p.danger, err);
                    }
                    ui.horizontal(|ui| {
                        let can_save = !self.key_checking && !self.key_input.trim().is_empty();
                        if ui
                            .add_enabled(can_save, primary_button("Save key", p.accent))
                            .clicked()
                        {
                            self.key_checking = true;
                            self.key_error = None;
                            let key = self.key_input.trim().to_string();
                            self.send(UiCommand::SaveKey {
                                key,
                                model: self.settings.model.clone(),
                            });
                        }
                        if self.key_checking {
                            ui.label(RichText::new("Checking the key…").color(p.weak));
                        }
                    });
                });
        }

        if self.drawer_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.drawer_open = false;
        }
        // Settings and Chats share one drawer that slides in from the right edge.
        let drawer_t = if motion {
            anim::ease_out_cubic(ctx.animate_bool_with_time(
                ui.scope_id().with("drawer_slide"),
                self.drawer_open,
                0.25,
            ))
        } else {
            f32::from(u8::from(self.drawer_open))
        };
        if drawer_t > 0.0 {
            let screen = ctx.content_rect();
            let left = screen.right() - DRAWER_WIDTH * drawer_t;
            let kind = self.drawer;
            let mut close = false;
            let mut chosen: Option<String> = None;
            egui::Area::new(ui.scope_id().with("drawer"))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(left, screen.top()))
                .show(&ctx, |ui| {
                    Frame::NONE
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(16)
                        .shadow(card_shadow(self.settings.light_theme, 1.0))
                        .inner_margin(Margin::same(18))
                        .show(ui, |ui| {
                            ui.set_width(DRAWER_WIDTH - 36.0);
                            ui.set_min_height(screen.height() - 36.0);
                            ui.horizontal(|ui| {
                                let title = match kind {
                                    Drawer::Settings => "Settings",
                                    Drawer::Chats => "Chats",
                                };
                                ui.label(RichText::new(title).strong().size(18.0).color(p.text));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("✕")
                                            .on_hover_text("Close (Esc)")
                                            .clicked()
                                        {
                                            close = true;
                                        }
                                    },
                                );
                            });
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show(ui, |ui| match kind {
                                    Drawer::Settings => {
                                        if ui
                                            .checkbox(&mut self.settings.light_theme, "Light theme")
                                            .changed()
                                        {
                                            self.save_settings();
                                        }
                                        ui.horizontal(|ui| {
                                            ui.label("Typing speed:");
                                            if ui
                                                .add(
                                                    egui::Slider::new(
                                                        &mut self.settings.typing_chars_per_second,
                                                        20.0..=400.0,
                                                    )
                                                    .suffix(" chars/s"),
                                                )
                                                .changed()
                                            {
                                                self.save_settings();
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            ui.label("Motion:");
                                            let mut changed = false;
                                            for (value, label) in [
                                                (None, "Follow Windows"),
                                                (Some(false), "Full"),
                                                (Some(true), "Reduced"),
                                            ] {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.settings.reduce_motion,
                                                        value,
                                                        label,
                                                    )
                                                    .clicked()
                                                {
                                                    changed = true;
                                                }
                                            }
                                            if changed {
                                                self.save_settings();
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            ui.label("Session budget (USD, 0 = off):");
                                            if ui
                                                .add(
                                                    egui::DragValue::new(
                                                        &mut self.settings.budget_limit_usd,
                                                    )
                                                    .speed(0.5)
                                                    .range(0.0..=10_000.0),
                                                )
                                                .changed()
                                            {
                                                self.save_settings();
                                            }
                                        });
                                        let mut has_manual =
                                            self.settings.manual_balance_usd.is_some();
                                        ui.horizontal(|ui| {
                                            if ui
                                                .checkbox(
                                                    &mut has_manual,
                                                    "Manual balance (estimate):",
                                                )
                                                .changed()
                                            {
                                                self.settings.manual_balance_usd =
                                                    if has_manual { Some(0.0) } else { None };
                                                self.save_settings();
                                            }
                                            if let Some(v) =
                                                self.settings.manual_balance_usd.as_mut()
                                            {
                                                if ui
                                                    .add(
                                                        egui::DragValue::new(v)
                                                            .speed(0.5)
                                                            .prefix("$"),
                                                    )
                                                    .changed()
                                                {
                                                    self.save_settings();
                                                }
                                            }
                                        });
                                        if let Some(balance) = &self.balance {
                                            ui.label(RichText::new(balance).color(p.weak));
                                        }
                                        ui.horizontal(|ui| {
                                            if ui.button("Refresh balance").clicked() {
                                                self.send(UiCommand::RefreshBalance);
                                            }
                                            if ui.button("Check for updates").clicked() {
                                                self.send(UiCommand::CheckUpdate {
                                                    repo: self.repo.clone(),
                                                });
                                                self.update_note = Some("Checking…".into());
                                            }
                                        });
                                        if let Some(note) = &self.update_note {
                                            ui.label(RichText::new(note).color(p.weak));
                                        }
                                        ui.label(
                                            RichText::new(format!("Version {CURRENT_VERSION}"))
                                                .small()
                                                .color(p.weak),
                                        );
                                        ui.separator();
                                        if ui
                                            .add(egui::Button::new(
                                                RichText::new("Remove API key from this computer")
                                                    .color(p.danger),
                                            ))
                                            .clicked()
                                        {
                                            self.send(UiCommand::RemoveKey);
                                        }
                                    }
                                    Drawer::Chats => {
                                        if self.sessions.is_empty() {
                                            ui.label(
                                                RichText::new("No saved chats yet.").color(p.weak),
                                            );
                                        }
                                        for meta in &self.sessions {
                                            let when = meta
                                                .updated
                                                .with_timezone(&chrono::Local)
                                                .format("%Y-%m-%d %H:%M");
                                            let label =
                                                RichText::new(meta.title.clone()).color(p.text);
                                            let row = egui::Button::new(label)
                                                .min_size(egui::vec2(ui.available_width(), 30.0));
                                            if ui
                                                .add(row)
                                                .on_hover_text(format!("Last updated {when}"))
                                                .clicked()
                                            {
                                                chosen = Some(meta.id.clone());
                                            }
                                        }
                                    }
                                });
                        });
                });
            if let Some(id) = chosen {
                self.send(UiCommand::ResumeSession(id));
                close = true;
            }
            if close {
                self.drawer_open = false;
            }
        }

        if let Some(info) = self.update_offer.clone() {
            egui::Window::new("Update available")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.label(format!(
                        "Version {} is available. You're on {}. Update now?",
                        info.version, CURRENT_VERSION
                    ));
                    ui.horizontal(|ui| {
                        if ui.add(primary_button("Update now", p.accent)).clicked() {
                            self.update_offer = None;
                            self.update_progress = Some(0.0);
                            self.send(UiCommand::DownloadUpdate(info.clone()));
                        }
                        if ui.button("Remind me later").clicked() {
                            self.update_offer = None;
                        }
                        if ui.button("Skip this version").clicked() {
                            self.settings.skipped_version = Some(info.version.clone());
                            self.save_settings();
                            self.update_offer = None;
                        }
                    });
                });
        }

        if let Some(progress) = self.update_progress {
            egui::Window::new("Updating")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, |ui| {
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .fill(p.accent)
                            .show_percentage(),
                    );
                });
        }

        // Keep frames coming only while something is moving.
        if motion {
            let recent_item = self
                .item_births
                .iter()
                .rev()
                .take(3)
                .any(|b| now - b < anim::ITEM_SECS);
            let popping = self.pop.is_some_and(|(t, _)| now - t < anim::ENTER_SECS);
            let kicked = now - self.input_kick < 0.4;
            if typing_left || recent_item || popping || kicked {
                ctx.request_repaint();
            } else if self.busy {
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }
    }
}
