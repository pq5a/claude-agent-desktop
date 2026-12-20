//! Permission modes and the decision table that maps (mode, action) to allow / ask / deny.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PermissionMode {
    /// Read-only tools run automatically; changes and commands ask first.
    #[default]
    AskBeforeChanges,
    /// File reads and edits inside the working folder run automatically.
    AcceptEdits,
    /// Everything runs without asking (destructive git still asks).
    FullAuto,
    /// Read and search only; the agent writes a plan for approval.
    PlanOnly,
}

impl PermissionMode {
    pub const ALL: [PermissionMode; 4] = [
        PermissionMode::AskBeforeChanges,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAuto,
        PermissionMode::PlanOnly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::AskBeforeChanges => "Ask before changes",
            PermissionMode::AcceptEdits => "Accept edits",
            PermissionMode::FullAuto => "Full auto",
            PermissionMode::PlanOnly => "Plan only",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PermissionMode::AskBeforeChanges => {
                "Reads run automatically. Writes, deletes, commands, and web fetches ask first."
            }
            PermissionMode::AcceptEdits => {
                "File reads and edits inside the working folder run automatically. Commands and deletions still ask."
            }
            PermissionMode::FullAuto => {
                "Everything runs without asking. Destructive git commands still ask."
            }
            PermissionMode::PlanOnly => {
                "The agent can read and search, then writes a plan for you to approve before any change."
            }
        }
    }

    /// Parses the names used by `/permissions` (case-insensitive, loose matching).
    pub fn from_arg(arg: &str) -> Option<PermissionMode> {
        let key: String = arg
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        match key.as_str() {
            "ask" | "askbeforechanges" | "default" => Some(PermissionMode::AskBeforeChanges),
            "accept" | "acceptedits" | "edits" => Some(PermissionMode::AcceptEdits),
            "full" | "fullauto" | "auto" => Some(PermissionMode::FullAuto),
            "plan" | "planonly" => Some(PermissionMode::PlanOnly),
            _ => None,
        }
    }
}

/// Categories of tool action, used for permission decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolKind {
    /// Read, LS, Glob, Grep, TodoWrite: never change anything.
    ReadOnly,
    /// Write, Edit, MultiEdit: change file contents inside the workspace.
    FileEdit,
    /// Delete: moves files to `.trash/`.
    Delete,
    /// Bash: runs a shell command.
    Shell,
    /// WebFetch: reaches the internet.
    Web,
    /// ChangeFolder: switches the working folder.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// The user must approve. `session_ok` is false when the approval cannot be remembered.
    Ask,
    /// Refused with a message that is returned to the model.
    Deny(String),
}

/// Decides whether an action runs now, needs approval, or is refused.
///
/// * `destructive`: the action is a destructive git command (always asks, never remembered).
/// * `remembered`: the user chose "Approve this type for this session" for this kind.
pub fn decide(
    mode: PermissionMode,
    kind: ToolKind,
    destructive: bool,
    remembered: bool,
) -> Decision {
    use PermissionMode::*;
    use ToolKind::*;

    if kind == ReadOnly {
        return Decision::Allow;
    }

    if mode == PlanOnly {
        return match kind {
            Web | Folder => Decision::Ask,
            _ => Decision::Deny(
                "Plan-only mode is active: you cannot change files, run commands, or delete anything. \
                 Explore with Read, LS, Glob, and Grep, then reply with your plan as text for the user to approve."
                    .to_string(),
            ),
        };
    }

    if destructive {
        // Destructive git always needs a human, even in Full auto.
        return Decision::Ask;
    }

    match (mode, kind) {
        (FullAuto, _) => Decision::Allow,
        (AcceptEdits, FileEdit) => Decision::Allow,
        (_, Folder) => Decision::Ask,
        _ => {
            if remembered {
                Decision::Allow
            } else {
                Decision::Ask
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PermissionMode::*;
    use super::ToolKind::*;
    use super::*;

    #[test]
    fn read_only_tools_always_run() {
        for mode in PermissionMode::ALL {
            assert_eq!(decide(mode, ReadOnly, false, false), Decision::Allow);
        }
    }

    #[test]
    fn default_mode_asks_for_every_change() {
        assert_eq!(
            decide(AskBeforeChanges, FileEdit, false, false),
            Decision::Ask
        );
        assert_eq!(
            decide(AskBeforeChanges, Delete, false, false),
            Decision::Ask
        );
        assert_eq!(decide(AskBeforeChanges, Shell, false, false), Decision::Ask);
        assert_eq!(decide(AskBeforeChanges, Web, false, false), Decision::Ask);
    }

    #[test]
    fn session_approval_skips_the_prompt_but_not_for_destructive_git() {
        assert_eq!(
            decide(AskBeforeChanges, Shell, false, true),
            Decision::Allow
        );
        assert_eq!(decide(AskBeforeChanges, Shell, true, true), Decision::Ask);
        assert_eq!(decide(FullAuto, Shell, true, true), Decision::Ask);
    }

    #[test]
    fn accept_edits_auto_approves_file_edits_only() {
        assert_eq!(decide(AcceptEdits, FileEdit, false, false), Decision::Allow);
        assert_eq!(decide(AcceptEdits, Delete, false, false), Decision::Ask);
        assert_eq!(decide(AcceptEdits, Shell, false, false), Decision::Ask);
    }

    #[test]
    fn full_auto_runs_everything() {
        assert_eq!(decide(FullAuto, FileEdit, false, false), Decision::Allow);
        assert_eq!(decide(FullAuto, Delete, false, false), Decision::Allow);
        assert_eq!(decide(FullAuto, Shell, false, false), Decision::Allow);
        assert_eq!(decide(FullAuto, Web, false, false), Decision::Allow);
    }

    #[test]
    fn plan_only_denies_changes_and_commands() {
        assert!(matches!(
            decide(PlanOnly, FileEdit, false, false),
            Decision::Deny(_)
        ));
        assert!(matches!(
            decide(PlanOnly, Shell, false, false),
            Decision::Deny(_)
        ));
        assert!(matches!(
            decide(PlanOnly, Delete, false, false),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn folder_changes_always_ask_except_full_auto() {
        assert_eq!(decide(AcceptEdits, Folder, false, true), Decision::Ask);
        assert_eq!(decide(FullAuto, Folder, false, false), Decision::Allow);
    }

    #[test]
    fn mode_names_parse_loosely() {
        assert_eq!(PermissionMode::from_arg("plan-only"), Some(PlanOnly));
        assert_eq!(PermissionMode::from_arg("Accept Edits"), Some(AcceptEdits));
        assert_eq!(PermissionMode::from_arg("nope"), None);
    }
}
