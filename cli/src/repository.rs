//! Repository identity discovery for Git and Jujutsu repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

use repository_state_domain::RepositoryKey;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Returns the shared local repository path used for a fallback repository key.
///
/// This reads the Jujutsu backing Git root or the Git common directory and
/// reduces it to the checkout path. When both VCS implementations report a
/// shared path, the normalized paths must match.
pub fn local_repository_identity_path(
    start: impl AsRef<Path>,
) -> Result<PathBuf, RepositoryIdentityError> {
    local_repository_identity_path_with(start.as_ref(), jj_git_root, git_common_dir)
}

/// Derives the fallback local repository key from the shared checkout path.
pub fn local_repository_key(
    start: impl AsRef<Path>,
) -> Result<RepositoryKey, RepositoryIdentityError> {
    let path = local_repository_identity_path(start)?;
    Ok(local_repository_key_for_path(&path))
}

/// Reasons a local repository identity cannot be derived.
#[derive(Debug, Error)]
pub enum RepositoryIdentityError {
    #[error("repository search start does not exist: {}", .0.display())]
    StartUnavailable(PathBuf),
    #[error(
        "could not determine a Jujutsu backing Git root or Git common directory from {}",
        .0.display()
    )]
    SharedPathUnavailable(PathBuf),
    #[error(
        "Jujutsu shared root {} and Git common directory {} disagree after normalization; pass the intended repository root with --repo PATH",
        .jj.display(),
        .git.display()
    )]
    SharedPathMismatch { jj: PathBuf, git: PathBuf },
    #[error(
        "repository metadata path {} contains multiple .jj or .git directory components; pass the intended repository root with --repo PATH",
        .0.display()
    )]
    AmbiguousSharedPath(PathBuf),
}

fn local_repository_identity_path_with<J, G>(
    start: &Path,
    jj: J,
    git: G,
) -> Result<PathBuf, RepositoryIdentityError>
where
    J: FnOnce(&Path) -> Option<PathBuf>,
    G: FnOnce(&Path) -> Option<PathBuf>,
{
    let start = canonical_start(start)?;
    let jj_shared = jj(&start)
        .map(|path| normalize_jj_git_root(&start, path))
        .transpose()?;
    let git_shared = git(&start)
        .map(|path| normalize_git_common_dir(&start, path))
        .transpose()?;
    select_shared_path(start, jj_shared, git_shared)
}

fn canonical_start(start: &Path) -> Result<PathBuf, RepositoryIdentityError> {
    let canonical = start
        .canonicalize()
        .map_err(|_| RepositoryIdentityError::StartUnavailable(start.to_path_buf()))?;
    if canonical.is_dir() {
        return Ok(canonical);
    }
    canonical
        .parent()
        .map(Path::to_path_buf)
        .ok_or(RepositoryIdentityError::StartUnavailable(canonical))
}

fn jj_git_root(start: &Path) -> Option<PathBuf> {
    let output = Command::new("jj")
        .args(["--repository"])
        .arg(start)
        .args([
            "--ignore-working-copy",
            "--no-pager",
            "--color",
            "never",
            "git",
            "root",
        ])
        .output()
        .ok()?;
    command_path(output)
}

fn git_common_dir(start: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["-C"])
        .arg(start)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok()?;
    command_path(output)
}

fn command_path(output: std::process::Output) -> Option<PathBuf> {
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}

fn normalize_jj_git_root(root: &Path, path: PathBuf) -> Result<PathBuf, RepositoryIdentityError> {
    let path = canonical_path(root, path);
    reject_ambiguous_metadata_path(&path)?;
    if let Some(index) = path
        .components()
        .position(|component| component.as_os_str() == ".jj")
    {
        let checkout: PathBuf = path.components().take(index).collect();
        if !checkout.as_os_str().is_empty() {
            return Ok(checkout);
        }
    }
    Ok(strip_trailing_git_dir(path))
}

fn normalize_git_common_dir(
    root: &Path,
    path: PathBuf,
) -> Result<PathBuf, RepositoryIdentityError> {
    let path = canonical_path(root, path);
    reject_ambiguous_metadata_path(&path)?;
    Ok(strip_trailing_git_dir(path))
}

fn canonical_path(root: &Path, path: PathBuf) -> PathBuf {
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    path.canonicalize().unwrap_or(path)
}

fn strip_trailing_git_dir(path: PathBuf) -> PathBuf {
    if path.file_name().is_some_and(|name| name == ".git") {
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    } else {
        path
    }
}

fn reject_ambiguous_metadata_path(path: &Path) -> Result<(), RepositoryIdentityError> {
    let markers = path
        .components()
        .filter(|component| matches!(component.as_os_str().to_str(), Some(".jj" | ".git")))
        .count();
    if markers > 1 {
        Err(RepositoryIdentityError::AmbiguousSharedPath(
            path.to_path_buf(),
        ))
    } else {
        Ok(())
    }
}

fn select_shared_path(
    start: PathBuf,
    jj_shared: Option<PathBuf>,
    git_shared: Option<PathBuf>,
) -> Result<PathBuf, RepositoryIdentityError> {
    match (jj_shared, git_shared) {
        (Some(jj), Some(git)) if jj == git => Ok(jj),
        (Some(jj), Some(git)) => Err(RepositoryIdentityError::SharedPathMismatch { jj, git }),
        (Some(path), None) | (None, Some(path)) => Ok(path),
        (None, None) => Err(RepositoryIdentityError::SharedPathUnavailable(start)),
    }
}

fn local_repository_key_for_path(path: &Path) -> RepositoryKey {
    let mut hasher = Sha256::new();
    hasher.update(format!("path:{}", path.display()).as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    RepositoryKey::new(digest[..24].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tree() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "repository-state-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(base.join("repo/worktree/nested")).expect("create temp tree");
        base
    }

    #[test]
    fn accepts_matching_jj_and_git_shared_paths() {
        let base = temp_tree();
        let root = base.join("repo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".jj/repo/store/git")).unwrap();

        let found = local_repository_identity_path_with(
            &base.join("repo/worktree/nested"),
            |_| Some(root.join(".jj/repo/store/git")),
            |_| Some(root.join(".git")),
        )
        .expect("matching shared paths accepted");

        assert_eq!(found, root.canonicalize().unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn errors_when_shared_metadata_paths_disagree() {
        let base = temp_tree();
        let jj = base.join("repo").canonicalize().unwrap();
        let git = base.join("repo/worktree").canonicalize().unwrap();
        std::fs::create_dir_all(jj.join(".git")).unwrap();
        std::fs::create_dir_all(git.join(".git")).unwrap();

        let error = local_repository_identity_path_with(
            &base.join("repo/worktree/nested"),
            |_| Some(jj.join(".git")),
            |_| Some(git.join(".git")),
        )
        .unwrap_err();

        assert!(matches!(
            error,
            RepositoryIdentityError::SharedPathMismatch { .. }
        ));
        let message = error.to_string();
        assert!(message.contains(&jj.display().to_string()));
        assert!(message.contains(&git.display().to_string()));
        assert!(message.contains("--repo PATH"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn reports_when_no_shared_path_is_found() {
        let base = temp_tree();
        let start = base.join("repo/worktree/nested");
        let error = local_repository_identity_path_with(&start, |_| None, |_| None).unwrap_err();
        assert!(matches!(
            error,
            RepositoryIdentityError::SharedPathUnavailable(_)
        ));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn accepts_a_file_start_and_uses_its_parent() {
        let base = temp_tree();
        let root = base.join("repo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let file = base.join("repo/worktree/nested/file.txt");
        std::fs::write(&file, "").unwrap();

        let found =
            local_repository_identity_path_with(&file, |_| None, |_| Some(root.join(".git")))
                .expect("shared path discovered");

        assert_eq!(found, root.canonicalize().unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn normalizes_colocated_git_directory_to_checkout_path() {
        let base = temp_tree();
        let root = base.join("repo");
        let git = root.join(".git");
        std::fs::create_dir_all(&git).unwrap();

        let normalized = normalize_git_common_dir(&root, PathBuf::from(".git")).unwrap();

        assert_eq!(normalized, root.canonicalize().unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn normalizes_jj_backing_git_directory_to_workspace_path() {
        let base = temp_tree();
        let root = base.join("repo");
        let git = root.join(".jj/repo/store/git");
        std::fs::create_dir_all(&git).unwrap();

        let normalized = normalize_jj_git_root(&root, git).unwrap();

        assert_eq!(normalized, root.canonicalize().unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rejects_multiple_git_components_in_git_common_dir() {
        let base = temp_tree();
        let root = base.join("repo");
        let path = root.join(".git/bar/.git");
        std::fs::create_dir_all(&path).unwrap();

        let error = normalize_git_common_dir(&root, path).unwrap_err();

        assert!(matches!(
            error,
            RepositoryIdentityError::AmbiguousSharedPath(_)
        ));
        assert!(error.to_string().contains("--repo PATH"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rejects_jj_and_git_components_in_jj_git_root() {
        let base = temp_tree();
        let root = base.join("repo");
        let path = root.join(".jj/bar/.git");
        std::fs::create_dir_all(&path).unwrap();

        let error = normalize_jj_git_root(&root, path).unwrap_err();

        assert!(matches!(
            error,
            RepositoryIdentityError::AmbiguousSharedPath(_)
        ));
        assert!(error.to_string().contains("--repo PATH"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn local_key_hashes_the_normalized_path_convention() {
        let base = temp_tree();
        let root = base.join("repo").canonicalize().unwrap();

        let key = local_repository_key_for_path(&root);

        assert_eq!(key.as_str().len(), 24);
        assert!(key.as_str().chars().all(|value| value.is_ascii_hexdigit()));
        assert_eq!(key, local_repository_key_for_path(&root));
        std::fs::remove_dir_all(base).unwrap();
    }
}
