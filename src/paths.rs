//! Workspace sandboxing for file tools.
//!
//! Every path a file tool touches is resolved against the working folder.
//! Paths are normalized lexically (so `..` cannot escape), and existing paths
//! are canonicalized (so symlinks and junctions cannot escape either).

use std::path::{Component, Path, PathBuf};

/// Name of the folder (inside the workspace) that deleted files are moved to.
pub const TRASH_DIR: &str = ".trash";

/// Lexically removes `.` and `..` components without touching the disk.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Case-insensitive, separator-insensitive containment check (Windows paths are
/// case-insensitive, so `C:\Proj` and `c:\proj\x` must compare as related).
pub fn is_within(child: &Path, root: &Path) -> bool {
    fn key(p: &Path) -> String {
        let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
        s.trim_end_matches('\\').to_string()
    }
    let child_key = key(child);
    let root_key = key(root);
    if child_key == root_key {
        return true;
    }
    // Roots such as `c:\` trim to `c:`; appending a separator keeps the check exact.
    child_key.starts_with(&format!("{root_key}\\"))
}

/// Canonical form of the workspace root (without the `\\?\` prefix on Windows).
pub fn canonical_root(workspace: &Path) -> Result<PathBuf, String> {
    dunce::canonicalize(workspace).map_err(|e| {
        format!(
            "Working folder {} is not accessible: {e}",
            workspace.display()
        )
    })
}

fn join_raw(workspace: &Path, raw: &str) -> PathBuf {
    let candidate = PathBuf::from(raw.trim().trim_matches('"'));
    if candidate.is_absolute() {
        candidate
    } else {
        workspace.join(candidate)
    }
}

fn outside_error(raw: &str) -> String {
    format!(
        "Path '{raw}' is outside the working folder. File tools can only access files inside it."
    )
}

/// Resolves a path that must already exist. Symlinks are followed and the
/// final location must still be inside the workspace.
pub fn resolve_existing(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let root = canonical_root(workspace)?;
    let joined = lexical_normalize(&join_raw(workspace, raw));
    if !is_within(&joined, &root) && !is_within(&joined, workspace) {
        return Err(outside_error(raw));
    }
    let real = dunce::canonicalize(&joined).map_err(|e| format!("Cannot access '{raw}': {e}"))?;
    if !is_within(&real, &root) {
        return Err(outside_error(raw));
    }
    Ok(real)
}

/// Resolves a path that may not exist yet (for writes). The lexical path must be
/// inside the workspace, and the nearest existing ancestor must canonicalize to
/// a location inside the workspace too, so symlinked folders cannot be used.
pub fn resolve_for_write(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    let root = canonical_root(workspace)?;
    let joined = lexical_normalize(&join_raw(workspace, raw));
    if !is_within(&joined, &root) && !is_within(&joined, workspace) {
        return Err(outside_error(raw));
    }
    // Find the nearest ancestor that exists and check its real location.
    let mut ancestor = joined.as_path();
    loop {
        if ancestor.exists() {
            break;
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => return Err(outside_error(raw)),
        }
    }
    let real_ancestor =
        dunce::canonicalize(ancestor).map_err(|e| format!("Cannot access '{raw}': {e}"))?;
    if !is_within(&real_ancestor, &root) {
        return Err(outside_error(raw));
    }
    if joined.exists() {
        let real =
            dunce::canonicalize(&joined).map_err(|e| format!("Cannot access '{raw}': {e}"))?;
        if !is_within(&real, &root) {
            return Err(outside_error(raw));
        }
        return Ok(real);
    }
    Ok(joined)
}

/// True when the path is inside the workspace's `.git` folder.
pub fn is_git_internal(workspace_root: &Path, path: &Path) -> bool {
    is_within(path, &workspace_root.join(".git"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}").expect("write");
        dir
    }

    #[test]
    fn allows_relative_and_absolute_paths_inside_workspace() {
        let ws = temp_workspace();
        assert!(resolve_existing(ws.path(), "src/main.rs").is_ok());
        let abs = ws.path().join("src").join("main.rs");
        assert!(resolve_existing(ws.path(), &abs.to_string_lossy()).is_ok());
        assert!(resolve_for_write(ws.path(), "src/new/file.txt").is_ok());
    }

    #[test]
    fn blocks_parent_directory_escapes() {
        let ws = temp_workspace();
        assert!(resolve_existing(ws.path(), "../outside.txt").is_err());
        assert!(resolve_for_write(ws.path(), "src/../../outside.txt").is_err());
    }

    #[test]
    fn blocks_absolute_paths_outside_workspace() {
        let ws = temp_workspace();
        let outside = std::env::temp_dir().join("definitely-not-in-workspace.txt");
        let raw = outside.to_string_lossy().to_string();
        assert!(resolve_for_write(ws.path(), &raw).is_err());
    }

    #[test]
    fn prefix_sibling_folders_are_not_inside() {
        let root = Path::new(r"C:\Projects\site");
        assert!(is_within(Path::new(r"C:\Projects\site\a.txt"), root));
        assert!(is_within(Path::new(r"c:/projects/SITE/a.txt"), root));
        assert!(!is_within(Path::new(r"C:\Projects\site-old\a.txt"), root));
    }

    #[cfg(windows)]
    #[test]
    fn blocks_symlinked_directory_pointing_outside() {
        let ws = temp_workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "x").expect("write");
        let link = ws.path().join("linked");
        // Creating directory symlinks on Windows may need developer mode; skip if unavailable.
        if std::os::windows::fs::symlink_dir(outside.path(), &link).is_err() {
            return;
        }
        assert!(resolve_existing(ws.path(), "linked/secret.txt").is_err());
        assert!(resolve_for_write(ws.path(), "linked/new.txt").is_err());
    }
}
