//! Bash tool: runs a command in the working folder, streams output, supports timeout and Stop.
//! Uses Git Bash when it is installed (the commands models write are usually POSIX shell),
//! otherwise Windows PowerShell.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use super::{truncate_output, ToolOutput};

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellKind {
    GitBash(PathBuf),
    PowerShell,
}

impl ShellKind {
    pub fn name(&self) -> &'static str {
        match self {
            ShellKind::GitBash(_) => "Git Bash (bash)",
            ShellKind::PowerShell => "Windows PowerShell",
        }
    }
}

/// Finds Git for Windows' bash.exe. The WSL launcher in System32 is deliberately ignored.
pub fn detect_shell() -> ShellKind {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(var) {
            candidates.push(PathBuf::from(base).join("Git").join("bin").join("bash.exe"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("Programs")
                .join("Git")
                .join("bin")
                .join("bash.exe"),
        );
    }
    match candidates.into_iter().find(|p| p.is_file()) {
        Some(path) => ShellKind::GitBash(path),
        None => ShellKind::PowerShell,
    }
}

fn build_command(shell: &ShellKind, command: &str, workspace: &Path) -> Command {
    let mut cmd = match shell {
        ShellKind::GitBash(path) => {
            let mut c = Command::new(path);
            c.arg("-c").arg(command);
            c
        }
        ShellKind::PowerShell => {
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ])
            .arg(command);
            c
        }
    };
    cmd.current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs `command` and returns its combined output. Streams each line through `progress`.
pub async fn run(
    workspace: &Path,
    command: &str,
    timeout_secs: Option<u64>,
    progress: Option<UnboundedSender<String>>,
    cancel: CancellationToken,
) -> ToolOutput {
    let shell = detect_shell();
    let timeout = Duration::from_secs(
        timeout_secs
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS),
    );
    let mut child = match build_command(&shell, command, workspace).spawn() {
        Ok(child) => child,
        Err(e) => return ToolOutput::failure(format!("Could not start {}: {e}", shell.name())),
    };

    let collected: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let mut readers = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        readers.push(spawn_reader(stdout, collected.clone(), progress.clone()));
    }
    if let Some(stderr) = child.stderr.take() {
        readers.push(spawn_reader(stderr, collected.clone(), progress.clone()));
    }

    let mut timed_out = false;
    let mut cancelled = false;
    let status = tokio::select! {
        status = child.wait() => status.ok(),
        _ = cancel.cancelled() => {
            cancelled = true;
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
        _ = tokio::time::sleep(timeout) => {
            timed_out = true;
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
    };
    // A grandchild process can keep the pipes open after the shell is killed, so do not wait
    // forever for end-of-file. Give the readers a short grace period, then move on.
    for reader in readers {
        let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
    }

    let output = collected.lock().map(|g| g.clone()).unwrap_or_default();
    let output = truncate_output(&output);
    let shell_label = shell.name();
    if cancelled {
        return ToolOutput {
            ok: false,
            for_model: format!("{output}\n[Command stopped by the user.]"),
            summary: "Command stopped".into(),
            ..Default::default()
        };
    }
    if timed_out {
        return ToolOutput {
            ok: false,
            for_model: format!(
                "{output}\n[Command timed out after {} seconds and was stopped.]",
                timeout.as_secs()
            ),
            summary: format!("Timed out after {}s", timeout.as_secs()),
            ..Default::default()
        };
    }
    let code = status.and_then(|s| s.code());
    let ok = status.map(|s| s.success()).unwrap_or(false);
    let code_text = code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "unknown".into());
    let body = if output.trim().is_empty() {
        format!("(no output)\nExit code: {code_text}")
    } else {
        format!("{output}\nExit code: {code_text}")
    };
    ToolOutput {
        ok,
        for_model: format!("[{shell_label}]\n{body}"),
        summary: if ok {
            format!("Exit 0 · {} lines", output.lines().count())
        } else {
            format!("Exit {code_text}")
        },
        ..Default::default()
    }
}

fn spawn_reader<R>(
    stream: R,
    collected: Arc<Mutex<String>>,
    progress: Option<UnboundedSender<String>>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(tx) = &progress {
                let _ = tx.send(line.clone());
            }
            if let Ok(mut buf) = collected.lock() {
                buf.push_str(&line);
                buf.push('\n');
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_a_simple_command_and_captures_output() {
        let dir = tempfile::tempdir().expect("tmp");
        let cancel = CancellationToken::new();
        let out = run(dir.path(), "echo hello-from-test", Some(30), None, cancel).await;
        assert!(
            out.for_model.contains("hello-from-test"),
            "{}",
            out.for_model
        );
    }

    #[tokio::test]
    async fn stop_kills_a_long_running_command() {
        let dir = tempfile::tempdir().expect("tmp");
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            trigger.cancel();
        });
        let started = std::time::Instant::now();
        let out = run(
            dir.path(),
            "sleep 30 || ping -n 30 127.0.0.1 > nul",
            Some(60),
            None,
            cancel,
        )
        .await;
        assert!(!out.ok);
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
