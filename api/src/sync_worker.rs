//! Debounced, single-flight background git push (FR-13).
//!
//! Vault mutations return as soon as the encrypted file is on disk; the commit/push
//! that follows is queued here. Bursts of writes inside one debounce window collapse
//! into a single commit, and because there is exactly one worker the git operations
//! can never interleave.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// How long the worker waits for additional triggers before committing.
pub const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);

/// Outcome of one background push attempt.
#[derive(Debug, Clone)]
pub enum PushOutcome {
    Ok,
    Failed(String),
}

fn run_push(vault_path: &PathBuf, message: &str) -> PushOutcome {
    #[cfg(feature = "git")]
    {
        use securefox_core::git_sync::GitSync;

        let sync = match GitSync::init(vault_path) {
            Ok(sync) => sync,
            Err(e) => return PushOutcome::Failed(e.to_string()),
        };

        // A conflicted repository must never be auto-committed: that would bury the
        // pending decision (FR-28).
        if sync.is_conflicted() {
            return PushOutcome::Failed("repository has unresolved conflicts".to_string());
        }

        if sync.get_remote().ok().flatten().is_none() {
            // Nothing to push to; still commit locally so history stays meaningful.
            return match sync.auto_commit(message) {
                Ok(()) => PushOutcome::Ok,
                Err(e) => PushOutcome::Failed(e.to_string()),
            };
        }

        match sync.auto_commit_push(message) {
            Ok(()) => PushOutcome::Ok,
            Err(e) => PushOutcome::Failed(e.to_string()),
        }
    }

    #[cfg(not(feature = "git"))]
    {
        let _ = (vault_path, message);
        PushOutcome::Failed("git feature not enabled".to_string())
    }
}

/// Drain triggers until the channel closes, committing once per debounce window.
pub async fn run_loop(
    vault_path: PathBuf,
    mut rx: UnboundedReceiver<String>,
    last_error: Arc<RwLock<Option<String>>>,
) {
    while let Some(first) = rx.recv().await {
        // Coalesce everything that arrives during the window into one commit.
        let mut message = first;
        tokio::time::sleep(DEBOUNCE_WINDOW).await;
        while let Ok(next) = rx.try_recv() {
            message = next;
        }

        // Git I/O is blocking; keep it off the async worker threads.
        let path = vault_path.clone();
        let outcome = tokio::task::spawn_blocking(move || run_push(&path, &message))
            .await
            .unwrap_or_else(|e| PushOutcome::Failed(format!("push task panicked: {e}")));

        match outcome {
            PushOutcome::Ok => {
                *last_error.write() = None;
                let manager =
                    securefox_core::config::ConfigManager::with_vault_dir(&vault_path);
                let _ = manager.update_last_sync_at(chrono::Utc::now());
            }
            PushOutcome::Failed(error) => {
                tracing::warn!("background push failed: {}", error);
                *last_error.write() = Some(error);
            }
        }
    }
}

/// Handle used by `AppState` to enqueue a push.
pub fn channel() -> (UnboundedSender<String>, UnboundedReceiver<String>) {
    tokio::sync::mpsc::unbounded_channel()
}
