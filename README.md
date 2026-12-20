# Claude Agent Desktop

A Windows desktop app that works like Claude Code in a terminal: it reads and edits files in a folder, runs commands, and keeps going until the job is done. It talks directly to the Anthropic Messages API with your own API key.

## Install

1. Open the [Releases page](https://github.com/pq5a/claude-agent-desktop/releases).
2. Download `ClaudeAgent-vX.Y.Z.exe` and, optionally, `SHA256SUMS.txt`.
3. Run the exe. On first launch, paste your Anthropic API key. It is checked with a small request and then stored in the Windows Credential Manager.

Bash commands use Git for Windows' `bash.exe` when it is installed. Without it, the app falls back to PowerShell.

## Features

- Tools named and shaped like Claude Code's: Read, Write, Edit, MultiEdit, LS, Glob, Grep, Bash, TodoWrite, WebFetch, Delete.
- File tools stay inside the working folder. Deletes move files to `.trash/`.
- `CLAUDE.md` is read from the working folder, its parents, and `~/.claude/CLAUDE.md`.
- Slash commands: `/model`, `/permissions`, `/clear`, `/cost`, `/compact`, `/resume`, `/init`, `/cd`, `/help`.
- Chats are saved after every turn and can be resumed.
- Destructive git commands (such as `reset --hard`, `push --force`, `clean -f`) always ask, even in Full auto.
- Update checks on launch, with SHA256 verification before an update is installed.

## Permission modes

| Mode | What runs without asking |
|---|---|
| Ask before changes (default) | Read-only tools |
| Accept edits | Read-only tools and file edits in the folder |
| Full auto (red label) | Everything except destructive git commands |
| Plan only | Read-only tools; the model replies with a plan |

## Configuration

- `config.yaml`: models, token limits, and prices. On first run it is copied to `%APPDATA%\ClaudeAgent\config.yaml`. **The prices are placeholders. Check them against current Anthropic pricing.** Cost figures are estimates.
- `settings.json` (same folder): your saved choices.
- Logs: `%APPDATA%\ClaudeAgent\logs\`. API keys are redacted from logs and saved chats.

## Build from source

Requirements: Rust stable (tested with 1.100.1), Visual Studio 2022 Build Tools with the C++ workload.

```powershell
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
```

The executable is at `target\release\claude-agent-desktop.exe`.

To block accidental key commits in your clone, run once:

```powershell
git config core.hooksPath .githooks
```

## Releasing

1. Update `version` in `Cargo.toml`, commit it.
2. Tag and push:
   ```powershell
   git tag v0.1.1
   git push origin v0.1.1
   ```
3. The `Release` workflow tests the code, checks the tag matches `Cargo.toml`, builds `ClaudeAgent-vX.Y.Z.exe`, writes `SHA256SUMS.txt`, and publishes both files as a GitHub Release with notes from the commit messages.

## Known limits

- The typing animation, reduced-motion handling, and the slide-in settings panel are not built yet. Settings and dialogs are plain windows.
- "Balance" uses the Admin usage API when available and otherwise a manual figure you enter. It is labelled as an estimate.
- Bash output is not a full terminal. Interactive programs will not work.
- Child processes started by Bash may survive a Stop on Windows.

## License

MIT. See [LICENSE](LICENSE).
