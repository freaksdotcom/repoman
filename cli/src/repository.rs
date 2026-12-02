//! Repository identity discovery for Git and Jujutsu repositories.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use repository_state_domain::RepositoryKey;
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Diagnostics for one repository resolution attempt.
#[derive(Debug, Serialize)]
pub struct RepositoryDiagnostics {
    /// Path supplied by the caller, before canonicalization.
    pub start: PathBuf,
    /// Canonical directory used for VCS lookup, when it was available.
    pub search_start: PathBuf,
    /// Canonical form of the supplied path, when it exists.
    pub canonical_start: Option<PathBuf>,
    /// Raw path reported by `jj git root`.
    pub jj_git_root: Option<PathBuf>,
    /// Raw path reported by `git rev-parse --git-common-dir`.
    pub git_common_dir: Option<PathBuf>,
    /// Raw `origin` remote URL, when configured.
    pub origin_url: Option<String>,
    /// Command family that provided the origin URL.
    pub origin_source: Option<OriginSource>,
    /// Credential-free normalized origin URL.
    pub canonical_origin_url: Option<String>,
    /// Normalized shared checkout path selected for the repository key.
    pub identity_path: Option<PathBuf>,
    /// Where the selected repository key came from.
    pub key_source: RepositoryKeySource,
    /// Exact locator hashed to produce the selected key.
    pub key_material: Option<String>,
    /// Key derived from the resolved local path.
    pub path_key: Option<RepositoryKey>,
    /// Key derived from the canonical origin URL.
    pub origin_key: Option<RepositoryKey>,
    /// Repository key derived from `identity_path`.
    pub repository_key: Option<RepositoryKey>,
    /// Resolution error, when no key could be derived.
    pub error: Option<String>,
}

/// Source of the selected repository key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryKeySource {
    /// Key derived from the canonical origin URL.
    Origin,
    /// Key derived from the resolved local path.
    Path,
    /// No key could be derived.
    Unavailable,
}

impl fmt::Display for RepositoryKeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Origin => "origin",
            Self::Path => "path",
            Self::Unavailable => "unavailable",
        })
    }
}

/// Command family that reported the origin URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginSource {
    /// Origin reported by `jj git remote list`.
    Jj,
    /// Origin reported by `git remote get-url origin`.
    Git,
}

impl fmt::Display for OriginSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Jj => "jj",
            Self::Git => "git",
        })
    }
}

/// Collects the paths and result of local repository resolution.
pub fn diagnose_local_repository(start: impl AsRef<Path>) -> RepositoryDiagnostics {
    let start = start.as_ref().to_path_buf();
    let canonical_start = std::fs::canonicalize(&start).ok();
    let search_start = canonical_start
        .as_deref()
        .map(search_directory)
        .unwrap_or_else(|| start.clone());
    let jj_git_root = jj_git_root(&search_start);
    let git_common_dir = git_common_dir(&search_start);
    let origin = origin_remote(&search_start);

    match local_repository_identity_path(&start) {
        Ok(identity_path) => {
            let path_locator = format!("path:{}", identity_path.display());
            let path_key = repository_key(&path_locator);
            match origin {
                Some((origin_url, origin_source)) => {
                    let canonical_origin_url = normalized_remote(&origin_url);
                    let origin_key = repository_key(&canonical_origin_url);
                    RepositoryDiagnostics {
                        start,
                        search_start,
                        canonical_start,
                        jj_git_root,
                        git_common_dir,
                        origin_url: Some(origin_url),
                        origin_source: Some(origin_source),
                        canonical_origin_url: Some(canonical_origin_url.clone()),
                        identity_path: Some(identity_path),
                        key_source: RepositoryKeySource::Origin,
                        key_material: Some(canonical_origin_url),
                        path_key: Some(path_key),
                        origin_key: Some(origin_key.clone()),
                        repository_key: Some(origin_key),
                        error: None,
                    }
                }
                None => RepositoryDiagnostics {
                    start,
                    search_start,
                    canonical_start,
                    jj_git_root,
                    git_common_dir,
                    origin_url: None,
                    origin_source: None,
                    canonical_origin_url: None,
                    identity_path: Some(identity_path),
                    key_source: RepositoryKeySource::Path,
                    key_material: Some(path_locator),
                    path_key: Some(path_key.clone()),
                    origin_key: None,
                    repository_key: Some(path_key),
                    error: None,
                },
            }
        }
        Err(error) => {
            let (origin_url, origin_source, canonical_origin_url, origin_key) = match origin {
                Some((origin_url, origin_source)) => {
                    let canonical_origin_url = normalized_remote(&origin_url);
                    let origin_key = repository_key(&canonical_origin_url);
                    (
                        Some(origin_url),
                        Some(origin_source),
                        Some(canonical_origin_url),
                        Some(origin_key),
                    )
                }
                None => (None, None, None, None),
            };
            RepositoryDiagnostics {
                start,
                search_start,
                canonical_start,
                jj_git_root,
                git_common_dir,
                origin_url,
                origin_source,
                canonical_origin_url,
                identity_path: None,
                key_source: RepositoryKeySource::Unavailable,
                key_material: None,
                path_key: None,
                origin_key,
                repository_key: None,
                error: Some(error.to_string()),
            }
        }
    }
}

fn search_directory(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    }
}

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

fn origin_remote(start: &Path) -> Option<(String, OriginSource)> {
    if let Some(url) = jj_origin_remote(start) {
        return Some((url, OriginSource::Jj));
    }
    git_origin_remote(start).map(|url| (url, OriginSource::Git))
}

fn jj_origin_remote(start: &Path) -> Option<String> {
    let output = Command::new("jj")
        .args(["--repository"])
        .arg(start)
        .args([
            "--ignore-working-copy",
            "--no-pager",
            "--color",
            "never",
            "git",
            "remote",
            "list",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    for line in stdout.lines() {
        let Some((name, url)) = line.split_once(' ') else {
            continue;
        };
        let url = url.trim();
        if name == "origin" && !url.is_empty() {
            return Some(url.to_owned());
        }
    }
    None
}

fn git_origin_remote(start: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["-C"])
        .arg(start)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Returns a credential-free canonical locator for one remote URL.
///
/// SSH and HTTPS remotes for the same host and path normalize to the same
/// `host/path` form. Default ports and a trailing `.git` are removed.
pub fn normalized_remote(remote: &str) -> String {
    let remote = remote.trim();
    let locator = if let Some((scheme, rest)) = remote.split_once("://") {
        let scheme = scheme.to_ascii_lowercase();
        let (authority, path) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, ""),
        };
        let path = path.split(['?', '#']).next().unwrap_or(path);
        let authority = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        let (host, port) = split_host_port(authority);
        let host = host.to_ascii_lowercase();
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let default_port = match scheme.as_str() {
            "git" => Some(9418),
            "http" => Some(80),
            "https" => Some(443),
            "ssh" => Some(22),
            _ => None,
        };
        let authority = match port {
            Some(port) if Some(port) != default_port => format!("{host}:{port}"),
            _ => host,
        };
        format!("{authority}{path}")
    } else if let Some((host, path)) = split_scp_like(remote) {
        format!("{}/{}", host.to_ascii_lowercase(), path)
    } else {
        remote.to_owned()
    };
    let locator = locator.trim_end_matches('/');
    locator.strip_suffix(".git").unwrap_or(locator).to_owned()
}

fn split_host_port(authority: &str) -> (&str, Option<u16>) {
    if let Some(rest) = authority.strip_prefix('[')
        && let Some((host, tail)) = rest.split_once(']')
    {
        let port = tail.strip_prefix(':').and_then(|value| value.parse().ok());
        return (host, port);
    }
    if let Some((host, port)) = authority.rsplit_once(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return (host, Some(port));
    }
    (authority, None)
}

fn split_scp_like(remote: &str) -> Option<(&str, &str)> {
    let remote = remote
        .rsplit_once('@')
        .map(|(_, rest)| rest)
        .unwrap_or(remote);
    if remote.starts_with('[') {
        let end = remote.find("]:")?;
        return Some((&remote[..=end], &remote[end + 2..]));
    }
    let (host, path) = remote.split_once(':')?;
    if host.contains('/') {
        return None;
    }
    Some((host, path))
}

/// Hashes a normalized repository locator into a 24-character key.
pub fn repository_key(locator: &str) -> RepositoryKey {
    let mut hasher = Sha256::new();
    hasher.update(locator.as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    RepositoryKey::new(digest[..24].to_string())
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
    repository_key(&format!("path:{}", path.display()))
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

    #[test]
    fn normalizes_ssh_and_https_remotes_to_the_same_locator() {
        let expected = "github.com/owner/repo";
        assert_eq!(normalized_remote("git@github.com:owner/repo.git"), expected);
        assert_eq!(
            normalized_remote("ssh://git@github.com:22/owner/repo.git"),
            expected
        );
        assert_eq!(
            normalized_remote("https://github.com/owner/repo.git"),
            expected
        );
        assert_eq!(
            normalized_remote("https://user:pass@GitHub.com:443/owner/repo.git"),
            expected
        );
        assert_eq!(
            normalized_remote("git://github.com:9418/owner/repo.git"),
            expected
        );
        assert_eq!(
            normalized_remote("https://github.com/owner/repo/"),
            expected
        );
        assert_eq!(
            normalized_remote("https://github.com/owner/repo.git?ref=main"),
            expected
        );
    }

    #[test]
    fn keeps_non_default_ports_in_normalized_remotes() {
        assert_eq!(
            normalized_remote("https://github.com:8443/owner/repo.git"),
            "github.com:8443/owner/repo"
        );
        assert_eq!(
            normalized_remote("ssh://git@github.com:2222/owner/repo.git"),
            "github.com:2222/owner/repo"
        );
    }

    #[test]
    fn normalizes_ipv6_remotes() {
        assert_eq!(
            normalized_remote("ssh://git@[2001:db8::1]:22/owner/repo.git"),
            "[2001:db8::1]/owner/repo"
        );
        assert_eq!(
            normalized_remote("[2001:db8::1]:owner/repo.git"),
            "[2001:db8::1]/owner/repo"
        );
        assert_eq!(
            normalized_remote("git@[2001:db8::1]:owner/repo.git"),
            "[2001:db8::1]/owner/repo"
        );
    }

    #[test]
    fn repository_key_matches_the_locator_hash() {
        assert_eq!(
            repository_key("github.com/owner/repo").as_str(),
            "620c3a937ce854b7477cb210"
        );
    }
}
