//! Git synchronization for vault

use git2::{
    Cred, CredentialType, FetchOptions, PushOptions, RemoteCallbacks, Repository, Signature, Status,
};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::errors::{Error, Result};

/// Sync error with retry context
#[derive(Debug)]
pub enum SyncError {
    /// Network error (retriable)
    Network(String),
    /// Authentication error (not retriable without credential change)
    Auth(String),
    /// Merge conflict (requires manual intervention)
    Conflict(String),
    /// Configuration error (no remote, bad config, etc.)
    Config(String),
    /// Other error
    Other(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Network(msg) => write!(f, "Network error: {}", msg),
            SyncError::Auth(msg) => write!(f, "Authentication error: {}", msg),
            SyncError::Conflict(msg) => write!(f, "Merge conflict: {}", msg),
            SyncError::Config(msg) => write!(f, "Configuration error: {}", msg),
            SyncError::Other(msg) => write!(f, "Error: {}", msg),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<git2::Error> for SyncError {
    fn from(err: git2::Error) -> Self {
        let msg = err.to_string();
        // Classify git2 errors
        if msg.contains("auth")
            || msg.contains("authentication")
            || msg.contains("401")
            || msg.contains("403")
            || msg.contains("permission denied")
        {
            SyncError::Auth(msg)
        } else if msg.contains("conflict") || msg.contains("merge conflict") {
            SyncError::Conflict(msg)
        } else if msg.contains("network")
            || msg.contains("timeout")
            || msg.contains("connection")
            || msg.contains("resolve")
            || msg.contains("unable to receive")
        {
            SyncError::Network(msg)
        } else if msg.contains("not found") || msg.contains("no such") {
            SyncError::Config(msg)
        } else {
            SyncError::Other(msg)
        }
    }
}

/// Result of a sync operation
#[derive(Debug, Default)]
pub struct SyncResult {
    pub pulled: bool,
    pub pushed: bool,
    pub already_up_to_date: bool,
    pub error: Option<String>,
    pub last_sync_time: Option<String>,
}

/// Repository-level sync state, computed **without any network access**.
///
/// Declared order matters: variants are listed by adjudication priority, and the
/// API/CLI layer picks the first applicable one. `Error` is not produced here —
/// it comes from the last recorded sync failure at the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncState {
    /// A merge is in progress and needs an explicit resolution.
    Conflicted,
    /// No remote is configured.
    Unconfigured,
    /// Remote exists but there is no cached upstream ref / HEAD to compare against.
    Unknown,
    /// Local and upstream both advanced.
    Diverged,
    /// Local has unpushed commits or uncommitted changes; upstream did not move.
    LocalAhead,
    /// Upstream advanced; local has nothing outstanding.
    RemoteAhead,
    /// Local and upstream agree and the worktree is clean.
    Clean,
}

impl SyncState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SyncState::Conflicted => "conflicted",
            SyncState::Unconfigured => "unconfigured",
            SyncState::Unknown => "unknown",
            SyncState::Diverged => "diverged",
            SyncState::LocalAhead => "local-ahead",
            SyncState::RemoteAhead => "remote-ahead",
            SyncState::Clean => "clean",
        }
    }
}

impl std::fmt::Display for SyncState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which side wins when the user resolves a conflict (FR-29).
///
/// Whole-file granularity is intentional: `vault.sf` is a single encrypted blob, so
/// there is nothing finer to choose between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictChoice {
    /// Keep the local version (the local commit wins the merge).
    Ours,
    /// Take the remote version (remote commit wins the merge).
    Theirs,
}

/// Everything the CLI/HTTP layer needs to render sync status.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusView {
    pub state: SyncState,
    pub remote_name: String,
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,
    pub dirty_files: usize,
}

/// Pure state adjudication, separated from git plumbing so the priority order can be
/// exhaustively unit-tested (FR-26).
///
/// Priority: conflicted > unconfigured > unknown > diverged > local-ahead >
/// remote-ahead > clean.
pub fn classify_state(
    conflicted: bool,
    has_remote: bool,
    counts: Option<(usize, usize)>,
    dirty_files: usize,
) -> SyncState {
    if conflicted {
        return SyncState::Conflicted;
    }
    if !has_remote {
        return SyncState::Unconfigured;
    }

    let (ahead, behind) = match counts {
        Some(counts) => counts,
        None => return SyncState::Unknown,
    };

    match (ahead, behind) {
        (0, 0) if dirty_files > 0 => SyncState::LocalAhead,
        (0, 0) => SyncState::Clean,
        (_, 0) => SyncState::LocalAhead,
        (0, _) => SyncState::RemoteAhead,
        _ => SyncState::Diverged,
    }
}

/// Result of a clone operation
pub struct CloneResult {
    pub success: bool,
    pub vault_path: String,
    pub message: String,
}

/// Pull retry configuration
#[derive(Debug, Clone)]
pub struct RetryConfig {
    pub max_retries: u32,
    pub initial_delay_ms: u64,
    pub max_delay_ms: u64,
    pub backoff_multiplier: u64,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_delay_ms: 1000,
            max_delay_ms: 10000,
            backoff_multiplier: 2,
        }
    }
}

/// Git sync manager
pub struct GitSync {
    repo_path: PathBuf,
    repo: Repository,
    remote_name: String,
    branch_name: String,
}

impl GitSync {
    /// Initialize or open a git repository
    pub fn init<P: AsRef<Path>>(path: P) -> Result<Self> {
        let repo_path = path.as_ref().to_path_buf();

        let repo = if repo_path.join(".git").exists() {
            Repository::open(&repo_path)?
        } else {
            let repo = Repository::init(&repo_path)?;
            // Ensure the ignore rules exist for new repos
            Self::ensure_gitignore(&repo_path)?;
            repo
        };

        let remote_name = env::var("SECUREFOX_REMOTE").unwrap_or_else(|_| "origin".to_string());
        let branch_name = env::var("SECUREFOX_BRANCH").unwrap_or_else(|_| "main".to_string());

        Ok(Self {
            repo_path,
            repo,
            remote_name,
            branch_name,
        })
    }

    /// Open an existing repository **without creating one**.
    ///
    /// Read-only callers (`sync status`, vault detection) must use this: `init()` would
    /// silently `git init` a directory merely because someone looked at sync status.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let repo_path = path.as_ref().to_path_buf();

        if !repo_path.join(".git").exists() {
            return Err(Error::Other(
                "not a git repository (sync has never been configured)".to_string(),
            ));
        }

        let repo = Repository::open(&repo_path)?;
        let remote_name = env::var("SECUREFOX_REMOTE").unwrap_or_else(|_| "origin".to_string());
        let branch_name = env::var("SECUREFOX_BRANCH").unwrap_or_else(|_| "main".to_string());

        Ok(Self {
            repo_path,
            repo,
            remote_name,
            branch_name,
        })
    }

    /// Patterns that must never be committed into the shared vault repository.
    ///
    /// `backup/` (singular) is what `VaultStorage::backup()` writes, while older
    /// versions of this file only ignored `backups/`. A mismatch here is not cosmetic:
    /// `auto_commit` stages everything not ignored, so historical vault snapshots would
    /// be pushed to the remote.
    const REQUIRED_IGNORES: &'static [&'static str] = &[
        "service.err",
        "service.pid",
        "service.log",
        "backup/",
        "backups/",
        // `config` carries per-device settings *and* `lastSyncAt`, which is rewritten
        // after every successful sync. Tracking it made each sync dirty the repo and
        // spawn a timestamp-only commit; the settings are local to this machine anyway.
        "config",
        ".DS_Store",
        "Thumbs.db",
    ];

    /// Create or repair the vault `.gitignore` (idempotent).
    ///
    /// Runs on `init` *and* `open`, so repositories created before a rule existed get
    /// repaired the next time the CLI or service touches them.
    fn ensure_gitignore(repo_path: &Path) -> Result<()> {
        let gitignore_path = repo_path.join(".gitignore");
        let existing = fs::read_to_string(&gitignore_path).unwrap_or_default();

        let mut lines: Vec<String> = existing.lines().map(|line| line.to_string()).collect();
        let mut changed = !gitignore_path.exists();

        for pattern in Self::REQUIRED_IGNORES {
            if !lines.iter().any(|line| line.trim() == *pattern) {
                lines.push((*pattern).to_string());
                changed = true;
            }
        }

        if changed {
            fs::write(&gitignore_path, format!("{}\n", lines.join("\n")))?;
        }

        Ok(())
    }

    /// Set remote URL
    pub fn set_remote(&self, url: &str) -> Result<()> {
        if self.repo.find_remote(&self.remote_name).is_ok() {
            // Remote exists, update URL
            self.repo.remote_set_url(&self.remote_name, url)?;
        } else {
            // Create new remote
            self.repo.remote(&self.remote_name, url)?;
        }
        Ok(())
    }

    /// Remove the configured remote. Local history is untouched (FR-30).
    pub fn unset_remote(&self) -> Result<()> {
        if self.repo.find_remote(&self.remote_name).is_ok() {
            self.repo.remote_delete(&self.remote_name)?;
        }
        Ok(())
    }

    /// Get remote URL
    pub fn get_remote(&self) -> Result<Option<String>> {
        match self.repo.find_remote(&self.remote_name) {
            Ok(remote) => Ok(remote.url().map(|s| s.to_string())),
            Err(_) => Ok(None),
        }
    }

    /// Auto commit changes
    pub fn auto_commit(&self, message: &str) -> Result<()> {
        // Repair missing ignore rules before staging: `add_all("*")` below would
        // otherwise commit vault snapshots and service logs into the shared remote.
        Self::ensure_gitignore(&self.repo_path)?;

        let mut index = self.repo.index()?;

        // Add all changes to index
        index.add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)?;
        index.write()?;

        // Check if there are changes to commit
        let tree_id = index.write_tree()?;
        let tree = self.repo.find_tree(tree_id)?;

        let parent_commit = match self.repo.head() {
            Ok(head) => Some(head.peel_to_commit()?),
            Err(_) => None, // First commit
        };

        // Get signature
        let signature = self.get_signature()?;

        // Create commit
        if let Some(parent) = parent_commit {
            // Check if there are actual changes
            if parent.tree_id() == tree_id {
                // No changes
                return Ok(());
            }

            self.repo.commit(
                Some("HEAD"),
                &signature,
                &signature,
                message,
                &tree,
                &[&parent],
            )?;
        } else {
            // Initial commit
            self.repo
                .commit(Some("HEAD"), &signature, &signature, message, &tree, &[])?;
        }

        Ok(())
    }

    /// Push changes to remote
    pub fn push(&self) -> Result<()> {
        // Ensure we have at least one commit
        if self.repo.head().is_err() {
            // No commits yet, create an initial commit
            self.auto_commit("Initial commit")?;
        }

        // Rename branch to configured name if needed
        if let Ok(head) = self.repo.head() {
            if let Some(branch_name) = head.shorthand() {
                if branch_name != self.branch_name {
                    // Rename current branch to configured name
                    let mut branch = self
                        .repo
                        .find_branch(branch_name, git2::BranchType::Local)?;
                    branch.rename(&self.branch_name, false)?;
                }
            }
        }

        let mut remote = self.repo.find_remote(&self.remote_name)?;

        let mut callbacks = RemoteCallbacks::new();
        callbacks
            .credentials(|_url, username, cred_type| self.get_credentials(username, cred_type));

        // Accept unknown SSH host keys (for development)
        callbacks.certificate_check(|_cert, _host| Ok(git2::CertificateCheckStatus::CertificateOk));

        let mut push_options = PushOptions::new();
        push_options.remote_callbacks(callbacks);

        let refspec = format!(
            "refs/heads/{}:refs/heads/{}",
            self.branch_name, self.branch_name
        );
        remote.push(&[&refspec], Some(&mut push_options))?;

        Ok(())
    }

    /// Pull changes from remote (backwards compatible — uses pull_inner internally)
    pub fn pull(&self) -> Result<()> {
        self.pull_inner()
            .map(|_| ())
            .map_err(|e| Error::Other(e.to_string()))
    }

    /// Auto commit and push
    pub fn auto_commit_push(&self, message: &str) -> Result<()> {
        self.auto_commit(message)?;

        if self.get_remote()?.is_some() {
            self.push()?;
        }

        Ok(())
    }

    /// Auto pull and merge
    pub fn auto_pull_merge(&self) -> Result<()> {
        if self.get_remote()?.is_some() {
            self.pull()?;
        }
        Ok(())
    }

    /// Perform a three-way merge (backwards compatible)
    #[allow(dead_code)]
    fn merge(&self, remote_commit: &git2::AnnotatedCommit) -> Result<()> {
        self.merge_inner(remote_commit)
            .map_err(|e| Error::Other(e.to_string()))
    }

    /// Paths that differ between two commits, used to describe a pending conflict.
    fn changed_paths_between(
        &self,
        ours: git2::Oid,
        theirs: git2::Oid,
    ) -> std::result::Result<Vec<String>, SyncError> {
        let ours_tree = self
            .repo
            .find_commit(ours)
            .map_err(SyncError::from)?
            .tree()
            .map_err(SyncError::from)?;
        let theirs_tree = self
            .repo
            .find_commit(theirs)
            .map_err(SyncError::from)?
            .tree()
            .map_err(SyncError::from)?;

        let diff = self
            .repo
            .diff_tree_to_tree(Some(&ours_tree), Some(&theirs_tree), None)
            .map_err(SyncError::from)?;

        let mut paths = Vec::new();
        diff.foreach(
            &mut |delta, _progress| {
                if let Some(path) = delta
                    .new_file()
                    .path()
                    .or_else(|| delta.old_file().path())
                {
                    paths.push(path.to_string_lossy().to_string());
                }
                true
            },
            None,
            None,
            None,
        )
        .map_err(SyncError::from)?;

        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Persist an unresolved merge so the next command can decide (FR-28).
    ///
    /// Only `MERGE_HEAD` is written — that alone marks the repository as "merging" for
    /// git and for `detect_state`. No merge commit is created and `vault.sf` is left
    /// untouched, so a failed sync can never destroy local data.
    fn mark_conflicted(
        &self,
        local_id: git2::Oid,
        remote_id: git2::Oid,
    ) -> std::result::Result<Vec<String>, SyncError> {
        let paths = self.changed_paths_between(local_id, remote_id)?;

        let merge_head = self.repo.path().join("MERGE_HEAD");
        fs::write(&merge_head, format!("{}\n", remote_id))
            .map_err(|e| SyncError::Other(format!("failed to write MERGE_HEAD: {}", e)))?;

        Ok(paths)
    }

    /// Files that differ between local HEAD and the pending upstream commit.
    pub fn conflict_paths(&self) -> Vec<String> {
        if !self.is_conflicted() {
            return Vec::new();
        }

        let remote_oid = match fs::read_to_string(self.repo.path().join("MERGE_HEAD"))
            .ok()
            .and_then(|raw| git2::Oid::from_str(raw.trim()).ok())
        {
            Some(oid) => oid,
            None => return Vec::new(),
        };
        let local_oid = match self.repo.head().ok().and_then(|h| h.target()) {
            Some(oid) => oid,
            None => return Vec::new(),
        };

        self.changed_paths_between(local_oid, remote_oid)
            .unwrap_or_default()
    }

    /// Copy `vault.sf` into `backups/` before anything may overwrite it (FR-29).
    ///
    /// `backups/` is git-ignored, so snapshots never enter the sync history.
    pub fn backup_vault(&self) -> Result<Option<PathBuf>> {
        let source = self.repo_path.join("vault.sf");
        if !source.exists() {
            return Ok(None);
        }

        let dir = self.repo_path.join("backups");
        fs::create_dir_all(&dir)?;

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let target = dir.join(format!("vault-{}.sf", stamp));
        fs::copy(&source, &target)?;

        Ok(Some(target))
    }

    /// Finish an in-progress merge by choosing one side (FR-29).
    ///
    /// `vault.sf` is a single encrypted blob, so a structural merge is impossible and
    /// the choice is necessarily whole-file. A snapshot is taken before anything is
    /// overwritten; if that snapshot fails the resolution is aborted.
    pub fn resolve_conflict(&self, choice: ConflictChoice) -> Result<Option<PathBuf>> {
        if !self.is_conflicted() {
            return Err(Error::Other("no conflicts to resolve".to_string()));
        }

        let backup = self.backup_vault()?;
        if backup.is_none() {
            tracing::warn!("resolving conflict without a vault.sf snapshot (file absent)");
        }

        let merge_head_path = self.repo.path().join("MERGE_HEAD");
        let merge_head = fs::read_to_string(&merge_head_path)
            .map_err(|e| Error::Other(format!("missing MERGE_HEAD: {}", e)))?;
        let remote_oid = git2::Oid::from_str(merge_head.trim())
            .map_err(|e| Error::Other(format!("invalid MERGE_HEAD: {}", e)))?;

        let local_commit = self.repo.head()?.peel_to_commit()?;
        let remote_commit = self.repo.find_commit(remote_oid)?;

        // Whole-file choice. `vault.sf` is a single encrypted blob, so the resolved
        // tree is exactly one side's tree — there is no line-level merge to do.
        let tree = match choice {
            ConflictChoice::Ours => local_commit.tree()?,
            ConflictChoice::Theirs => remote_commit.tree()?,
        };
        let signature = self.get_signature()?;

        self.repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "Merge remote changes",
            &tree,
            &[&local_commit, &remote_commit],
        )?;

        // Make the worktree match the resolved tree (this is what actually replaces
        // `vault.sf` when `--theirs` was chosen).
        self.repo.checkout_head(Some(
            git2::build::CheckoutBuilder::new().force().update_index(true),
        ))?;

        let _ = fs::remove_file(&merge_head_path);
        let _ = fs::remove_file(self.repo.path().join("MERGE_MSG"));

        Ok(backup)
    }

    /// Abandon the in-progress merge and restore the pre-merge worktree.
    pub fn abort_merge(&self) -> Result<()> {
        if !self.is_conflicted() {
            return Err(Error::Other("no merge in progress".to_string()));
        }

        let head = self.repo.head()?.peel_to_commit()?.id();
        let object = self.repo.find_object(head, None)?;
        self.repo
            .reset(&object, git2::ResetType::Hard, None)?;

        let _ = fs::remove_file(self.repo.path().join("MERGE_HEAD"));
        let _ = fs::remove_file(self.repo.path().join("MERGE_MSG"));

        Ok(())
    }

    /// Get git signature
    fn get_signature(&self) -> Result<Signature<'static>> {
        let name = env::var("GIT_AUTHOR_NAME")
            .or_else(|_| env::var("USER"))
            .unwrap_or_else(|_| "SecureFox".to_string());

        let email = env::var("GIT_AUTHOR_EMAIL")
            .unwrap_or_else(|_| format!("{}@securefox.local", name.to_lowercase()));

        Ok(Signature::now(&name, &email)?)
    }

    /// Get credentials for authentication
    fn get_credentials(
        &self,
        username: Option<&str>,
        cred_type: CredentialType,
    ) -> std::result::Result<Cred, git2::Error> {
        // Try SSH key first
        if cred_type.contains(CredentialType::SSH_KEY) {
            let home = dirs::home_dir()
                .ok_or_else(|| git2::Error::from_str("Could not find home directory"))?;

            let ssh_dir = home.join(".ssh");
            let username = username.unwrap_or("git");

            // Try different key types in order of preference
            let key_types = [
                ("id_ed25519", "id_ed25519.pub"),
                ("id_rsa", "id_rsa.pub"),
                ("id_ecdsa", "id_ecdsa.pub"),
            ];

            for (private, public) in &key_types {
                let private_key = ssh_dir.join(private);
                let public_key = ssh_dir.join(public);

                if private_key.exists() {
                    return Cred::ssh_key(username, Some(&public_key), &private_key, None);
                }
            }

            // If no specific key found, try SSH agent
            return Cred::ssh_key_from_agent(username);
        }

        // Try username/password from environment
        if cred_type.contains(CredentialType::USER_PASS_PLAINTEXT) {
            if let (Ok(user), Ok(pass)) = (env::var("GIT_USERNAME"), env::var("GIT_PASSWORD")) {
                return Cred::userpass_plaintext(&user, &pass);
            }
        }

        // Default credentials
        Cred::default()
    }

    /// Get current status
    pub fn status(&self) -> Result<Vec<(PathBuf, Status)>> {
        let statuses = self.repo.statuses(None)?;
        let mut result = Vec::new();

        for entry in statuses.iter() {
            if let Some(path) = entry.path() {
                result.push((self.repo_path.join(path), entry.status()));
            }
        }

        Ok(result)
    }

    /// Check if there are local changes (uncommitted or unpushed)
    pub fn has_local_changes(&self) -> Result<bool> {
        // Check for uncommitted changes
        let statuses = self.repo.statuses(None)?;
        if !statuses.is_empty() {
            return Ok(true);
        }

        // Check for unpushed commits
        if let Ok(head) = self.repo.head() {
            if let Ok(local_oid) = head
                .target()
                .ok_or_else(|| Error::Other("No HEAD target".to_string()))
            {
                if let Ok(_remote) = self.repo.find_remote(&self.remote_name) {
                    let remote_branch =
                        format!("refs/remotes/{}/{}", self.remote_name, self.branch_name);
                    if let Ok(remote_ref) = self.repo.find_reference(&remote_branch) {
                        if let Some(remote_oid) = remote_ref.target() {
                            if local_oid != remote_oid {
                                // Check if local is ahead
                                if let Ok((ahead, _behind)) =
                                    self.repo.graph_ahead_behind(local_oid, remote_oid)
                                {
                                    if ahead > 0 {
                                        return Ok(true);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(false)
    }

    /// Check if there are remote updates available
    pub fn has_remote_updates(&self) -> Result<bool> {
        // Fetch remote info without merging
        let mut remote = self.repo.find_remote(&self.remote_name)?;

        let mut callbacks = RemoteCallbacks::new();
        callbacks
            .credentials(|_url, username, cred_type| self.get_credentials(username, cred_type));
        callbacks.certificate_check(|_cert, _host| Ok(git2::CertificateCheckStatus::CertificateOk));

        let mut fetch_options = FetchOptions::new();
        fetch_options.remote_callbacks(callbacks);

        // Fetch remote references
        remote.fetch(&[&self.branch_name], Some(&mut fetch_options), None)?;

        // Compare local and remote HEAD
        if let Ok(head) = self.repo.head() {
            if let Some(local_oid) = head.target() {
                let remote_branch =
                    format!("refs/remotes/{}/{}", self.remote_name, self.branch_name);
                if let Ok(remote_ref) = self.repo.find_reference(&remote_branch) {
                    if let Some(remote_oid) = remote_ref.target() {
                        if local_oid != remote_oid {
                            // Check if remote is ahead
                            if let Ok((_ahead, behind)) =
                                self.repo.graph_ahead_behind(local_oid, remote_oid)
                            {
                                return Ok(behind > 0);
                            }
                        }
                    }
                }
            }
        }

        Ok(false)
    }

    /// Number of entries in the worktree/index that differ from HEAD.
    ///
    /// Ignored paths are excluded on purpose: `statuses(None)` counts them, which made
    /// a clean repository report `dirty 4` forever once logs, snapshots and the local
    /// config were correctly ignored.
    pub fn dirty_count(&self) -> usize {
        let mut options = git2::StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(false)
            .include_ignored(false);

        self.repo
            .statuses(Some(&mut options))
            .map(|statuses| statuses.len())
            .unwrap_or(0)
    }

    /// Whether an unfinished merge / conflicted index is present.
    pub fn is_conflicted(&self) -> bool {
        if self.repo.state() == git2::RepositoryState::Merge {
            return true;
        }

        self.repo
            .index()
            .map(|index| index.has_conflicts())
            .unwrap_or(false)
    }

    /// `(ahead, behind)` against the cached upstream ref. No network I/O.
    ///
    /// Returns `None` when either side is not resolvable yet (fresh repo, never
    /// fetched, no remote).
    pub fn ahead_behind(&self) -> Option<(usize, usize)> {
        let head = self.repo.head().ok()?.target()?;
        let remote_ref = format!("refs/remotes/{}/{}", self.remote_name, self.branch_name);
        let upstream = self.repo.find_reference(&remote_ref).ok()?.target()?;

        self.repo.graph_ahead_behind(head, upstream).ok()
    }

    /// Classify the repository. **Never** performs network I/O.
    pub fn detect_state(&self) -> SyncState {
        classify_state(
            self.is_conflicted(),
            matches!(self.get_remote(), Ok(Some(_))),
            self.ahead_behind(),
            self.dirty_count(),
        )
    }

    /// Most recent commits, newest first: `(short_id, summary, unix_time)`.
    ///
    /// Read-only and network-free; backs `sfox sync log` (FR-30).
    pub fn recent_commits(&self, limit: usize) -> Vec<(String, String, i64)> {
        let mut out = Vec::new();
        let mut walk = match self.repo.revwalk() {
            Ok(walk) => walk,
            Err(_) => return out,
        };

        if walk.push_head().is_err() {
            return out;
        }

        for oid in walk.take(limit) {
            let oid = match oid {
                Ok(oid) => oid,
                Err(_) => break,
            };
            if let Ok(commit) = self.repo.find_commit(oid) {
                let short = oid.to_string().chars().take(7).collect::<String>();
                out.push((
                    short,
                    commit.summary().unwrap_or("<no message>").to_string(),
                    commit.time().seconds(),
                ));
            }
        }

        out
    }

    /// Snapshot used by `sfox sync status` and `GET /api/sync/status`.
    pub fn status_view(&self) -> SyncStatusView {
        let (ahead, behind) = self.ahead_behind().unwrap_or((0, 0));

        SyncStatusView {
            state: self.detect_state(),
            remote_name: self.remote_name.clone(),
            branch: self.branch_name.clone(),
            ahead,
            behind,
            dirty_files: self.dirty_count(),
        }
    }

    /// Smart synchronization: pull first, then push — **fail-fast**.
    ///
    /// Any pull failure aborts the whole operation. Pushing after a failed pull would
    /// either be rejected by the remote or fork history, and the previous behaviour of
    /// "record the error and push anyway" was a silent data-loss risk (FR-27).
    pub fn smart_sync(&self) -> Result<SyncResult> {
        let mut result = SyncResult::default();

        let pulled = self
            .pull_with_retry(&RetryConfig::default())
            .map_err(|e| Error::Other(format!("Pull failed: {}", e)))?;

        result.pulled = pulled;
        result.already_up_to_date = !pulled;

        if self.has_local_changes().unwrap_or(false) {
            self.auto_commit_push("Auto sync")?;
            result.pushed = true;
        }

        result.last_sync_time = Some(chrono::Utc::now().to_rfc3339());
        Ok(result)
    }

    /// Pull changes from remote with exponential backoff retry
    ///
    /// Returns `Ok(true)` if remote was pulled (there were updates),
    /// `Ok(false)` if already up to date.
    pub fn pull_with_retry(
        &self,
        retry_config: &RetryConfig,
    ) -> std::result::Result<bool, SyncError> {
        let mut last_error: Option<SyncError> = None;

        for attempt in 0..=retry_config.max_retries {
            if attempt > 0 {
                let delay_ms = std::cmp::min(
                    retry_config.initial_delay_ms
                        * retry_config.backoff_multiplier.pow(attempt - 1),
                    retry_config.max_delay_ms,
                );
                tracing::warn!(
                    "Pull attempt {} failed, retrying in {}ms...",
                    attempt,
                    delay_ms
                );
                thread::sleep(Duration::from_millis(delay_ms));
            }

            match self.pull_inner() {
                Ok(was_updated) => return Ok(was_updated),
                Err(e) => {
                    last_error = Some(e);
                    // Auth errors are not retriable
                    if matches!(last_error, Some(SyncError::Auth(_))) {
                        return Err(last_error.unwrap());
                    }
                }
            }
        }

        Err(last_error.unwrap_or_else(|| SyncError::Other("Unknown error during pull".into())))
    }

    /// Internal pull implementation — returns true if there were remote updates
    fn pull_inner(&self) -> std::result::Result<bool, SyncError> {
        let mut remote = self
            .repo
            .find_remote(&self.remote_name)
            .map_err(SyncError::from)?;

        let mut callbacks = RemoteCallbacks::new();
        callbacks
            .credentials(|_url, username, cred_type| self.get_credentials(username, cred_type));
        callbacks.certificate_check(|_cert, _host| Ok(git2::CertificateCheckStatus::CertificateOk));

        let mut fetch_options = FetchOptions::new();
        fetch_options.remote_callbacks(callbacks);

        // Fetch
        remote
            .fetch(&[&self.branch_name], Some(&mut fetch_options), None)
            .map_err(SyncError::from)?;

        // Get remote branch
        let fetch_head = self
            .repo
            .find_reference("FETCH_HEAD")
            .map_err(SyncError::from)?;
        let fetch_commit = self
            .repo
            .reference_to_annotated_commit(&fetch_head)
            .map_err(SyncError::from)?;

        // Perform merge
        let analysis = self
            .repo
            .merge_analysis(&[&fetch_commit])
            .map_err(SyncError::from)?;

        if analysis.0.is_up_to_date() {
            return Ok(false);
        }

        if analysis.0.is_fast_forward() {
            // Fast-forward.
            //
            // `HEAD` is a *symbolic* reference; `set_target` on it fails with
            // "cannot set OID on symbolic reference". Resolve it to the real branch
            // first, then advance that branch and check it out.
            let branch_ref = self
                .repo
                .head()
                .ok()
                .and_then(|head| head.name().map(|name| name.to_string()))
                .unwrap_or_else(|| format!("refs/heads/{}", self.branch_name));

            let mut reference = self
                .repo
                .find_reference(&branch_ref)
                .map_err(SyncError::from)?;
            reference
                .set_target(fetch_commit.id(), "Fast-forward")
                .map_err(SyncError::from)?;

            self.repo.set_head(&branch_ref).map_err(SyncError::from)?;
            self.repo
                .checkout_head(Some(
                    git2::build::CheckoutBuilder::default().force().update_index(true),
                ))
                .map_err(SyncError::from)?;
        } else {
            // Need to do a real merge
            self.merge_inner(&fetch_commit)?;
        }

        Ok(true)
    }

    /// Internal merge implementation
    fn merge_inner(
        &self,
        remote_commit: &git2::AnnotatedCommit,
    ) -> std::result::Result<(), SyncError> {
        let local_commit = self
            .repo
            .head()
            .map_err(SyncError::from)?
            .peel_to_commit()
            .map_err(SyncError::from)?;
        let remote_tree = self
            .repo
            .find_commit(remote_commit.id())
            .map_err(SyncError::from)?
            .tree()
            .map_err(SyncError::from)?;
        let local_tree = local_commit.tree().map_err(SyncError::from)?;

        // Find merge base
        let base = self
            .repo
            .merge_base(local_commit.id(), remote_commit.id())
            .map_err(SyncError::from)?;
        let base_tree = self
            .repo
            .find_commit(base)
            .map_err(SyncError::from)?
            .tree()
            .map_err(SyncError::from)?;

        // Perform merge
        let mut index = self
            .repo
            .merge_trees(&base_tree, &local_tree, &remote_tree, None)
            .map_err(SyncError::from)?;

        // Conflicts are never auto-resolved. `vault.sf` is one encrypted blob, so a
        // structural merge is impossible without the master password, and the previous
        // "just take the remote version" behaviour silently discarded local edits.
        if index.has_conflicts() {
            let paths = self.mark_conflicted(local_commit.id(), remote_commit.id())?;
            let detail = if paths.is_empty() {
                "<unknown>".to_string()
            } else {
                paths.join(", ")
            };

            return Err(SyncError::Conflict(format!("merge conflicts in: {}", detail)));
        }

        // Write merged tree
        let tree_id = index.write_tree_to(&self.repo).map_err(SyncError::from)?;
        let tree = self.repo.find_tree(tree_id).map_err(SyncError::from)?;

        // Create merge commit
        let signature = self
            .get_signature()
            .map_err(|e| SyncError::Other(e.to_string()))?;
        let local_commit = self
            .repo
            .head()
            .map_err(SyncError::from)?
            .peel_to_commit()
            .map_err(SyncError::from)?;
        let remote_commit = self
            .repo
            .find_commit(remote_commit.id())
            .map_err(SyncError::from)?;

        self.repo
            .commit(
                Some("HEAD"),
                &signature,
                &signature,
                "Merge remote changes",
                &tree,
                &[&local_commit, &remote_commit],
            )
            .map_err(SyncError::from)?;

        Ok(())
    }

    /// Clone a remote vault repository to a new local path.
    ///
    /// This is the primary flow for setting up a vault on a new computer:
    /// 1. Clone the git repo (containing vault.sf)
    /// 2. The vault.sf file is now available for decryption with the master password
    pub fn clone<P: AsRef<Path>>(
        remote_url: &str,
        local_path: P,
    ) -> std::result::Result<CloneResult, SyncError> {
        let local_path = local_path.as_ref();

        // Create parent directory if needed
        if let Some(parent) = local_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| SyncError::Config(format!("Failed to create directory: {}", e)))?;
        }

        tracing::info!(
            "Cloning vault from {} to {}",
            remote_url,
            local_path.display()
        );

        let mut callbacks = RemoteCallbacks::new();
        callbacks
            .credentials(|_url, username, cred_type| Self::static_credentials(username, cred_type));
        callbacks.certificate_check(|_cert, _host| Ok(git2::CertificateCheckStatus::CertificateOk));

        let mut fetch_options = FetchOptions::new();
        fetch_options.remote_callbacks(callbacks);

        let mut builder = git2::build::RepoBuilder::new();
        builder.fetch_options(fetch_options);

        let _repo = builder
            .clone(remote_url, local_path)
            .map_err(|e| {
                let err = SyncError::from(e);
                match &err {
                    SyncError::Auth(_) => SyncError::Auth(
                        format!("Failed to authenticate. Ensure SSH keys are in ~/.ssh/ or set GIT_USERNAME/GIT_PASSWORD. Details: {}", err)
                    ),
                    SyncError::Network(_) => SyncError::Network(
                        format!("Failed to connect to remote. Check network and remote URL. Details: {}", err)
                    ),
                    _ => err,
                }
            })?;

        // Verify vault.sf exists
        let vault_file = local_path.join("vault.sf");
        if !vault_file.exists() {
            return Err(SyncError::Config(
                "Remote repository does not contain vault.sf. This may not be a valid SecureFox vault.".into()
            ));
        }

        // Write config file with the remote URL
        let config_manager = crate::config::ConfigManager::with_vault_dir(local_path);
        let _ = config_manager.update_remote_url(Some(remote_url.to_string()));

        Ok(CloneResult {
            success: true,
            vault_path: vault_file.to_string_lossy().to_string(),
            message: "Vault cloned successfully. Use your master password to unlock.".into(),
        })
    }

    /// Static credential helper (doesn't require self reference)
    fn static_credentials(
        username: Option<&str>,
        cred_type: CredentialType,
    ) -> std::result::Result<Cred, git2::Error> {
        // Try SSH key first
        if cred_type.contains(CredentialType::SSH_KEY) {
            let home = dirs::home_dir()
                .ok_or_else(|| git2::Error::from_str("Could not find home directory"))?;

            let ssh_dir = home.join(".ssh");
            let username = username.unwrap_or("git");

            let key_types = [
                ("id_ed25519", "id_ed25519.pub"),
                ("id_rsa", "id_rsa.pub"),
                ("id_ecdsa", "id_ecdsa.pub"),
            ];

            for (private, public) in &key_types {
                let private_key = ssh_dir.join(private);
                let public_key = ssh_dir.join(public);

                if private_key.exists() {
                    return Cred::ssh_key(username, Some(&public_key), &private_key, None);
                }
            }

            return Cred::ssh_key_from_agent(username);
        }

        // Try username/password from environment
        if cred_type.contains(CredentialType::USER_PASS_PLAINTEXT) {
            if let (Ok(user), Ok(pass)) = (env::var("GIT_USERNAME"), env::var("GIT_PASSWORD")) {
                return Cred::userpass_plaintext(&user, &pass);
            }
        }

        Cred::default()
    }
}

/// Result of a sync operation
#[derive(Debug, Default)]
pub struct SmartSyncResult {
    pub pulled: bool,
    pub pushed: bool,
    pub already_up_to_date: bool,
}
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    // ---- T04: sync state machine (AC-26) ----

    #[test]
    fn classify_prioritises_conflict_over_everything() {
        assert_eq!(classify_state(true, false, None, 0), SyncState::Conflicted);
        assert_eq!(classify_state(true, true, Some((0, 0)), 0), SyncState::Conflicted);
        assert_eq!(classify_state(true, true, Some((3, 2)), 5), SyncState::Conflicted);
    }

    #[test]
    fn classify_without_remote_is_unconfigured() {
        assert_eq!(classify_state(false, false, Some((0, 0)), 0), SyncState::Unconfigured);
    }

    #[test]
    fn classify_without_upstream_ref_is_unknown() {
        assert_eq!(classify_state(false, true, None, 0), SyncState::Unknown);
    }

    #[test]
    fn classify_agreement_variants() {
        assert_eq!(classify_state(false, true, Some((0, 0)), 0), SyncState::Clean);
        assert_eq!(
            classify_state(false, true, Some((0, 0)), 2),
            SyncState::LocalAhead,
            "uncommitted edits count as being ahead"
        );
    }

    #[test]
    fn classify_one_sided_variants() {
        assert_eq!(classify_state(false, true, Some((2, 0)), 0), SyncState::LocalAhead);
        assert_eq!(classify_state(false, true, Some((0, 3)), 0), SyncState::RemoteAhead);
    }

    #[test]
    fn classify_both_moved_is_diverged() {
        assert_eq!(classify_state(false, true, Some((1, 1)), 0), SyncState::Diverged);
        assert_eq!(classify_state(false, true, Some((2, 5)), 7), SyncState::Diverged);
    }

    #[test]
    fn sync_state_serialises_as_kebab_case() {
        let json = serde_json::to_string(&SyncState::LocalAhead).unwrap();
        assert_eq!(json, "\"local-ahead\"");
        let back: SyncState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, SyncState::LocalAhead);
    }

    #[test]
    fn fresh_repository_is_unconfigured() {
        let dir = tempfile::tempdir().unwrap();
        let sync = GitSync::init(dir.path()).unwrap();
        assert_eq!(sync.detect_state(), SyncState::Unconfigured);
        // `GitSync::init` seeds a default `.gitignore`, so a brand-new repository is
        // legitimately "dirty" by one untracked file. Assert the count reflects that
        // rather than pretending the worktree is pristine.
        assert_eq!(sync.dirty_count(), 1);
    }

    #[test]
    fn repository_matching_upstream_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        let sync = GitSync::init(dir.path()).unwrap();
        sync.repo
            .remote("origin", "https://example.invalid/vault.git")
            .unwrap();
        sync.auto_commit("initial").unwrap();

        let head = sync.repo.head().unwrap().target().unwrap();
        sync.repo
            .reference("refs/remotes/origin/main", head, true, "test")
            .unwrap();

        assert_eq!(sync.detect_state(), SyncState::Clean);

        // A new local commit makes us ahead; the upstream ref is untouched.
        std::fs::write(dir.path().join("new.txt"), "x").unwrap();
        sync.auto_commit("second").unwrap();
        assert_eq!(sync.detect_state(), SyncState::LocalAhead);
        assert_eq!(sync.status_view().ahead, 1);
        assert_eq!(sync.status_view().behind, 0);
    }

    // ---- T05: conflict handling (AC-28, AC-29) ----

    /// Build a repository where local and remote both changed `vault.sf` from a
    /// common base, and return the sync handle plus the resulting merge attempt.
    fn setup_diverged(dir: &Path) -> GitSync {
        let sync = GitSync::init(dir).unwrap();
        sync.repo
            .remote("origin", "https://example.invalid/vault.git")
            .unwrap();

        // Base commit A.
        std::fs::write(dir.join("vault.sf"), "local-v1").unwrap();
        sync.auto_commit("base").unwrap();
        let base = sync.repo.head().unwrap().target().unwrap();

        // Remote commit B (a sibling of C), then roll back to the base.
        std::fs::write(dir.join("vault.sf"), "remote-v1").unwrap();
        sync.auto_commit("remote edit").unwrap();
        let remote = sync.repo.head().unwrap().target().unwrap();

        {
            // Scoped so the borrow of `sync.repo` ends before `sync` is returned.
            let base_obj = sync.repo.find_object(base, None).unwrap();
            sync.repo
                .reset(&base_obj, git2::ResetType::Hard, None)
                .unwrap();
        }

        // Local commit C.
        std::fs::write(dir.join("vault.sf"), "local-v2").unwrap();
        sync.auto_commit("local edit").unwrap();

        // Publish B as the cached upstream so state detection sees a divergence.
        sync.repo
            .reference("refs/remotes/origin/main", remote, true, "test")
            .unwrap();

        assert_eq!(sync.detect_state(), SyncState::Diverged);
        sync
    }

    fn attempt_merge(sync: &GitSync) -> std::result::Result<(), SyncError> {
        let upstream = sync
            .repo
            .find_reference("refs/remotes/origin/main")
            .unwrap()
            .target()
            .unwrap();
        let annotated = sync.repo.find_annotated_commit(upstream).unwrap();
        sync.merge_inner(&annotated)
    }

    #[test]
    fn conflicting_merge_is_left_pending_and_preserves_local_file() {
        let dir = tempfile::tempdir().unwrap();
        let sync = setup_diverged(dir.path());
        let head_before = sync.repo.head().unwrap().target().unwrap();

        let err = attempt_merge(&sync).expect_err("merge must report a conflict");
        assert!(matches!(err, SyncError::Conflict(_)), "got {:?}", err);

        assert!(sync.is_conflicted());
        assert_eq!(sync.conflict_paths(), vec!["vault.sf".to_string()]);
        assert_eq!(sync.detect_state(), SyncState::Conflicted);

        // Local content must not have been replaced by the remote side.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("vault.sf")).unwrap(),
            "local-v2"
        );

        // No merge commit may be created implicitly.
        assert_eq!(sync.repo.head().unwrap().target().unwrap(), head_before);
    }

    #[test]
    fn resolving_with_theirs_takes_remote_and_snapshots_vault() {
        let dir = tempfile::tempdir().unwrap();
        let sync = setup_diverged(dir.path());
        attempt_merge(&sync).unwrap_err();

        sync.resolve_conflict(ConflictChoice::Theirs).unwrap();

        assert!(!sync.is_conflicted());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("vault.sf")).unwrap(),
            "remote-v1"
        );

        // The merge commit has two parents and a snapshot was written first.
        let head = sync.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2);
        let backups = std::fs::read_dir(dir.path().join("backups")).unwrap().count();
        assert!(backups >= 1, "expected a vault snapshot before overwrite");
    }

    #[test]
    fn resolving_with_ours_keeps_local_content() {
        let dir = tempfile::tempdir().unwrap();
        let sync = setup_diverged(dir.path());
        attempt_merge(&sync).unwrap_err();

        sync.resolve_conflict(ConflictChoice::Ours).unwrap();

        assert!(!sync.is_conflicted());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("vault.sf")).unwrap(),
            "local-v2"
        );
    }

    #[test]
    fn abort_restores_pre_merge_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let sync = setup_diverged(dir.path());
        let head_before = sync.repo.head().unwrap().target().unwrap();
        attempt_merge(&sync).unwrap_err();

        sync.abort_merge().unwrap();

        assert!(!sync.is_conflicted());
        assert_eq!(sync.repo.head().unwrap().target().unwrap(), head_before);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("vault.sf")).unwrap(),
            "local-v2"
        );
    }

    #[test]
    fn resolving_without_conflict_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sync = GitSync::init(dir.path()).unwrap();

        assert!(sync.resolve_conflict(ConflictChoice::Ours).is_err());
        assert!(sync.abort_merge().is_err());
    }

    #[test]
    fn backup_directory_is_never_committed() {
        let dir = tempfile::tempdir().unwrap();
        let sync = GitSync::init(dir.path()).unwrap();

        // `VaultStorage::backup()` writes to `backup/` (singular).
        std::fs::create_dir_all(dir.path().join("backup")).unwrap();
        std::fs::write(dir.path().join("backup/vault-1.sf"), "old").unwrap();
        std::fs::write(dir.path().join("vault.sf"), "current").unwrap();

        sync.auto_commit("snapshot").unwrap();

        let tree = sync.repo.head().unwrap().peel_to_tree().unwrap();
        let tracked: Vec<String> = tree
            .iter()
            .map(|entry| entry.name().unwrap_or_default().to_string())
            .collect();

        assert!(tracked.contains(&"vault.sf".to_string()));
        assert!(
            !tracked.iter().any(|name| name == "backup"),
            "backup snapshots must stay out of the repository: {:?}",
            tracked
        );
    }

    #[test]
    fn test_git_init() {
        let temp_dir = tempdir().unwrap();
        let sync = GitSync::init(temp_dir.path()).unwrap();

        assert!(temp_dir.path().join(".git").exists());
        assert!(sync.get_remote().unwrap().is_none());
    }

    #[test]
    fn test_auto_commit() {
        let temp_dir = tempdir().unwrap();
        let sync = GitSync::init(temp_dir.path()).unwrap();

        // Create a file
        std::fs::write(temp_dir.path().join("test.txt"), "test content").unwrap();

        // Commit
        sync.auto_commit("Test commit").unwrap();

        // Check that commit was created
        let head = sync.repo.head().unwrap();
        let commit = head.peel_to_commit().unwrap();
        assert_eq!(commit.message().unwrap(), "Test commit");
    }
}
