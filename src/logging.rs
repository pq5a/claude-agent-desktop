//! File logging with a daily rolling appender, plus secret redaction for text that is logged.

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

static KEY_PATTERN: OnceLock<Regex> = OnceLock::new();

fn key_pattern() -> &'static Regex {
    KEY_PATTERN.get_or_init(|| {
        // Built from parts so this source file never contains a literal key prefix.
        let pattern = concat!("sk", "-ant-", r"[A-Za-z0-9_\-]+");
        Regex::new(pattern).unwrap_or_else(|_| Regex::new("$^").expect("static regex"))
    })
}

/// Replaces anything that looks like an Anthropic API key with a masked form.
pub fn redact(text: &str) -> String {
    key_pattern()
        .replace_all(text, concat!("sk", "-ant-", "…[redacted]"))
        .into_owned()
}

/// Starts file logging. Keep the returned guard alive for the life of the app,
/// otherwise buffered log lines may be lost on exit.
pub fn init(logs_dir: &Path) -> Option<WorkerGuard> {
    std::fs::create_dir_all(logs_dir).ok()?;
    let appender = tracing_appender::rolling::daily(logs_dir, "agent.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_env_filter(filter)
        .with_ansi(false)
        .try_init()
        .ok()?;
    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_keys_in_text() {
        let raw = format!(
            "header x-api-key: {}XYZ123abc end",
            concat!("sk", "-ant-", "api03-")
        );
        let out = redact(&raw);
        assert!(!out.contains("XYZ123abc"));
        assert!(out.contains("redacted"));
        assert_eq!(redact("nothing secret"), "nothing secret");
    }
}
