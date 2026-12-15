use parking_lot::{Mutex, RwLock};
use securefox_core::{models::Vault, storage::VaultStorage};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::models::Session;

/// Consecutive failed unlocks tolerated before the client is locked out.
pub const MAX_UNLOCK_FAILURES: u32 = 5;

/// How long a client stays locked out after `MAX_UNLOCK_FAILURES`.
pub const UNLOCK_LOCKOUT: Duration = Duration::from_secs(60);

/// Sliding record of failed unlock attempts for one client key.
#[derive(Debug, Default, Clone)]
pub struct FailureWindow {
    pub failures: u32,
    pub locked_until: Option<Instant>,
}

#[derive(Clone)]
pub struct AppState {
    pub vault_path: PathBuf,
    pub vault: Arc<RwLock<Option<Vault>>>,
    pub sessions: Arc<RwLock<HashMap<String, Session>>>,
    pub unlock_timeout: Duration,
    /// Per-client failed unlock counters, enforced server-side (FR-14).
    pub unlock_failures: Arc<RwLock<HashMap<String, FailureWindow>>>,
    /// Set when the previous sync attempt failed, surfaced via status (FR-26).
    pub last_sync_error: Arc<RwLock<Option<String>>>,
    /// When the pre-write alignment last probed the remote (FR-32 throttle).
    pub last_align_check: Arc<RwLock<Option<Instant>>>,

    /// Minimum interval between pre-write remote probes.
    ///
    /// Without it every single write would fetch, turning a local snapshot into a
    /// network round-trip. 15s keeps the divergence window smaller than the time it
    /// takes a human to make two conflicting edits on two devices.
    pub align_min_interval: Duration,
    /// Enqueue point for the debounced background push worker (FR-13).
    pub push_tx: tokio::sync::mpsc::UnboundedSender<String>,
    /// Receiving end, taken exactly once when the worker starts.
    push_rx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>>,

    /// Live audit runs: a task id -> event fan-out. Subscribers (the WebSocket) join
    /// late and still receive everything emitted after they joined.
    pub audit_tasks: Arc<RwLock<HashMap<String, tokio::sync::broadcast::Sender<serde_json::Value>>>>,
    /// Cooperative cancel flag per task, checked between HIBP lookups.
    pub audit_cancel: Arc<RwLock<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>>,
    /// One-shot WebSocket tickets. A ticket is bound to one task, expires after
    /// `WS_TICKET_TTL`, and is consumed on first use so it never appears twice in logs.
    pub ws_tickets: Arc<RwLock<HashMap<String, WsTicket>>>,
}

/// How long a WebSocket ticket stays redeemable.
pub const WS_TICKET_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct WsTicket {
    pub task_id: String,
    pub expires_at: Instant,
}


impl AppState {
    pub fn new(vault_path: PathBuf, unlock_timeout: Duration) -> Self {
        let (push_tx, push_rx) = crate::sync_worker::channel();

        Self {
            vault_path,
            vault: Arc::new(RwLock::new(None)),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            unlock_timeout,
            unlock_failures: Arc::new(RwLock::new(HashMap::new())),
            last_sync_error: Arc::new(RwLock::new(None)),
            last_align_check: Arc::new(RwLock::new(None)),
            align_min_interval: Duration::from_secs(15),
            push_tx,
            push_rx: Arc::new(Mutex::new(Some(push_rx))),
            audit_tasks: Arc::new(RwLock::new(HashMap::new())),
            audit_cancel: Arc::new(RwLock::new(HashMap::new())),
            ws_tickets: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Mint a one-shot ticket that redeems to `task_id` on the WebSocket.
    pub fn issue_ws_ticket(&self, task_id: &str) -> String {
        let ticket = uuid::Uuid::new_v4().to_string();
        self.ws_tickets.write().insert(
            ticket.clone(),
            WsTicket { task_id: task_id.to_string(), expires_at: Instant::now() + WS_TICKET_TTL },
        );
        ticket
    }

    /// Redeem a ticket exactly once. `None` when unknown, expired or already used.
    pub fn redeem_ws_ticket(&self, ticket: &str) -> Option<String> {
        let mut tickets = self.ws_tickets.write();
        let entry = tickets.remove(ticket)?;
        (entry.expires_at > Instant::now()).then_some(entry.task_id)
    }

    /// Register a new audit task and return its event sender.
    pub fn open_audit_task(&self) -> (String, tokio::sync::broadcast::Sender<serde_json::Value>) {
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, _) = tokio::sync::broadcast::channel(256);
        self.audit_tasks.write().insert(id.clone(), tx.clone());
        self.audit_cancel.write().insert(id.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
        (id, tx)
    }

    pub fn audit_cancel_flag(&self, task_id: &str) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        self.audit_cancel.read().get(task_id).cloned()
    }

    pub fn cancel_audit(&self, task_id: &str) {
        if let Some(flag) = self.audit_cancel_flag(task_id) {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    pub fn audit_subscribe(&self, task_id: &str) -> Option<tokio::sync::broadcast::Receiver<serde_json::Value>> {
        self.audit_tasks.read().get(task_id).map(tokio::sync::broadcast::Sender::subscribe)
    }

    pub fn close_audit_task(&self, task_id: &str) {
        self.audit_tasks.write().remove(task_id);
        self.audit_cancel.write().remove(task_id);
    }

    /// Hand the push receiver to the background worker (called once at startup).
    pub fn take_push_receiver(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
        self.push_rx.lock().take()
    }

    /// Queue a background commit + push. Never blocks the caller.
    pub fn schedule_push(&self, message: impl Into<String>) {
        if self.push_tx.send(message.into()).is_err() {
            tracing::warn!("sync worker channel closed; change kept locally");
        }
    }

    /// Reload the vault using any live session (used after a background pull).
    pub fn reload_with_any_session(&self) -> crate::Result<bool> {
        let token = self.sessions.read().keys().next().cloned();
        match token {
            Some(token) => self.reload_vault(&token),
            None => Ok(false),
        }
    }

    /// Pull from upstream before applying a local write (FR-32).
    ///
    /// Only active in auto mode, and a failed pull never blocks the write: the local
    /// change still lands, and a conflict can be resolved afterwards.
    #[cfg(feature = "git")]
    pub async fn align_before_write(&self, token: &str) -> crate::Result<()> {
        use securefox_core::config::ConfigManager;
        use securefox_core::git_sync::GitSync;

        let auto_mode = ConfigManager::with_vault_dir(&self.vault_path)
            .load()
            .ok()
            .and_then(|config| config.sync_config)
            .map(|config| config.enabled && config.mode.is_auto_pull())
            .unwrap_or(false);

        if !auto_mode {
            return Ok(());
        }

        // Throttle the probe: correctness here is "recently checked", not "checked on
        // every keystroke". A 15s window still closes the realistic conflict window.
        {
            let mut last = self.last_align_check.write();

            if let Some(previous) = *last {
                if previous.elapsed() < self.align_min_interval {
                    return Ok(());
                }
            }

            *last = Some(Instant::now());
        }

        let sync = match GitSync::open(&self.vault_path) {
            Ok(sync) => sync,
            Err(_) => return Ok(()),
        };

        // `detect_state()` only inspects the *cached* upstream ref, so it reports
        // `clean` whenever nobody has fetched yet — keying alignment off it made this
        // whole feature a no-op. A cheap fetch is the only way to learn that the remote
        // moved, and it is what decides whether the pull below is worth doing.
        if !sync.has_remote_updates().unwrap_or(false) {
            return Ok(());
        }

        let path = self.vault_path.clone();
        let pulled = tokio::task::spawn_blocking(move || {
            GitSync::init(&path)?.pull()
        })
        .await;

        match pulled {
            Ok(Ok(())) => {
                // The pull may have replaced vault.sf; refresh memory before writing.
                if let Err(error) = self.reload_vault(token) {
                    tracing::warn!("vault reload after pre-write align failed: {}", error);
                }
            }
            Ok(Err(error)) => {
                tracing::warn!("pre-write align failed, continuing with local write: {}", error);
                self.set_last_sync_error(Some(error.to_string()));
            }
            Err(error) => {
                tracing::warn!("pre-write align task failed: {}", error);
            }
        }

        Ok(())
    }


    /// Remaining lockout in whole seconds, or `None` when unlocking is allowed.
    pub fn unlock_retry_after(&self, key: &str) -> Option<u64> {
        let mut failures = self.unlock_failures.write();
        let window = failures.entry(key.to_string()).or_default();

        match window.locked_until {
            Some(until) if until > Instant::now() => {
                Some(until.saturating_duration_since(Instant::now()).as_secs().max(1))
            }
            Some(_) => {
                // Lockout elapsed: reset the window so the user gets a clean slate.
                window.locked_until = None;
                window.failures = 0;
                None
            }
            None => None,
        }
    }

    /// Record one failed unlock and start a lockout once the threshold is hit.
    pub fn record_unlock_failure(&self, key: &str) -> u32 {
        let mut failures = self.unlock_failures.write();
        let window = failures.entry(key.to_string()).or_default();
        window.failures += 1;

        if window.failures >= MAX_UNLOCK_FAILURES {
            window.locked_until = Some(Instant::now() + UNLOCK_LOCKOUT);
        }

        window.failures
    }

    /// Clear the failure counter after a successful unlock.
    pub fn clear_unlock_failures(&self, key: &str) {
        self.unlock_failures.write().remove(key);
    }

    pub fn set_last_sync_error(&self, error: Option<String>) {
        *self.last_sync_error.write() = error;
    }

    pub fn last_sync_error(&self) -> Option<String> {
        self.last_sync_error.read().clone()
    }

    pub fn unlock(&self, password: String) -> crate::Result<Session> {
        let storage = VaultStorage::with_path(self.vault_path.join("vault.sf"));

        // Load and decrypt vault
        let vault = storage.load(&password)?;

        // Store vault in memory
        *self.vault.write() = Some(vault);

        // Create session
        let session = Session::new(password, self.unlock_timeout);
        let token = session.id.clone();

        // Store session
        self.sessions.write().insert(token.clone(), session.clone());

        Ok(session)
    }

    pub fn lock(&self, token: Option<&str>) {
        if let Some(token) = token {
            self.sessions.write().remove(token);
        }

        // Clear vault from memory
        *self.vault.write() = None;
    }

    pub fn get_session(&self, token: &str) -> Option<Session> {
        let mut sessions = self.sessions.write();

        if let Some(session) = sessions.get_mut(token) {
            if session.is_expired() {
                sessions.remove(token);
                return None;
            }

            // Refresh session on access
            session.refresh(self.unlock_timeout);
            Some(session.clone())
        } else {
            None
        }
    }

    pub fn is_locked(&self) -> bool {
        self.vault.read().is_none()
    }

    pub fn get_vault(&self) -> Option<Vault> {
        self.vault.read().clone()
    }

    pub fn update_vault<F>(&self, token: &str, f: F) -> crate::Result<()>
    where
        F: FnOnce(&mut Vault) -> crate::Result<()>,
    {
        let session = self
            .get_session(token)
            .ok_or(crate::ApiError::SessionExpired)?;

        let mut vault_guard = self.vault.write();
        let vault = vault_guard.as_mut().ok_or(crate::ApiError::VaultLocked)?;

        // Apply the update
        f(vault)?;

        // Save to disk
        let storage = VaultStorage::with_path(self.vault_path.join("vault.sf"));
        storage.save(vault, session.master_password.as_str())?;

        // The write is durable at this point. Commit + push happen on the background
        // worker: doing the network round-trip here used to hold `vault.write()` for
        // seconds and stall every other request (FR-13).
        #[cfg(feature = "git")]
        self.schedule_push("API vault update");

        Ok(())
    }

    /// Drop expired sessions and lock the vault once no session remains.
    ///
    /// Returns `true` when the vault was locked as a result. This is what makes the
    /// in-memory plaintext vault disappear within the GC interval even if no request
    /// arrives (FR-15).
    pub fn cleanup_expired_sessions(&self) -> bool {
        let mut sessions = self.sessions.write();
        sessions.retain(|_, session| !session.is_expired());

        if sessions.is_empty() {
            let was_unlocked = self.vault.read().is_some();
            if was_unlocked {
                *self.vault.write() = None;
                tracing::info!("All sessions expired, in-memory vault cleared");
                return true;
            }
        }

        false
    }

    /// Reload the on-disk vault into memory after a pull changed `vault.sf` (FR-12).
    ///
    /// Requires a valid session because re-decrypting needs the master password.
    /// Returns `false` when there is nothing to reload (locked) so callers can
    /// distinguish "reloaded" from "skipped".
    pub fn reload_vault(&self, token: &str) -> crate::Result<bool> {
        let session = match self.get_session(token) {
            Some(s) => s,
            None => return Ok(false),
        };

        if self.vault.read().is_none() {
            return Ok(false);
        }

        let storage = VaultStorage::with_path(self.vault_path.join("vault.sf"));
        let reloaded = storage.load(session.master_password.as_str())?;
        *self.vault.write() = Some(reloaded);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::new(PathBuf::from("/tmp/securefox-test"), Duration::from_secs(60))
    }

    #[test]
    fn unlock_is_allowed_initially() {
        let state = state();
        assert_eq!(state.unlock_retry_after("local"), None);
    }

    #[test]
    fn failures_below_threshold_do_not_lock_out() {
        let state = state();
        for _ in 0..MAX_UNLOCK_FAILURES - 1 {
            state.record_unlock_failure("local");
        }
        assert_eq!(state.unlock_retry_after("local"), None);
    }

    #[test]
    fn reaching_threshold_locks_out() {
        let state = state();
        for _ in 0..MAX_UNLOCK_FAILURES {
            state.record_unlock_failure("local");
        }
        let retry = state.unlock_retry_after("local").expect("lockout active");
        assert!(retry > 0 && retry <= UNLOCK_LOCKOUT.as_secs());
    }

    #[test]
    fn successful_unlock_clears_failures() {
        let state = state();
        for _ in 0..MAX_UNLOCK_FAILURES {
            state.record_unlock_failure("local");
        }
        state.clear_unlock_failures("local");
        assert_eq!(state.unlock_retry_after("local"), None);
    }

    #[test]
    fn cleanup_with_no_sessions_is_a_noop() {
        let state = state();
        assert!(!state.cleanup_expired_sessions());
        assert!(state.is_locked());
    }
}
