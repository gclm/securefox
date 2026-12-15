use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Debug, Serialize, Deserialize)]
pub struct UnlockRequest {
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UnlockResponse {
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub vault_summary: VaultSummary,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct VaultSummary {
    pub item_count: usize,
    pub folder_count: usize,
    pub last_sync: Option<DateTime<Utc>>,
}

/// Combined health + vault status, served by `GET /api/status`.
///
/// This single endpoint replaces the former `/health` + `/api/status` pair so the
/// extension can decide its UI state in one round-trip.
///
/// `status` is one of `unconfigured` / `locked` / `unlocked`. The `offline` state
/// is never returned by the server: it is what a client concludes when this
/// endpoint is unreachable.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResponse {
    pub status: VaultStatus,
    pub service: String,
    pub version: String,
    pub vault_exists: bool,
    pub locked: bool,
    pub session_valid: bool,
    /// Absolute path of the vault this service has open. Lets clients tell whether the
    /// running daemon is guarding *their* vault or a different one.
    pub vault_path: String,
    pub keychain_unlock_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

/// Vault lifecycle state as reported over HTTP.
///
/// `bw status` compatibility: this is the field scripts branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VaultStatus {
    /// No vault file on disk yet
    Unconfigured,
    /// Vault exists but is locked
    Locked,
    /// Vault is unlocked and usable
    Unlocked,
}

impl VaultStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            VaultStatus::Unconfigured => "unconfigured",
            VaultStatus::Locked => "locked",
            VaultStatus::Unlocked => "unlocked",
        }
    }
}

impl std::fmt::Display for VaultStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GeneratePasswordRequest {
    pub length: Option<usize>,
    pub include_uppercase: Option<bool>,
    pub include_lowercase: Option<bool>,
    pub include_numbers: Option<bool>,
    pub include_symbols: Option<bool>,
    pub exclude_similar: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GeneratePasswordResponse {
    pub password: String,
    pub strength: PasswordStrength,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PasswordStrength {
    pub score: u8,     // 0-5
    pub label: String, // "Very Weak", "Weak", "Fair", "Good", "Strong", "Very Strong"
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TotpResponse {
    pub code: String,
    pub ttl: u64, // Time to live in seconds
}

#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub struct ListItemsQuery {
    pub folder_id: Option<String>,
    pub search: Option<String>,
    /// Substring of any login URI host, e.g. `github.com`.
    pub domain: Option<String>,
    /// `login` | `card` | `note` | `identity` (or the Bitwarden numeric form).
    pub item_type: Option<String>,
    pub favorite: Option<bool>,
}

/// Request body for creating a new item
#[derive(Debug, Serialize, Deserialize)]
pub struct CreateItemRequest {
    pub name: String,
    #[serde(rename = "type")]
    pub item_type: securefox_core::models::ItemType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,

    // Type-specific fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<securefox_core::models::LoginData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<securefox_core::models::CardData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<securefox_core::models::IdentityData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secure_note: Option<securefox_core::models::SecureNoteData>,

    // Custom fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<securefox_core::models::CustomField>>,

    // Metadata
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprompt: Option<u8>,
}

/// Request body for updating an existing item
#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateItemRequest {
    pub name: String,
    #[serde(rename = "type")]
    pub item_type: securefox_core::models::ItemType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,

    // Type-specific fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<securefox_core::models::LoginData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<securefox_core::models::CardData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<securefox_core::models::IdentityData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secure_note: Option<securefox_core::models::SecureNoteData>,

    // Custom fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<securefox_core::models::CustomField>>,

    // Metadata
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprompt: Option<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SyncResponse {
    pub success: bool,
    pub message: String,
    pub items_synced: usize,
    /// Sync detail fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pulled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pushed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Which side wins when resolving a sync conflict.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResolveChoice {
    Ours,
    Theirs,
}

/// Body of `POST /api/sync/resolve`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResolveRequest {
    pub choice: ResolveChoice,
}

/// Result of a conflict resolution.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResolveResponse {
    pub resolved: bool,
    /// Snapshot written before the vault was overwritten, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

/// Body of `POST /api/folders`.
#[derive(Debug, Serialize, Deserialize)]
pub struct CreateFolderRequest {
    pub name: String,
}

/// Body of `PUT /api/folders/:id`.
#[derive(Debug, Serialize, Deserialize)]
pub struct RenameFolderRequest {
    pub name: String,
}

/// Body of `POST /api/unlock/keychain`.
#[derive(Debug, Serialize, Deserialize, Default)]
pub struct KeychainUnlockRequest {
    /// Persist the shortcut for next time (user must have opted in already).
    #[serde(default)]
    pub remember: bool,
}

/// Request to clone a remote vault
#[derive(Debug, Serialize, Deserialize)]
pub struct CloneRequest {
    pub remote_url: String,
}

/// Response from clone operation
#[derive(Debug, Serialize, Deserialize)]
pub struct CloneResponse {
    pub success: bool,
    pub message: String,
    pub vault_path: String,
}

/// Sync status information.
///
/// `state` is computed from the local repository only (no network I/O) and then
/// promoted to `error` when the last background sync failed. `has_local_changes` /
/// `has_remote_updates` are kept for backward compatibility with existing clients
/// and are derived from `state`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusResponse {
    pub state: String,
    pub configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    pub sync_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_mode: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub dirty_files: usize,
    pub has_local_changes: Option<bool>,
    pub has_remote_updates: Option<bool>,
    /// Files that differ between local HEAD and the pending upstream commit.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct VersionResponse {
    pub version: String,
    pub build_time: Option<String>,
    pub git_commit: Option<String>,
}

/// An unlocked vault session.
///
/// The master password is kept only for the lifetime of the session because the
/// vault has to be re-encrypted on every write. It is wrapped in `Zeroizing` so the
/// buffer is wiped when the session is dropped, and `Debug` is implemented manually
/// so it can never leak into logs.
#[derive(Clone)]
pub struct Session {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub master_password: Zeroizing<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.id)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("master_password", &"<redacted>")
            .finish()
    }
}

impl Session {
    pub fn new(master_password: String, timeout: std::time::Duration) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            created_at: now,
            expires_at: now + chrono::Duration::from_std(timeout).unwrap(),
            master_password: Zeroizing::new(master_password),
        }
    }

    pub fn is_expired(&self) -> bool {
        Utc::now() > self.expires_at
    }

    pub fn refresh(&mut self, timeout: std::time::Duration) {
        self.expires_at = Utc::now() + chrono::Duration::from_std(timeout).unwrap();
    }
}
