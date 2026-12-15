// handlers/auth.rs
pub mod auth_impl {
    use crate::{
        models::{StatusResponse, UnlockRequest, UnlockResponse, VaultStatus, VaultSummary},
        ApiError, AppState, Result,
    };
    use axum::{
        extract::State,
        http::{header, HeaderMap},
        Json,
    };
    use securefox_core::config::ConfigManager;

    /// Every local client shares one rate-limit bucket.
    ///
    /// The service binds loopback only and serves a single user, so per-connection
    /// keys would add complexity without adding real protection.
    const CLIENT_KEY: &str = "local";

    /// Pull a bearer token out of the request headers, if any.
    fn bearer_token(headers: &HeaderMap) -> Option<&str> {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
    }

    /// Assemble the single status payload used by `/api/status` and `/api/lock`.
    fn build_status(state: &AppState, session_valid: bool) -> StatusResponse {
        let storage =
            securefox_core::storage::VaultStorage::with_path(state.vault_path.join("vault.sf"));
        let vault_exists = storage.exists();
        // "locked" only means something once a vault exists; an uninitialised vault is
        // not locked, it simply has nothing to unlock.
        let locked = vault_exists && state.is_locked();

        let status = if !vault_exists {
            VaultStatus::Unconfigured
        } else if locked {
            VaultStatus::Locked
        } else {
            VaultStatus::Unlocked
        };

        // Config is best-effort: a corrupt config must not take down the status endpoint.
        let config = ConfigManager::with_vault_dir(&state.vault_path).load().ok();

        StatusResponse {
            status,
            service: "securefox-api".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            vault_exists,
            locked,
            session_valid,
            vault_path: state.vault_path.display().to_string(),
            keychain_unlock_enabled: config
                .as_ref()
                .and_then(|c| c.keychain_unlock_enabled)
                .unwrap_or(false),
            last_sync: config.as_ref().and_then(|c| c.last_sync_at),
            remote_url: config.and_then(|c| c.remote_url),
        }
    }

    pub async fn unlock(
        State(state): State<AppState>,
        Json(req): Json<UnlockRequest>,
    ) -> Result<Json<UnlockResponse>> {
        // Server-side throttle. The popup keeps its own counter for UX, but that
        // is not a security boundary (FR-14).
        if let Some(retry_after_secs) = state.unlock_retry_after(CLIENT_KEY) {
            return Err(ApiError::RateLimited { retry_after_secs });
        }

        match state.unlock(req.password) {
            Ok(session) => {
                state.clear_unlock_failures(CLIENT_KEY);

                let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;

                Ok(Json(UnlockResponse {
                    token: session.id,
                    expires_at: session.expires_at,
                    vault_summary: VaultSummary {
                        item_count: vault.items.len(),
                        folder_count: vault.folders.len(),
                        last_sync: Some(vault.sync_time),
                    },
                }))
            }
            Err(ApiError::InvalidPassword) => {
                state.record_unlock_failure(CLIENT_KEY);
                Err(ApiError::InvalidPassword)
            }
            Err(other) => Err(other),
        }
    }

    pub async fn lock(State(state): State<AppState>) -> Result<Json<StatusResponse>> {
        state.lock(None);
        Ok(Json(build_status(&state, false)))
    }

    /// Single health + state endpoint (FR-01).
    ///
    /// Publicly reachable so a locked or not-yet-initialised vault can still be
    /// described. When a valid bearer token is supplied the session is refreshed as
    /// a side effect, which removes the old ping-then-status round-trip.
    pub async fn status(
        State(state): State<AppState>,
        headers: HeaderMap,
    ) -> Result<Json<StatusResponse>> {
        let session_valid = bearer_token(&headers)
            .map(|token| state.get_session(token).is_some())
            .unwrap_or(false);

        Ok(Json(build_status(&state, session_valid)))
    }
}

pub mod items_impl {
    use crate::models::{CreateItemRequest, ListItemsQuery, Session, UpdateItemRequest};
    use crate::{ApiError, AppState, Result};
    use axum::extract::Extension;
    use axum::{
        extract::{Path, Query, State},
        Json,
    };
    use chrono::Utc;
    use securefox_core::models::Item;
    use uuid::Uuid;

    pub async fn list_items(
        State(state): State<AppState>,
        Query(query): Query<ListItemsQuery>,
    ) -> Result<Json<Vec<Item>>> {
        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;

        let mut items = vault.items;

        if let Some(folder_id) = query.folder_id.as_deref() {
            items.retain(|item| item.folder_id.as_deref() == Some(folder_id));
        }

        if let Some(favorite) = query.favorite {
            items.retain(|item| item.favorite == favorite);
        }

        if let Some(item_type) = query.item_type.as_deref() {
            let wanted = match item_type.to_ascii_lowercase().as_str() {
                "login" => Some(securefox_core::models::ItemType::LOGIN),
                "note" | "secure_note" | "securenote" => {
                    Some(securefox_core::models::ItemType::SECURE_NOTE)
                }
                "card" => Some(securefox_core::models::ItemType::CARD),
                "identity" => Some(securefox_core::models::ItemType::IDENTITY),
                _ => item_type.parse::<u8>().ok().map(securefox_core::models::ItemType),
            };

            if let Some(wanted) = wanted {
                items.retain(|item| item.item_type == wanted);
            }
        }

        // Free-text search spans name, username, all URIs and notes — matching only the
        // name made "search by domain" impossible (FR-03).
        if let Some(search) = query.search.as_deref() {
            let needle = search.to_lowercase();
            items.retain(|item| {
                let name = item.name.to_lowercase();
                let username = item
                    .login
                    .as_ref()
                    .and_then(|login| login.username.as_ref())
                    .map(|value| value.to_lowercase())
                    .unwrap_or_default();
                let notes = item
                    .notes
                    .as_ref()
                    .map(|value| value.to_lowercase())
                    .unwrap_or_default();
                let uris: String = item
                    .login
                    .as_ref()
                    .and_then(|login| login.uris.as_ref())
                    .map(|uris| {
                        uris.iter()
                            .map(|uri| uri.uri.to_lowercase())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();

                name.contains(&needle)
                    || username.contains(&needle)
                    || notes.contains(&needle)
                    || uris.contains(&needle)
            });
        }

        // `domain` narrows to login URIs specifically, ignoring name matches.
        if let Some(domain) = query.domain.as_deref() {
            let needle = domain.to_lowercase();
            items.retain(|item| {
                item.login
                    .as_ref()
                    .and_then(|login| login.uris.as_ref())
                    .map(|uris| {
                        uris.iter()
                            .any(|uri| uri.uri.to_lowercase().contains(&needle))
                    })
                    .unwrap_or(false)
            });
        }

        Ok(Json(items))
    }

    pub async fn create_item(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Json(req): Json<CreateItemRequest>,
    ) -> Result<Json<Item>> {
        // Validate required fields
        if req.name.trim().is_empty() {
            return Err(ApiError::BadRequest("Item name is required".to_string()));
        }

        // For login items, validate username and at least one URI
        if req.item_type == securefox_core::models::ItemType::LOGIN {
            if let Some(ref login) = req.login {
                if login.username.is_none()
                    || login
                        .username
                        .as_ref()
                        .map(|u| u.trim().is_empty())
                        .unwrap_or(true)
                {
                    return Err(ApiError::BadRequest(
                        "Username is required for login items".to_string(),
                    ));
                }
                if login.uris.is_none() || login.uris.as_ref().map(|u| u.is_empty()).unwrap_or(true)
                {
                    return Err(ApiError::BadRequest(
                        "At least one URI is required for login items".to_string(),
                    ));
                }
            } else {
                return Err(ApiError::BadRequest(
                    "Login data is required for login items".to_string(),
                ));
            }
        }

        // Check for duplicate credentials (URI + username + password)
        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;

        if req.item_type == securefox_core::models::ItemType::LOGIN {
            if let Some(ref req_login) = req.login {
                // Extract request username and password for comparison
                let req_username = req_login.username.as_deref();
                let req_password = req_login.password.as_deref();
                let req_uris = req_login.uris.as_ref();

                // Check each existing item for duplicates
                for existing_item in &vault.items {
                    if existing_item.item_type != securefox_core::models::ItemType::LOGIN {
                        continue;
                    }

                    if let Some(ref existing_login) = existing_item.login {
                        // Check if username matches
                        if existing_login.username.as_deref() != req_username {
                            continue;
                        }

                        // Check if any URI matches
                        let has_matching_uri = match (req_uris, &existing_login.uris) {
                            (Some(req_uris), Some(existing_uris)) => {
                                req_uris.iter().any(|req_uri| {
                                    existing_uris
                                        .iter()
                                        .any(|existing_uri| req_uri.uri == existing_uri.uri)
                                })
                            }
                            _ => false,
                        };

                        if !has_matching_uri {
                            continue;
                        }

                        // Found matching URI + username
                        // Check if password also matches
                        if existing_login.password.as_deref() == req_password {
                            // Complete duplicate - return existing item without saving
                            return Ok(Json(existing_item.clone()));
                        }
                        // If password is different, we'll create a new item (not update)
                        // This allows users to have multiple passwords for the same site
                    }
                }
            }
        }

        // No duplicate found - create new item
        let now = Utc::now();
        let item = Item {
            id: Uuid::new_v4().to_string(),
            item_type: req.item_type,
            name: req.name,
            folder_id: req.folder_id,
            favorite: req.favorite.unwrap_or(false),
            notes: req.notes,
            login: req.login,
            card: req.card,
            identity: req.identity,
            secure_note: req.secure_note,
            fields: req.fields,
            reprompt: req.reprompt,
            password_history: None,
            creation_date: now,
            revision_date: now,
        };

        let item_clone = item.clone();

        // Align with upstream before writing so a remote-ahead repository does not turn
        // this write into a later conflict (FR-32).
        state.align_before_write(&session.id).await?;

        // Save to vault with persistence
        state.update_vault(&session.id, |vault| {
            vault.add_item(item);
            Ok(())
        })?;

        Ok(Json(item_clone))
    }

    pub async fn get_item(
        State(state): State<AppState>,
        Path(id): Path<String>,
    ) -> Result<Json<Item>> {
        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;
        let item = vault
            .items
            .into_iter()
            .find(|i| i.id == id)
            .ok_or(ApiError::NotFound)?;
        Ok(Json(item))
    }

    pub async fn update_item(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Path(id): Path<String>,
        Json(req): Json<UpdateItemRequest>,
    ) -> Result<Json<Item>> {
        let updated_item = state
            .get_vault()
            .ok_or(ApiError::VaultLocked)?
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or(ApiError::NotFound)?
            .clone();

        // Build updated item with new revision date.
        // Start from the *existing* login data so that a changed password can be
        // archived into `password_history` before being overwritten.
        let mut item = Item {
            id: updated_item.id,
            item_type: req.item_type,
            name: req.name,
            folder_id: req.folder_id,
            favorite: req.favorite.unwrap_or(false),
            notes: req.notes,
            login: updated_item.login.clone(),
            card: req.card,
            identity: req.identity,
            secure_note: req.secure_note,
            fields: req.fields,
            reprompt: req.reprompt,
            password_history: updated_item.password_history.clone(),
            creation_date: updated_item.creation_date,
            revision_date: Utc::now(),
        };

        // Rotate the password: archive the old value only when it actually changed.
        // This keeps login and non-login items on the same code path.
        if let Some(new_login) = req.login.as_ref() {
            let new_password = new_login.password.as_deref();
            let old_password = item.login.as_ref().and_then(|l| l.password.as_deref());
            if old_password.is_some() && old_password != new_password {
                item.archive_current_password();
            }
        }

        item.login = req.login;

        let item_clone = item.clone();

        state.align_before_write(&session.id).await?;

        // Update in vault with persistence
        state.update_vault(&session.id, |vault| {
            if let Some(existing) = vault.get_item_mut(&id) {
                *existing = item;
                Ok(())
            } else {
                Err(ApiError::NotFound)
            }
        })?;

        Ok(Json(item_clone))
    }

    pub async fn delete_item(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Path(id): Path<String>,
    ) -> Result<()> {
        state.align_before_write(&session.id).await?;

        state.update_vault(&session.id, |vault| {
            vault.remove_item(&id).ok_or(ApiError::NotFound)?;
            Ok(())
        })?;

        Ok(())
    }
}

// Other handler implementations
pub mod generate_impl {
    use crate::{
        models::{GeneratePasswordRequest, GeneratePasswordResponse, PasswordStrength},
        AppState, Result,
    };
    use axum::{extract::State, Json};
    use passwords::PasswordGenerator;

    pub async fn generate_password(
        State(_state): State<AppState>,
        Json(req): Json<GeneratePasswordRequest>,
    ) -> Result<Json<GeneratePasswordResponse>> {
        let pg = PasswordGenerator {
            length: req.length.unwrap_or(16),
            numbers: req.include_numbers.unwrap_or(true),
            lowercase_letters: req.include_lowercase.unwrap_or(true),
            uppercase_letters: req.include_uppercase.unwrap_or(true),
            symbols: req.include_symbols.unwrap_or(true),
            spaces: false,
            exclude_similar_characters: req.exclude_similar.unwrap_or(true),
            strict: true,
        };

        let password = pg.generate_one().unwrap();
        let score = if password.len() >= 16 { 5 } else { 3 };

        Ok(Json(GeneratePasswordResponse {
            password,
            strength: PasswordStrength {
                score,
                label: match score {
                    5 => "Very Strong",
                    4 => "Strong",
                    3 => "Good",
                    2 => "Fair",
                    1 => "Weak",
                    _ => "Very Weak",
                }
                .to_string(),
            },
        }))
    }
}

pub mod health_impl {
    use crate::models::VersionResponse;
    use axum::Json;

    pub async fn version() -> Json<VersionResponse> {
        let git_hash = env!("GIT_HASH");
        let git_dirty = env!("GIT_DIRTY");
        let dirty_marker = if git_dirty == "dirty" { "-dirty" } else { "" };

        Json(VersionResponse {
            version: env!("CARGO_PKG_VERSION").to_string(),
            build_time: Some(env!("BUILD_TIME").to_string()),
            git_commit: Some(format!("{}{}", git_hash, dirty_marker)),
        })
    }
}

// Re-export implementations
pub use auth_impl as auth;
pub use generate_impl as generate;
pub use health_impl as health;
pub use items_impl as items;

// Sync handler implementations
pub mod sync_impl {
    use crate::{
        models::{CloneRequest, CloneResponse, SyncResponse, SyncStatusResponse},
        ApiError, AppState, Result,
    };
    use axum::{extract::State, Json};

    pub async fn push(State(state): State<AppState>) -> Result<Json<SyncResponse>> {
        #[cfg(feature = "git")]
        {
            use securefox_core::git_sync::GitSync;
            let sync = GitSync::init(&state.vault_path)
                .map_err(|e| ApiError::Internal(format!("Failed to init git sync: {}", e)))?;

            match sync.smart_sync() {
                Ok(result) => {
                    let msg = match (result.pulled, result.pushed) {
                        (true, true) => "Synced: pulled remote changes and pushed local changes",
                        (true, false) => "Synced: pulled remote changes",
                        (false, true) => "Synced: pushed local changes",
                        (false, false) => "Already up to date",
                    };
                    Ok(Json(SyncResponse {
                        success: result.error.is_none(),
                        message: msg.to_string(),
                        items_synced: 0,
                        pulled: Some(result.pulled),
                        pushed: Some(result.pushed),
                        error: result.error,
                    }))
                }
                Err(e) => Err(ApiError::Internal(format!("Sync failed: {}", e))),
            }
        }
        #[cfg(not(feature = "git"))]
        {
            let _ = state;
            Err(ApiError::Internal("Git feature not enabled".to_string()))
        }
    }

    pub async fn pull(State(state): State<AppState>) -> Result<Json<SyncResponse>> {
        #[cfg(feature = "git")]
        {
            use securefox_core::git_sync::{GitSync, RetryConfig};
            let sync = GitSync::init(&state.vault_path)
                .map_err(|e| ApiError::Internal(format!("Failed to init git sync: {}", e)))?;

            // Check if remote is configured
            let has_remote = sync
                .get_remote()
                .map_err(|e| ApiError::Internal(format!("Failed to check remote: {}", e)))?
                .is_some();

            if !has_remote {
                return Err(ApiError::BadRequest(
                    "No remote configured. Run 'securefox sync config <url>' or use /sync/clone first".to_string()
                ));
            }

            match sync.pull_with_retry(&RetryConfig::default()) {
                Ok(pulled) => Ok(Json(SyncResponse {
                    success: true,
                    message: if pulled {
                        "Pulled remote changes successfully"
                    } else {
                        "Already up to date"
                    }
                    .to_string(),
                    items_synced: 0,
                    pulled: Some(pulled),
                    pushed: None,
                    error: None,
                })),
                Err(e) => Err(ApiError::Internal(format!("Pull failed: {}", e))),
            }
        }
        #[cfg(not(feature = "git"))]
        {
            let _ = state;
            Err(ApiError::Internal("Git feature not enabled".to_string()))
        }
    }

    pub async fn clone(
        State(state): State<AppState>,
        Json(req): Json<CloneRequest>,
    ) -> Result<Json<CloneResponse>> {
        #[cfg(feature = "git")]
        {
            use securefox_core::git_sync::GitSync;
            use std::collections::HashSet;

            // If vault directory exists but only contains service files, clean it up
            let service_files: HashSet<&str> = [
                "service.log",
                "service.pid",
                "service.err",
                "config",
                ".gitignore",
            ]
            .iter()
            .cloned()
            .collect();
            if state.vault_path.exists() {
                if let Ok(entries) = std::fs::read_dir(&state.vault_path) {
                    let mut only_service = true;
                    for entry in entries.flatten() {
                        let name = entry.file_name();
                        let name_str = name.to_string_lossy();
                        if name_str != ".git" && !service_files.contains(name_str.as_ref()) {
                            only_service = false;
                            break;
                        }
                    }
                    if only_service {
                        // Safe to remove - only service files present
                        let _ = std::fs::remove_dir_all(&state.vault_path);
                    }
                }
            }

            match GitSync::clone(&req.remote_url, &state.vault_path) {
                Ok(result) => Ok(Json(CloneResponse {
                    success: true,
                    message: result.message,
                    vault_path: result.vault_path,
                })),
                Err(e) => Err(ApiError::Internal(format!("Clone failed: {}", e))),
            }
        }
        #[cfg(not(feature = "git"))]
        {
            let _ = (state, req);
            Err(ApiError::Internal("Git feature not enabled".to_string()))
        }
    }

    pub async fn status(State(state): State<AppState>) -> Result<Json<SyncStatusResponse>> {
        #[cfg(feature = "git")]
        {
            use securefox_core::config::ConfigManager;
            use securefox_core::git_sync::GitSync;

            let config_manager = ConfigManager::with_vault_dir(&state.vault_path);
            let config = config_manager
                .load()
                .map_err(|e| ApiError::Internal(format!("Failed to load config: {}", e)))?;

            let remote_url = config.remote_url.clone();
            let sync_config = config.sync_config;

            let sync_enabled = sync_config.as_ref().map(|c| c.enabled).unwrap_or(false);
            let sync_mode = sync_config.as_ref().map(|c| match &c.mode {
                securefox_core::models::SyncMode::Manual => "manual".to_string(),
                securefox_core::models::SyncMode::Auto { .. } => "auto".to_string(),
            });

            // State is derived from the local repository only — the old code called
            // `has_remote_updates()` here, which performs a network fetch on what is
            // supposed to be a cheap read-only status call (FR-26).
            let view = GitSync::open(&state.vault_path)
                .ok()
                .map(|sync| sync.status_view());

            // No repository on disk: unconfigured when there is no remote either,
            // otherwise "unknown" (configured but never fetched).
            let no_repo_state = if remote_url.is_some() {
                "unknown"
            } else {
                "unconfigured"
            };

            let (repo_state, ahead, behind, dirty_files) = match &view {
                Some(v) => (v.state.as_str().to_string(), v.ahead, v.behind, v.dirty_files),
                None => (no_repo_state.to_string(), 0, 0, 0),
            };

            let last_error = state.last_sync_error();

            // A failed sync outranks every repo state except an unresolved conflict:
            // the repository may look clean while the last push silently failed.
            let effective_state = if repo_state == "conflicted" {
                repo_state.clone()
            } else if last_error.is_some() {
                "error".to_string()
            } else {
                repo_state.clone()
            };

            let has_local_changes = matches!(repo_state.as_str(), "local-ahead" | "diverged");
            let has_remote_updates = matches!(repo_state.as_str(), "remote-ahead" | "diverged");

            // Only populated while a merge is pending, so clients can render the
            // resolution prompt without a second request.
            let conflicts = if repo_state == "conflicted" {
                GitSync::open(&state.vault_path)
                    .map(|sync| sync.conflict_paths())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            Ok(Json(SyncStatusResponse {
                state: effective_state,
                configured: remote_url.is_some(),
                remote_url,
                sync_enabled,
                sync_mode,
                ahead,
                behind,
                dirty_files,
                has_local_changes: Some(has_local_changes),
                has_remote_updates: Some(has_remote_updates),
                conflicts,
                last_error,
                last_sync: config.last_sync_at,
            }))
        }
        #[cfg(not(feature = "git"))]
        {
            let _ = state;
            Ok(Json(SyncStatusResponse {
                state: "error".to_string(),
                configured: false,
                remote_url: None,
                sync_enabled: false,
                sync_mode: None,
                ahead: 0,
                behind: 0,
                dirty_files: 0,
                has_local_changes: None,
                has_remote_updates: None,
                conflicts: Vec::new(),
                last_error: Some("Git feature not enabled".to_string()),
                last_sync: None,
            }))
        }
    }
}

pub use sync_impl as sync;


pub mod audit_impl {
    use crate::{ApiError, AppState, Result};
    use axum::extract::{Query, State};
    use axum::Json;
    use securefox_core::audit::{AuditOptions, AuditReport, Check, HibpLookup, NoLookup};
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize, Default)]
    pub struct AuditQuery {
        /// `1` skips the network breach lookup.
        pub offline: Option<String>,
        /// Comma-separated subset, same vocabulary as the CLI.
        pub only: Option<String>,
        pub min_age: Option<u32>,
    }

    fn options_from(query: &AuditQuery) -> Result<AuditOptions> {
        let checks = match query.only.as_deref() {
            None => Check::ALL.to_vec(),
            Some(spec) => {
                Check::parse_many(spec)
                    .ok_or_else(|| ApiError::BadRequest(format!("unknown check in {:?}", spec)))?
            }
        };
        let offline = matches!(query.offline.as_deref(), Some("1" | "true"));
        Ok(AuditOptions { checks, offline, min_age_days: query.min_age.unwrap_or(365) })
    }

    /// `GET /api/audit` — complete report in one response.
    ///
    /// Fine for the CLI and for `offline=1`. An online run over a large vault can take
    /// tens of seconds; clients that need to show progress use the streaming form
    /// (`POST /api/audit?stream=1` + the WebSocket).
    pub async fn audit(
        State(state): State<AppState>,
        Query(query): Query<AuditQuery>,
    ) -> Result<Json<AuditReport>> {
        let vault = state.get_vault().ok_or(ApiError::Unauthorized)?;
        let options = options_from(&query)?;

        let report = tokio::task::spawn_blocking(move || {
            let report = if options.offline {
                securefox_core::audit::run_audit(&vault, &options, &NoLookup)
            } else {
                securefox_core::audit::run_audit(&vault, &options, &HibpLookup::new())
            };
            report.map_err(|e| ApiError::Internal(format!("audit failed: {}", e)))
        })
        .await
        .map_err(|e| ApiError::Internal(format!("audit task panicked: {}", e)))??;

        Ok(Json(report))
    }

    /// Response of the streaming form.
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct AuditStart {
        pub task_id: String,
        /// Everything the four offline checks found; render this immediately.
        pub offline: AuditReport,
        /// One-shot ticket for `GET /ws?ticket=…`. Bound to `task_id`, expires in 60s.
        pub ws_ticket: String,
    }

    /// `POST /api/audit` — start a streaming run.
    ///
    /// Returns the offline half at once plus a task id and a WebSocket ticket. The
    /// breach half runs in the background and publishes progress/findings on the
    /// task's broadcast channel. `offline=1` short-circuits: nothing to stream.
    pub async fn audit_start(
        State(state): State<AppState>,
        Query(query): Query<AuditQuery>,
    ) -> Result<Json<AuditStart>> {
        let vault = state.get_vault().ok_or(ApiError::Unauthorized)?;
        let options = options_from(&query)?;

        let (task_id, tx) = state.open_audit_task();
        let ticket = state.issue_ws_ticket(&task_id);

        // Offline half runs now so the response already carries the four local checks.
        let mut offline_options = options.clone();
        offline_options.checks.retain(|c| *c != Check::Breached);
        offline_options.offline = true;
        let offline_vault = vault.clone();
        let offline_options_clone = offline_options.clone();
        let offline = tokio::task::spawn_blocking(move || {
            securefox_core::audit::run_audit(&offline_vault, &offline_options_clone, &NoLookup)
        })
        .await
        .map_err(|e| ApiError::Internal(format!("audit task panicked: {}", e)))?
        .map_err(|e| ApiError::Internal(format!("audit failed: {}", e)))?;

        if options.offline || !options.checks.contains(&Check::Breached) {
            // Nothing to stream; release the task so it is not left dangling.
            state.close_audit_task(&task_id);
            let mut full = offline;
            full.breach_lookup = securefox_core::audit::LookupMode::Off;
            return Ok(Json(AuditStart { task_id, offline: full, ws_ticket: ticket }));
        }

        // Breach half in the background. The cancel flag is checked between lookups by
        // the wrapper lookup so a closed popup stops spending HIBP quota.
        let cancel = state.audit_cancel_flag(&task_id).expect("just opened");
        let state_for_task = state.clone();
        let task_id_for_task = task_id.clone();
        let event_tx = tx.clone();
        tokio::spawn(async move {
            // No "audit.started" here: the task may begin before any subscriber exists,
            // and broadcast only delivers to subscribers present at send time. The
            // WebSocket handler emits it after subscribing so it is always the first event.
            let blocking_tx = event_tx.clone();
            let result = tokio::task::spawn_blocking(move || {
                let lookup = CancelableLookup { inner: HibpLookup::new(), cancel };
                securefox_core::audit::run_audit_streaming(&vault, &options, &lookup, &mut |event| {
                    let _ = blocking_tx.send(serde_json::to_value(&event).unwrap_or_default());
                })
            })
            .await;

            match result {
                Ok(Ok(report)) => {
                    let _ = event_tx.send(serde_json::json!({ "type": "audit.done", "report": report }));
                }
                Ok(Err(error)) => {
                    let _ = event_tx.send(serde_json::json!({ "type": "audit.error", "message": error }));
                }
                Err(join) => {
                    let _ = event_tx.send(serde_json::json!({ "type": "audit.error", "message": format!("audit task panicked: {join}") }));
                }
            }
            state_for_task.close_audit_task(&task_id_for_task);
        });

        Ok(Json(AuditStart { task_id, offline, ws_ticket: ticket }))
    }

    /// HIBP lookup that checks a cancel flag before each request.
    struct CancelableLookup {
        inner: HibpLookup,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl securefox_core::audit::BreachLookup for CancelableLookup {
        fn count(&self, hash: &str) -> std::result::Result<Option<u64>, String> {
            if self.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("cancelled".to_string());
            }
            self.inner.count(hash)
        }
    }
}

pub use audit_impl as audit;
pub mod totp {
    use crate::{models::TotpResponse, ApiError, AppState, Result};
    use axum::{
        extract::{Path, State},
        Json,
    };

    pub async fn get_totp(
        State(state): State<AppState>,
        Path(id): Path<String>,
    ) -> Result<Json<TotpResponse>> {
        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;
        let item = vault
            .items
            .into_iter()
            .find(|i| i.id == id)
            .ok_or(ApiError::NotFound)?;

        tracing::info!("Found item for TOTP: name={}, id={}", item.name, item.id);
        tracing::info!("Item login data: {:?}", item.login);

        let totp_secret = item
            .login
            .and_then(|l| l.totp)
            .ok_or(ApiError::BadRequest("Item has no TOTP".to_string()))?;

        tracing::info!("TOTP secret from item: {}", totp_secret);

        // Parse and validate TOTP secret (handles formatting, whitespace, etc.)
        use securefox_core::totp::{parse_totp_secret, TotpConfig};
        let cleaned_secret = parse_totp_secret(&totp_secret)
            .map_err(|e| ApiError::BadRequest(format!("Invalid TOTP secret: {}", e)))?;

        let config = TotpConfig::new(cleaned_secret);

        Ok(Json(TotpResponse {
            code: config.generate()?,
            ttl: config.ttl(),
        }))
    }
}

pub mod folders {
    use crate::{
        models::{CreateFolderRequest, RenameFolderRequest, Session},
        ApiError, AppState, Result,
    };
    use axum::{
        extract::{Path, State},
        Extension, Json,
    };
    use securefox_core::models::Folder;

    pub async fn list(State(state): State<AppState>) -> Result<Json<Vec<Folder>>> {
        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;
        Ok(Json(vault.folders))
    }

    pub async fn create(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Json(req): Json<CreateFolderRequest>,
    ) -> Result<Json<Folder>> {
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::BadRequest("folder name is required".to_string()));
        }

        state.align_before_write(&session.id).await?;

        let folder = Folder::new(name);
        let snapshot = folder.clone();

        state.update_vault(&session.id, |vault| {
            if vault.add_folder(folder) {
                Ok(())
            } else {
                Err(ApiError::BadRequest("folder already exists".to_string()))
            }
        })?;

        Ok(Json(snapshot))
    }

    pub async fn rename(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Path(id): Path<String>,
        Json(req): Json<RenameFolderRequest>,
    ) -> Result<Json<Folder>> {
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::BadRequest("folder name is required".to_string()));
        }

        state.align_before_write(&session.id).await?;

        state.update_vault(&session.id, |vault| {
            if vault.rename_folder(&id, &name) {
                Ok(())
            } else {
                Err(ApiError::BadRequest(
                    "folder not found or name already in use".to_string(),
                ))
            }
        })?;

        let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;
        let folder = vault
            .folders
            .into_iter()
            .find(|folder| folder.id == id)
            .ok_or(ApiError::NotFound)?;

        Ok(Json(folder))
    }

    /// Deleting a folder never deletes its items: they simply become unfiled.
    pub async fn delete(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
        Path(id): Path<String>,
    ) -> Result<()> {
        state.align_before_write(&session.id).await?;

        state.update_vault(&session.id, |vault| {
            if vault.remove_folder(&id) {
                Ok(())
            } else {
                Err(ApiError::NotFound)
            }
        })?;

        Ok(())
    }
}

pub mod conflict {
    use crate::{
        models::{ResolveChoice, SyncResolveRequest, SyncResolveResponse},
        ApiError, AppState, Result,
    };
    use axum::{extract::State, Json};
    use securefox_core::git_sync::{ConflictChoice, GitSync};

    /// Resolve a pending merge by taking one whole side (FR-29).
    pub async fn resolve(
        State(state): State<AppState>,
        Json(req): Json<SyncResolveRequest>,
    ) -> Result<Json<SyncResolveResponse>> {
        let choice = match req.choice {
            ResolveChoice::Ours => ConflictChoice::Ours,
            ResolveChoice::Theirs => ConflictChoice::Theirs,
        };

        let path = state.vault_path.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let sync = GitSync::init(&path)?;
            sync.resolve_conflict(choice)
        })
        .await
        .map_err(|error| ApiError::Internal(format!("resolve task failed: {}", error)))?
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;

        // The on-disk vault may now be the other side; refresh memory before any
        // further write so we never re-commit stale content.
        let _ = state.reload_with_any_session();

        Ok(Json(SyncResolveResponse {
            resolved: true,
            backup: outcome.map(|path| path.display().to_string()),
        }))
    }
}

pub mod keychain {
    use crate::{
        models::{
            KeychainUnlockRequest, Session, UnlockResponse, VaultSummary,
        },
        ApiError, AppState, Result,
    };
    use axum::{
        extract::State,
        Extension, Json,
    };
    use securefox_core::config::ConfigManager;
    use securefox_core::keychain::Keychain;

    const ACCOUNT: &str = "master_password";
    const CLIENT_KEY: &str = "local";

    fn manager(state: &AppState) -> ConfigManager {
        ConfigManager::with_vault_dir(&state.vault_path)
    }

    /// Enable the shortcut, storing the already-verified master password (FR-16).
    ///
    /// Requires an unlocked session, so the user never re-types their password and we
    /// know the value actually unlocks this vault.
    pub async fn enable(
        State(state): State<AppState>,
        Extension(session): Extension<Session>,
    ) -> Result<Json<serde_json::Value>> {
        let password = session.master_password.as_str().to_string();

        tokio::task::spawn_blocking(move || {
            Keychain::new().store_credential(ACCOUNT, &password)
        })
        .await
        .map_err(|error| ApiError::Internal(format!("keychain task failed: {}", error)))?
        .map_err(|error| ApiError::Internal(format!("keychain store failed: {}", error)))?;

        manager(&state)
            .update_keychain_enabled(true)
            .map_err(|error| ApiError::Internal(error.to_string()))?;

        Ok(Json(serde_json::json!({ "enabled": true })))
    }

    /// Disable the shortcut and erase the stored credential.
    pub async fn disable(State(state): State<AppState>) -> Result<Json<serde_json::Value>> {
        let removed = tokio::task::spawn_blocking(|| {
            let keychain = Keychain::new();
            keychain.delete_credential(ACCOUNT)
        })
        .await
        .map_err(|error| ApiError::Internal(format!("keychain task failed: {}", error)))?;

        if let Err(error) = removed {
            // Absent entry is fine; anything else is worth reporting.
            tracing::info!("keychain credential not removed: {}", error);
        }

        manager(&state)
            .update_keychain_enabled(false)
            .map_err(|error| ApiError::Internal(error.to_string()))?;

        Ok(Json(serde_json::json!({ "enabled": false })))
    }

    /// Unlock using the OS keychain. Refused unless the user opted in.
    pub async fn unlock(
        State(state): State<AppState>,
        Json(_req): Json<KeychainUnlockRequest>,
    ) -> Result<Json<UnlockResponse>> {
        let config = manager(&state);
        if !config.keychain_unlock_enabled() {
            return Err(ApiError::Forbidden(
                "keychain unlock is disabled; enable it in settings first".to_string(),
            ));
        }

        if let Some(retry_after_secs) = state.unlock_retry_after(CLIENT_KEY) {
            return Err(ApiError::RateLimited { retry_after_secs });
        }

        let password = tokio::task::spawn_blocking(|| Keychain::new().get_credential(ACCOUNT))
            .await
            .map_err(|error| ApiError::Internal(format!("keychain task failed: {}", error)))?
            .map_err(|error| {
                ApiError::Forbidden(format!("no credential in keychain: {}", error))
            })?;

        match state.unlock(password) {
            Ok(session) => {
                state.clear_unlock_failures(CLIENT_KEY);
                let vault = state.get_vault().ok_or(ApiError::VaultLocked)?;

                Ok(Json(UnlockResponse {
                    token: session.id,
                    expires_at: session.expires_at,
                    vault_summary: VaultSummary {
                        item_count: vault.items.len(),
                        folder_count: vault.folders.len(),
                        last_sync: Some(vault.sync_time),
                    },
                }))
            }
            Err(error) => {
                state.record_unlock_failure(CLIENT_KEY);
                Err(error)
            }
        }
    }
}

pub mod websocket {
    use crate::{ApiError, AppState, Result};
    use axum::{
        extract::{ws::{Message, WebSocket, WebSocketUpgrade}, Query, State},
        response::Response,
    };
    use futures_util::{SinkExt, StreamExt};
    use serde::Deserialize;
    use std::time::Duration;

    #[derive(Deserialize)]
    pub struct WsQuery {
        /// One-shot ticket from `POST /api/audit`. Redeemed on connect; never reused.
        pub ticket: Option<String>,
    }

    /// `GET /ws?ticket=…` — subscribe to one audit task's event stream.
    ///
    /// Auth is a single-use ticket rather than the session token: browsers cannot set
    /// headers on `WebSocket`, and the 30-minute session token must not end up in a URL.
    /// When the socket closes the task is cancelled so no further HIBP requests go out.
    pub async fn websocket_handler(
        State(state): State<AppState>,
        Query(query): Query<WsQuery>,
        ws: WebSocketUpgrade,
    ) -> Result<Response> {
        let ticket = query.ticket.ok_or_else(|| ApiError::Unauthorized)?;
        let task_id = state.redeem_ws_ticket(&ticket).ok_or(ApiError::Unauthorized)?;
        let events = state.audit_subscribe(&task_id).ok_or(ApiError::Unauthorized)?;

        Ok(ws.on_upgrade(move |socket| async move {
            let mut socket = socket;
            // Acknowledge the subscription first, so a client can key its UI off it.
            let _ = socket.send(Message::Text(serde_json::json!({ "type": "audit.started" }).to_string())).await;
            handle_socket(socket, state, task_id, events).await
        }))
    }

    async fn handle_socket(
        socket: WebSocket,
        state: AppState,
        task_id: String,
        mut events: tokio::sync::broadcast::Receiver<serde_json::Value>,
    ) {
        // Half-close detection: a client that goes away (popup closed) errors on recv.
        let (mut sender, mut receiver) = socket.split();
        let mut client_gone = false;

        loop {
            tokio::select! {
                maybe_event = events.recv() => {
                    match maybe_event {
                        Ok(event) => {
                            let text = event.to_string();
                            if sender.send(Message::Text(text)).await.is_err() {
                                break;
                            }
                            // Terminal events end the subscription; the server closes too.
                            if event["type"].as_str().is_some_and(|t| t == "audit.done" || t == "audit.error") {
                                let _ = sender.send(Message::Close(None)).await;
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            // The client was too slow; tell it rather than silently drop findings.
                            let _ = sender.send(Message::Text(format!("{{\"type\":\"audit.error\",\"message\":\"client lagged, {n} events dropped\"}}"))).await;
                            break;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                maybe_frame = receiver.next() => {
                    match maybe_frame {
                        Some(Ok(Message::Close(_))) | None => { client_gone = true; break; }
                        Some(Ok(_)) => {}, // ping/pong and stray frames are ignored
                        Some(Err(_)) => { client_gone = true; break; }
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    if sender.send(Message::Ping(vec![])).await.is_err() {
                        client_gone = true;
                        break;
                    }
                }
            }
        }

        if client_gone {
            // Free the worker: it checks the flag before each lookup.
            state.cancel_audit(&task_id);
        }
    }
}
