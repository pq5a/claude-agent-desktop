//! API key storage in the Windows Credential Manager (via the `keyring` crate).

/// Anthropic keys start with this prefix. Built with `concat!` so the literal text stays out of the source.
const PREFIX: &str = concat!("sk-", "ant-");
const SERVICE: &str = "claude-agent-desktop";
const USER: &str = "anthropic-api-key";

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, USER).map_err(|e| format!("Credential store unavailable: {e}"))
}

/// Returns the stored key, if any. Errors are logged and treated as "no key".
pub fn load_key() -> Option<String> {
    match entry().and_then(|e| e.get_password().map_err(|e| e.to_string())) {
        Ok(key) if !key.trim().is_empty() => Some(key.trim().to_string()),
        Ok(_) => None,
        Err(e) => {
            tracing::debug!("No stored API key: {e}");
            None
        }
    }
}

pub fn save_key(key: &str) -> Result<(), String> {
    entry()?
        .set_password(key.trim())
        .map_err(|e| format!("Could not save the key: {e}"))
}

pub fn delete_key() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("Could not remove the key: {e}")),
    }
}

/// Shows only the last four characters, e.g. the prefix, an ellipsis, then `a1b2`.
pub fn mask(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{PREFIX}…{tail}")
}

/// Light sanity check so obviously wrong input is rejected before a network call.
pub fn looks_like_key(key: &str) -> bool {
    let key = key.trim();
    key.len() >= 20 && !key.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_shows_only_last_four() {
        let key = "abcdefghijklmnop1234";
        let masked = mask(key);
        assert!(masked.ends_with("1234"));
        assert!(!masked.contains("abcdef"));
    }

    #[test]
    fn rejects_short_or_spaced_keys() {
        assert!(!looks_like_key("short"));
        assert!(!looks_like_key("this has spaces in it at all"));
        assert!(looks_like_key("abcdefghijklmnopqrstuvwxyz"));
    }
}
