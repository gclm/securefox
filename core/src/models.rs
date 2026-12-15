//! Data models compatible with Bitwarden format

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Main vault container
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Vault {
    pub encrypted: bool,
    pub folders: Vec<Folder>,
    pub items: Vec<Item>,
    pub version: String,
    pub sync_time: DateTime<Utc>,
}

impl Vault {
    pub fn new() -> Self {
        Self {
            encrypted: false,
            folders: Vec::new(),
            items: Vec::new(),
            version: "1.0.0".to_string(),
            sync_time: Utc::now(),
        }
    }

    pub fn add_item(&mut self, item: Item) {
        self.items.push(item);
        self.sync_time = Utc::now();
    }

    pub fn remove_item(&mut self, id: &str) -> Option<Item> {
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            self.sync_time = Utc::now();
            return Some(self.items.remove(pos));
        }
        None
    }

    pub fn get_item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn get_item_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.sync_time = Utc::now();
        self.items.iter_mut().find(|i| i.id == id)
    }

    /// Append a folder, rejecting duplicate names (case-insensitive).
    pub fn add_folder(&mut self, folder: Folder) -> bool {
        if self
            .folders
            .iter()
            .any(|f| f.name.eq_ignore_ascii_case(&folder.name))
        {
            return false;
        }
        self.folders.push(folder);
        self.sync_time = Utc::now();
        true
    }

    /// Rename a folder; returns `false` for unknown ids or name collisions.
    pub fn rename_folder(&mut self, id: &str, name: &str) -> bool {
        if self
            .folders
            .iter()
            .any(|f| f.id != id && f.name.eq_ignore_ascii_case(name))
        {
            return false;
        }

        match self.folders.iter_mut().find(|f| f.id == id) {
            Some(folder) => {
                folder.name = name.to_string();
                self.sync_time = Utc::now();
                true
            }
            None => false,
        }
    }

    /// Delete a folder and detach its items (items are never deleted with it).
    pub fn remove_folder(&mut self, id: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|f| f.id != id);

        if self.folders.len() == before {
            return false;
        }

        for item in self.items.iter_mut() {
            if item.folder_id.as_deref() == Some(id) {
                item.folder_id = None;
            }
        }

        self.sync_time = Utc::now();
        true
    }
}

impl Default for Vault {
    fn default() -> Self {
        Self::new()
    }
}

/// Folder for organizing items
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: String,
    pub name: String,
}

impl Folder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
        }
    }
}

/// Item types matching Bitwarden
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct ItemType(pub u8);

impl ItemType {
    pub const LOGIN: Self = Self(1);
    pub const SECURE_NOTE: Self = Self(2);
    pub const CARD: Self = Self(3);
    pub const IDENTITY: Self = Self(4);
}

/// Main item structure
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    #[serde(rename = "type")]
    pub item_type: ItemType,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    pub favorite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,

    // Type-specific fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<LoginData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<CardData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<IdentityData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secure_note: Option<SecureNoteData>,

    // Custom fields
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<CustomField>>,

    // Metadata
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reprompt: Option<u8>,

    /// Previous login passwords, newest first (Bitwarden-compatible `passwordHistory`).
    /// Only present for items that have had their password rotated at least once.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub password_history: Option<Vec<PasswordHistoryEntry>>,

    pub creation_date: DateTime<Utc>,
    pub revision_date: DateTime<Utc>,
}

impl Item {
    pub fn new_login(name: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            item_type: ItemType::LOGIN,
            name: name.into(),
            folder_id: None,
            favorite: false,
            notes: None,
            login: Some(LoginData::default()),
            card: None,
            identity: None,
            secure_note: None,
            fields: None,
            reprompt: None,
            password_history: None,
            creation_date: now,
            revision_date: now,
        }
    }

    pub fn new_secure_note(name: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            item_type: ItemType::SECURE_NOTE,
            name: name.into(),
            folder_id: None,
            favorite: false,
            notes: None,
            login: None,
            card: None,
            identity: None,
            secure_note: Some(SecureNoteData {
                type_: SecureNoteType::GENERIC,
            }),
            fields: None,
            reprompt: None,
            password_history: None,
            creation_date: now,
            revision_date: now,
        }
    }

    /// Archive the item's current login password into `password_history`.
    ///
    /// Must be called **before** `login.password` is replaced. Keeps the newest
    /// entry first, de-duplicates consecutive identical values, and truncates to
    /// `PASSWORD_HISTORY_LIMIT`.
    ///
    /// Returns `true` when an entry was appended.
    pub fn archive_current_password(&mut self) -> bool {
        let current = match self.login.as_ref().and_then(|l| l.password.as_deref()) {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => return false,
        };

        let history = self.password_history.get_or_insert_with(Vec::new);

        // Avoid duplicating the most recent entry (e.g. re-saving an unchanged value
        // after a failed write).
        if history
            .first()
            .map(|e| e.password == current)
            .unwrap_or(false)
        {
            return false;
        }

        history.insert(0, PasswordHistoryEntry::new(current));
        history.truncate(PASSWORD_HISTORY_LIMIT);
        true
    }
}

/// Login-specific data
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totp: Option<String>, // otpauth://totp/... format
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uris: Option<Vec<LoginUri>>,
}

/// Login URI with matching options
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginUri {
    pub uri: String,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_type: Option<UriMatchType>,
}

/// URI matching types
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UriMatchType(pub u8);

impl UriMatchType {
    pub const BASE_DOMAIN: Self = Self(0);
    pub const HOST: Self = Self(1);
    pub const STARTS_WITH: Self = Self(2);
    pub const EXACT: Self = Self(3);
    pub const REGEX: Self = Self(4);
    pub const NEVER: Self = Self(5);
}

/// A previously used login password.
///
/// Field names follow Bitwarden's `passwordHistory` entries so that exports/imports
/// round-trip without translation.
///
/// Note: the whole decrypted `Vault` lives in plaintext in process memory while
/// unlocked, so per-field `Zeroize` here would not add real protection; history
/// entries are dropped together with the vault on lock.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordHistoryEntry {
    pub password: String,
    pub last_used_date: DateTime<Utc>,
}

impl PasswordHistoryEntry {
    pub fn new(password: impl Into<String>) -> Self {
        Self {
            password: password.into(),
            last_used_date: Utc::now(),
        }
    }
}

/// Number of `passwordHistory` entries kept per item
pub const PASSWORD_HISTORY_LIMIT: usize = 5;

/// Card data
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cardholder_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp_month: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp_year: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
}

/// Identity data
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub middle_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
}

/// Secure note data
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecureNoteData {
    #[serde(rename = "type")]
    pub type_: SecureNoteType,
}

/// Secure note types
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecureNoteType(pub u8);

impl SecureNoteType {
    pub const GENERIC: Self = Self(0);
}

impl Default for SecureNoteType {
    fn default() -> Self {
        Self::GENERIC
    }
}

/// Custom field types
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomField {
    pub name: String,
    pub value: String,
    #[serde(rename = "type")]
    pub field_type: FieldType,
}

/// Field types
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FieldType(pub u8);

impl FieldType {
    pub const TEXT: Self = Self(0);
    pub const HIDDEN: Self = Self(1);
    pub const BOOLEAN: Self = Self(2);
}

/// Sync configuration for git synchronization
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncConfig {
    pub enabled: bool,
    pub mode: SyncMode,
}

impl SyncConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            mode: SyncMode::Manual,
        }
    }

    pub fn manual() -> Self {
        Self {
            enabled: true,
            mode: SyncMode::Manual,
        }
    }

    pub fn auto(interval_seconds: u64) -> Self {
        Self {
            enabled: true,
            mode: SyncMode::Auto { interval_seconds },
        }
    }
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self::manual()
    }
}

/// Synchronization modes
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SyncMode {
    /// Manual synchronization only
    Manual,

    /// Automatic sync: pull at intervals + push on changes
    Auto {
        #[serde(rename = "intervalSeconds")]
        interval_seconds: u64,
    },
}

impl SyncMode {
    pub fn is_auto_pull(&self) -> bool {
        matches!(self, SyncMode::Auto { .. })
    }

    pub fn is_push_on_change(&self) -> bool {
        matches!(self, SyncMode::Auto { .. })
    }

    pub fn interval_seconds(&self) -> Option<u64> {
        match self {
            SyncMode::Auto { interval_seconds } => Some(*interval_seconds),
            _ => None,
        }
    }
}

/// Configuration file stored in ~/.securefox/config
/// This contains sync-related configuration that doesn't need encryption
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncConfigFile {
    /// Git remote URL
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,

    /// Auto-sync configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_config: Option<SyncConfig>,

    /// Timestamp of the last successful sync (set by push/pull, read by `/api/status`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<chrono::DateTime<chrono::Utc>>,

    /// Whether the extension/server may unlock via the OS keychain.
    /// Absent means disabled (secure default, FR-16).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keychain_unlock_enabled: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vault_creation() {
        let vault = Vault::new();
        assert_eq!(vault.items.len(), 0);
        assert_eq!(vault.folders.len(), 0);
        assert!(!vault.encrypted);
    }

    #[test]
    fn test_item_creation() {
        let item = Item::new_login("test@example.com");
        assert_eq!(item.item_type, ItemType::LOGIN);
        assert!(item.login.is_some());
    }

    #[test]
    fn test_json_serialization() {
        let mut vault = Vault::new();
        let mut item = Item::new_login("GitHub");
        if let Some(ref mut login) = item.login {
            login.username = Some("user@example.com".to_string());
            login.password = Some("secure123".to_string());
            login.totp = Some("otpauth://totp/GitHub:user?secret=JBSWY3DPEHPK3PXP".to_string());
        }
        vault.add_item(item);

        let json = serde_json::to_string_pretty(&vault).unwrap();
        let deserialized: Vault = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.items.len(), 1);
        assert_eq!(deserialized.items[0].name, "GitHub");
    }

    fn login_item_with_password(password: &str) -> Item {
        let mut item = Item::new_login("GitHub");
        item.login.as_mut().unwrap().password = Some(password.to_string());
        item
    }

    #[test]
    fn test_archive_current_password_keeps_newest_first() {
        let mut item = login_item_with_password("OldPass1");
        assert!(item.archive_current_password());

        item.login.as_mut().unwrap().password = Some("NewPass2".to_string());
        assert!(item.archive_current_password());

        let history = item.password_history.as_ref().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].password, "NewPass2", "newest entry first");
        assert_eq!(history[1].password, "OldPass1");
    }

    #[test]
    fn test_archive_current_password_deduplicates_consecutive() {
        let mut item = login_item_with_password("OldPass1");
        assert!(item.archive_current_password());
        assert!(!item.archive_current_password(), "same value must not duplicate");
        assert_eq!(item.password_history.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn test_archive_current_password_truncates_to_limit() {
        let mut item = Item::new_login("GitHub");
        for i in 0..10 {
            item.login.as_mut().unwrap().password = Some(format!("password-{i}"));
            item.archive_current_password();
        }

        let history = item.password_history.as_ref().unwrap();
        assert_eq!(history.len(), PASSWORD_HISTORY_LIMIT);
        assert_eq!(history[0].password, "password-9");
        assert_eq!(history[4].password, "password-5");
    }

    #[test]
    fn test_archive_current_password_skips_empty() {
        let mut item = Item::new_login("GitHub");
        assert!(!item.archive_current_password());
        assert!(item.password_history.is_none());
    }

    #[test]
    fn test_password_history_serializes_as_camel_case() {
        let mut item = login_item_with_password("OldPass1");
        item.archive_current_password();
        let json = serde_json::to_value(&item).unwrap();
        let history = json.get("passwordHistory").expect("passwordHistory key");
        assert!(history[0].get("lastUsedDate").is_some(), "camelCase field");
        assert!(history[0].get("password").is_some());
    }

    #[test]
    fn test_item_without_history_omits_field() {
        let item = Item::new_login("GitHub");
        let json = serde_json::to_value(&item).unwrap();
        assert!(json.get("passwordHistory").is_none());
    }
}
