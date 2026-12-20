//! Session persistence: every conversation is saved to `sessions/<id>.json` after each turn.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::api::{Message, Usage};
use crate::logging::redact;

/// A transcript entry as shown in the UI, stored so a resumed session looks the same.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredItem {
    User {
        text: String,
    },
    Assistant {
        text: String,
    },
    Tool {
        name: String,
        summary: String,
        ok: bool,
        output: String,
        diff: Option<String>,
    },
    Notice {
        text: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFile {
    pub id: String,
    pub title: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub workspace: PathBuf,
    pub model: String,
    pub messages: Vec<Message>,
    pub items: Vec<StoredItem>,
    pub usage: Usage,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub updated: DateTime<Utc>,
    pub workspace: PathBuf,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Short title taken from the first user message.
pub fn title_from(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("").trim();
    let short: String = first_line.chars().take(60).collect();
    if short.is_empty() {
        "Untitled session".into()
    } else {
        short
    }
}

fn path_for(dir: &Path, id: &str) -> PathBuf {
    // Ids are UUIDs; reject anything else so a crafted id cannot escape the folder.
    dir.join(format!(
        "{}.json",
        id.chars()
            .filter(|c| c.is_ascii_hexdigit() || *c == '-')
            .collect::<String>()
    ))
}

/// Writes the session atomically (temp file, then rename). Secrets are redacted before writing.
pub fn save(dir: &Path, session: &SessionFile) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Could not create the sessions folder: {e}"))?;
    let json = serde_json::to_string_pretty(session).map_err(|e| e.to_string())?;
    let json = redact(&json);
    let target = path_for(dir, &session.id);
    let temp = target.with_extension("json.tmp");
    std::fs::write(&temp, json).map_err(|e| format!("Could not save the session: {e}"))?;
    std::fs::rename(&temp, &target).map_err(|e| format!("Could not save the session: {e}"))
}

pub fn load(dir: &Path, id: &str) -> Result<SessionFile, String> {
    let text = std::fs::read_to_string(path_for(dir, id))
        .map_err(|e| format!("Could not open that session: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("That session file is damaged: {e}"))
}

/// Lists saved sessions, newest first. Unreadable files are skipped.
pub fn list(dir: &Path) -> Vec<SessionMeta> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut metas: Vec<SessionMeta> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|text| serde_json::from_str::<SessionFile>(&text).ok())
        .map(|s| SessionMeta {
            id: s.id,
            title: s.title,
            updated: s.updated,
            workspace: s.workspace,
        })
        .collect();
    metas.sort_by_key(|m| std::cmp::Reverse(m.updated));
    metas.truncate(200);
    metas
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str) -> SessionFile {
        SessionFile {
            id: id.into(),
            title: "Fix login".into(),
            created: Utc::now(),
            updated: Utc::now(),
            workspace: PathBuf::from("C:/Projects/site"),
            model: "claude-sonnet-5-5".into(),
            messages: vec![Message::user_text("hi")],
            items: vec![StoredItem::User { text: "hi".into() }],
            usage: Usage::default(),
            cost_usd: 0.0,
        }
    }

    #[test]
    fn save_load_and_list_round_trip() {
        let dir = tempfile::tempdir().expect("tmp");
        let id = new_id();
        save(dir.path(), &sample(&id)).expect("save");
        let loaded = load(dir.path(), &id).expect("load");
        assert_eq!(loaded.title, "Fix login");
        assert_eq!(list(dir.path()).len(), 1);
    }

    #[test]
    fn rejects_path_traversal_ids() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(load(dir.path(), "..\\..\\secret").is_err());
    }

    #[test]
    fn titles_are_short_and_have_a_fallback() {
        assert_eq!(title_from("   "), "Untitled session");
        assert_eq!(title_from(&"x".repeat(200)).chars().count(), 60);
    }
}
