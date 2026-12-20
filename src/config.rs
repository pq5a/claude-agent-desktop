//! Application configuration (`config.yaml`) and persisted user settings (`settings.json`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::permissions::PermissionMode;

const DEFAULT_CONFIG: &str = include_str!("../config.yaml");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelEntry {
    pub id: String,
    pub label: String,
}

/// Prices in USD per million tokens.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_write: f64,
    pub cache_read: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AppConfig {
    pub models: Vec<ModelEntry>,
    pub max_tokens: u32,
    pub max_tool_iterations: usize,
    pub typing_chars_per_second: f32,
    pub api_base: String,
    pub github_repo: String,
    pub pricing: BTreeMap<String, Price>,
}

impl AppConfig {
    /// The bundled defaults. Never fails: the file is compiled into the binary and tested.
    pub fn bundled() -> AppConfig {
        serde_yaml::from_str(DEFAULT_CONFIG).unwrap_or_else(|_| AppConfig {
            models: vec![ModelEntry {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
            }],
            max_tokens: 16000,
            max_tool_iterations: 50,
            typing_chars_per_second: 70.0,
            api_base: "https://api.anthropic.com".into(),
            github_repo: "pq5a/claude-agent-desktop".into(),
            pricing: BTreeMap::new(),
        })
    }

    /// Loads the user's copy of `config.yaml`, creating it from the bundled template if missing.
    /// Falls back to the bundled defaults when the user's file cannot be read or parsed.
    pub fn load_or_create(path: &Path) -> (AppConfig, Option<String>) {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(e) = std::fs::write(path, DEFAULT_CONFIG) {
                return (
                    AppConfig::bundled(),
                    Some(format!("Could not create {}: {e}", path.display())),
                );
            }
        }
        match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_yaml::from_str::<AppConfig>(&text).map_err(|e| e.to_string()))
        {
            Ok(config) if !config.models.is_empty() => (config, None),
            Ok(_) => (
                AppConfig::bundled(),
                Some("config.yaml has no models; using defaults.".into()),
            ),
            Err(e) => (
                AppConfig::bundled(),
                Some(format!(
                    "config.yaml could not be read ({e}); using defaults."
                )),
            ),
        }
    }

    pub fn default_model(&self) -> String {
        self.models
            .first()
            .map(|m| m.id.clone())
            .unwrap_or_else(|| "claude-sonnet-5-5".into())
    }

    pub fn price_for(&self, model: &str) -> Option<Price> {
        self.pricing.get(model).copied()
    }

    pub fn label_for(&self, model: &str) -> String {
        self.models
            .iter()
            .find(|m| m.id == model)
            .map(|m| m.label.clone())
            .unwrap_or_else(|| model.to_string())
    }
}

/// User settings saved between launches (`settings.json`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub model: String,
    pub mode: PermissionMode,
    pub light_theme: bool,
    pub typing_chars_per_second: f32,
    /// `None` follows the Windows "Show animations" setting.
    pub reduce_motion: Option<bool>,
    pub skipped_version: Option<String>,
    /// Session budget in USD. Zero disables the limit.
    pub budget_limit_usd: f64,
    /// Balance the user entered by hand, in USD.
    pub manual_balance_usd: Option<f64>,
    pub last_workspace: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings::defaults_for(&AppConfig::bundled())
    }
}

impl Settings {
    pub fn defaults_for(config: &AppConfig) -> Settings {
        Settings {
            model: config.default_model(),
            mode: PermissionMode::AskBeforeChanges,
            light_theme: false,
            typing_chars_per_second: config.typing_chars_per_second,
            reduce_motion: None,
            skipped_version: None,
            budget_limit_usd: 0.0,
            manual_balance_usd: None,
            last_workspace: None,
        }
    }

    pub fn load(path: &Path, config: &AppConfig) -> Settings {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            .unwrap_or_else(|| Settings::defaults_for(config))
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

/// Folder layout for everything the app writes.
#[derive(Debug, Clone)]
pub struct AppDirs {
    pub root: PathBuf,
}

impl AppDirs {
    pub fn new() -> AppDirs {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        AppDirs {
            root: base.join("ClaudeAgent"),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.yaml")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
}

impl Default for AppDirs {
    fn default() -> Self {
        AppDirs::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_config_parses_and_has_models() {
        let config = AppConfig::bundled();
        assert!(!config.models.is_empty());
        assert_eq!(config.default_model(), "claude-sonnet-5-5");
        assert!(config.price_for("claude-haiku-5-5").is_some());
    }

    #[test]
    fn settings_round_trip_through_json() {
        let config = AppConfig::bundled();
        let mut settings = Settings::defaults_for(&config);
        settings.mode = PermissionMode::PlanOnly;
        settings.light_theme = true;
        let text = serde_json::to_string(&settings).expect("serialize");
        let back: Settings = serde_json::from_str(&text).expect("parse");
        assert_eq!(back.mode, PermissionMode::PlanOnly);
        assert!(back.light_theme);
    }
}
