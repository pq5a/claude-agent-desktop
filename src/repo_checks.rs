//! Repository hygiene checks, run by `cargo test`:
//! * no API key ever lands in a committed file;
//! * the release tag (when provided) matches the version in Cargo.toml.

use std::path::Path;

/// Built with `concat!` so this file does not contain the marker it searches for.
const KEY_MARKER: &str = concat!("sk-", "ant-");

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn scan_files() -> Vec<(std::path::PathBuf, String)> {
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(repo_root())
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            name != "target" && name != ".git"
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        // Skip binary assets; text files are where a pasted key would appear.
        if let Ok(text) = std::fs::read_to_string(entry.path()) {
            files.push((entry.path().to_path_buf(), text));
        }
    }
    files
}

#[test]
fn no_api_key_in_repository_files() {
    let offenders: Vec<String> = scan_files()
        .into_iter()
        .filter(|(_, text)| text.contains(KEY_MARKER))
        .map(|(path, _)| path.display().to_string())
        .collect();
    assert!(
        offenders.is_empty(),
        "API key marker found in: {offenders:?}. Remove the key and rotate it."
    );
}

#[test]
fn release_tag_matches_cargo_version() {
    // The release workflow sets RELEASE_TAG to e.g. "v0.1.0". Locally it is unset and the test passes.
    let Ok(tag) = std::env::var("RELEASE_TAG") else {
        return;
    };
    assert_eq!(
        tag,
        format!("v{}", env!("CARGO_PKG_VERSION")),
        "The git tag must match the version in Cargo.toml."
    );
}
