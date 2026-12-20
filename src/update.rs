//! Update checks against GitHub Releases, verified downloads (SHA256SUMS.txt), and the
//! replace-and-relaunch helper.
//!
//! Replacement works like this: the verified new exe is launched with `--apply-update <target>`.
//! That copy waits until the running app has exited and released the target file, copies itself
//! over the target, launches the target, and exits.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::version::is_newer;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const SUMS_NAME: &str = "SHA256SUMS.txt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub exe_name: String,
    pub exe_url: String,
    pub sums_url: String,
    pub notes: String,
}

/// Reads a GitHub "latest release" JSON document. Returns `Ok(None)` when the release is not newer.
pub fn parse_release(json: &Value, current: &str) -> Result<Option<UpdateInfo>, String> {
    let tag = json
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or("The release has no tag name.")?;
    let version = tag.trim_start_matches('v').to_string();
    if !is_newer(&version, current) {
        return Ok(None);
    }
    let assets = json
        .get("assets")
        .and_then(Value::as_array)
        .ok_or("The release has no downloads.")?;
    let find = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String)> {
        assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            if pred(name) {
                let url = a.get("browser_download_url")?.as_str()?;
                Some((name.to_string(), url.to_string()))
            } else {
                None
            }
        })
    };
    let (exe_name, exe_url) = find(&|n: &str| n.starts_with("ClaudeAgent-") && n.ends_with(".exe"))
        .ok_or("The release is missing the Windows program file.")?;
    let (_, sums_url) = find(&|n: &str| n == SUMS_NAME)
        .ok_or("The release is missing SHA256SUMS.txt, so it cannot be verified.")?;
    Ok(Some(UpdateInfo {
        version,
        exe_name,
        exe_url,
        sums_url,
        notes: json
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }))
}

/// Finds the expected hash for `file_name` in a `sha256sum`-style listing.
pub fn parse_sha256sums(text: &str, file_name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.trim().splitn(2, char::is_whitespace);
        let hash = parts.next()?;
        let name = parts.next()?.trim().trim_start_matches('*');
        let valid = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit());
        (valid && name == file_name).then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Checks `path` against the hash listed for `file_name`. Errors when missing or mismatched.
pub fn verify_file(path: &Path, file_name: &str, sums_text: &str) -> Result<(), String> {
    let expected = parse_sha256sums(sums_text, file_name)
        .ok_or_else(|| format!("{file_name} is not listed in SHA256SUMS.txt."))?;
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read the download: {e}"))?;
    let actual = sha256_hex(&bytes);
    if actual == expected {
        Ok(())
    } else {
        Err("The download failed its checksum, so it was discarded.".to_string())
    }
}

/// Asks GitHub for the latest release. Network and API problems return `Err`; the caller logs them quietly.
pub async fn check_latest(
    http: &reqwest::Client,
    repo: &str,
    current: &str,
) -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let response = http
        .get(url)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("Could not reach GitHub: {e}"))?;
    if response.status().as_u16() == 404 {
        return Ok(None); // no releases yet
    }
    if !response.status().is_success() {
        return Err(format!(
            "GitHub returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let json: Value = response
        .json()
        .await
        .map_err(|e| format!("Could not read the release list: {e}"))?;
    parse_release(&json, current)
}

/// Downloads the exe and the checksum list into a fresh temp folder, verifies the hash,
/// and returns the path of the verified exe. Progress is reported as a fraction from 0 to 1.
pub async fn download_verified(
    http: &reqwest::Client,
    info: &UpdateInfo,
    cancel: &CancellationToken,
    progress: &mut (dyn FnMut(f32) + Send),
) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("claude-agent-update-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create a temp folder: {e}"))?;
    let exe_path = dir.join(&info.exe_name);

    let sums = http
        .get(&info.sums_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Could not download the checksum list: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Could not read the checksum list: {e}"))?;

    let mut response = http
        .get(&info.exe_url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("Could not download the update: {e}"))?;
    let total = response.content_length().unwrap_or(0);
    let mut received: u64 = 0;
    let mut bytes: Vec<u8> = Vec::with_capacity(total as usize);
    loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err("Update cancelled.".into());
            }
            c = response.chunk() => c.map_err(|e| format!("The download was interrupted: {e}"))?,
        };
        let Some(chunk) = chunk else { break };
        received += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);
        if total > 0 {
            progress((received as f32 / total as f32).clamp(0.0, 1.0));
        }
    }
    progress(1.0);
    std::fs::write(&exe_path, &bytes).map_err(|e| format!("Could not save the update: {e}"))?;

    if let Err(message) = verify_file(&exe_path, &info.exe_name, &sums) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(message);
    }
    Ok(exe_path)
}

/// Starts the verified new exe as a helper that will replace `target` once this app exits.
pub fn start_replace_helper(new_exe: &Path, target: &Path) -> Result<(), String> {
    std::process::Command::new(new_exe)
        .arg("--apply-update")
        .arg(target)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the update helper: {e}"))
}

/// Entry point for the helper process. Waits for `target` to be released, copies this exe over it,
/// relaunches it, and returns the exit code.
pub fn run_apply_helper(target: &Path) -> i32 {
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return 1,
    };
    // A running exe cannot be opened for writing, so this succeeds once the app has closed.
    let mut released = false;
    for _ in 0..200 {
        if std::fs::OpenOptions::new().write(true).open(target).is_ok() {
            released = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    if !released {
        return 2;
    }
    let mut copied = false;
    for _ in 0..20 {
        if std::fs::copy(&me, target).is_ok() {
            copied = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    if !copied {
        return 3;
    }
    match std::process::Command::new(target).spawn() {
        Ok(_) => {
            if let Some(dir) = me.parent() {
                // Best effort: the temp folder holding the downloaded copy is removed when possible.
                let _ = std::fs::remove_dir_all(dir);
            }
            0
        }
        Err(_) => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str) -> Value {
        json!({
            "tag_name": tag,
            "body": "- Fixed things",
            "assets": [
                {"name": "ClaudeAgent-v0.2.0.exe", "browser_download_url": "https://example.com/exe"},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://example.com/sums"}
            ]
        })
    }

    #[test]
    fn newer_release_produces_update_info() {
        let info = parse_release(&release("v0.2.0"), "0.1.0")
            .expect("parse")
            .expect("newer");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.exe_name, "ClaudeAgent-v0.2.0.exe");
        assert_eq!(info.sums_url, "https://example.com/sums");
    }

    #[test]
    fn same_or_older_release_is_ignored() {
        assert_eq!(
            parse_release(&release("v0.1.0"), "0.1.0").expect("parse"),
            None
        );
        assert_eq!(
            parse_release(&release("v0.0.9"), "0.1.0").expect("parse"),
            None
        );
    }

    #[test]
    fn release_without_checksums_is_rejected() {
        let mut json = release("v9.0.0");
        json["assets"] = json!([{"name": "ClaudeAgent-v9.0.0.exe", "browser_download_url": "x"}]);
        assert!(parse_release(&json, "0.1.0").is_err());
    }

    #[test]
    fn finds_hash_for_named_file() {
        let hash = "a".repeat(64);
        let text = format!(
            "{hash}  ClaudeAgent-v0.2.0.exe\n{}  other.exe\n",
            "b".repeat(64)
        );
        assert_eq!(
            parse_sha256sums(&text, "ClaudeAgent-v0.2.0.exe"),
            Some(hash)
        );
        assert_eq!(parse_sha256sums(&text, "missing.exe"), None);
    }

    #[test]
    fn checksum_verification_accepts_match_and_rejects_tampering() {
        let dir = tempfile::tempdir().expect("tmp");
        let file = dir.path().join("ClaudeAgent-v0.2.0.exe");
        std::fs::write(&file, b"hello").expect("write");
        let good = sha256_hex(b"hello");
        let sums = format!("{good}  ClaudeAgent-v0.2.0.exe\n");
        assert!(verify_file(&file, "ClaudeAgent-v0.2.0.exe", &sums).is_ok());

        std::fs::write(&file, b"tampered").expect("write");
        assert!(verify_file(&file, "ClaudeAgent-v0.2.0.exe", &sums).is_err());
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
