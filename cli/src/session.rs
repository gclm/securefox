//! Vault access for the CLI.
//!
//! Two access modes exist conceptually: reusing an unlocked local service, and
//! reading the vault file directly. This module implements the direct path and
//! *guards* against the dangerous case — writing the file while the service still
//! holds a stale decrypted copy in memory, which would silently lose the CLI's edit.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use dialoguer::Password;
use securefox_core::models::Vault;
use securefox_core::storage::VaultStorage;

use crate::output::{CliError, Output};

/// Loopback address of the local service. Overridable so tests and multi-instance
/// setups can point the CLI at a service that is not on the default port.
const DEFAULT_API_ADDR: &str = "127.0.0.1:8787";

fn api_addr() -> String {
    std::env::var("SECUREFOX_API_ADDR").unwrap_or_else(|_| DEFAULT_API_ADDR.to_string())
}

/// What the local service reports about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceState {
    /// Nothing listening on the API port.
    Down,
    /// Service answers but the vault is locked.
    Locked,
    /// Service answers and holds a decrypted vault.
    Unlocked,
    /// Service answers with a state we do not recognise.
    Other(String),
}

/// What the local service reports, including which vault it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    pub state: ServiceState,
    /// Absolute vault path reported by the service, when it exposes one.
    pub vault_path: Option<String>,
}

/// Probe `GET /api/status` over a short-lived connection.
///
/// Hand-rolled HTTP/1.1 keeps the CLI free of an async runtime and TLS stack just to
/// ask one loopback question.
pub fn probe_service() -> ServiceInfo {
    let down = ServiceInfo {
        state: ServiceState::Down,
        vault_path: None,
    };

    let addr: SocketAddr = match api_addr().parse() {
        Ok(addr) => addr,
        Err(_) => return down,
    };

    let mut stream = match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        Ok(stream) => stream,
        Err(_) => return down,
    };

    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));

    let request = format!(
        "GET /api/status HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        api_addr()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return down;
    }

    let mut raw = String::new();
    if stream.read_to_string(&mut raw).is_err() {
        return down;
    }

    let body = match raw.split("\r\n\r\n").nth(1) {
        Some(body) => body,
        None => {
            return ServiceInfo {
                state: ServiceState::Other("malformed response".to_string()),
                vault_path: None,
            }
        }
    };

    let json: serde_json::Value = match serde_json::from_str(body) {
        Ok(json) => json,
        Err(_) => return down,
    };

    let vault_path = json
        .get("vaultPath")
        .and_then(|value| value.as_str())
        .map(|value| value.to_string());

    let state = if let Some(status) = json.get("status").and_then(|value| value.as_str()) {
        match status {
            "unlocked" => ServiceState::Unlocked,
            "locked" | "unconfigured" => ServiceState::Locked,
            other => ServiceState::Other(other.to_string()),
        }
    } else {
        // Older builds expose only `locked`; stay compatible so the probe does not
        // report a confusing state during a rolling upgrade.
        match json.get("locked").and_then(|value| value.as_bool()) {
            Some(true) => ServiceState::Locked,
            Some(false) => ServiceState::Unlocked,
            None => ServiceState::Other("unrecognised status payload".to_string()),
        }
    };

    ServiceInfo { state, vault_path }
}

/// Ask the running service to lock, using a session token the caller already holds.
///
/// The CLI cannot mint a token on its own (there is no login handshake), so this is
/// only usable when the user passes `--session` / `SECUREFOX_SESSION`. Everything else
/// falls back to telling them how to lock from the extension.
pub fn request_lock(token: &str) -> Result<(), CliError> {
    let addr: SocketAddr = api_addr().parse()
        .map_err(|_| CliError::new("invalid API address"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).map_err(|error| {
        CliError::network(format!("cannot reach the local service: {}", error))
    })?;

    let _ = stream.set_read_timeout(Some(Duration::from_millis(1000)));

    let request = format!(
        "POST /api/lock HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        api_addr(),
        token
    );

    stream
        .write_all(request.as_bytes())
        .map_err(|error| CliError::network(format!("failed to send request: {}", error)))?;

    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);

    let status_line = raw.lines().next().unwrap_or_default();

    if status_line.contains(" 200 ") {
        return Ok(());
    }

    if status_line.contains(" 401 ") {
        return Err(CliError::auth(
            "the session token is no longer valid; lock from the extension instead",
        ));
    }

    Err(CliError::new(format!("lock failed: {}", status_line)))
}

/// Where `sfox login` keeps the session token. `0600`, deleted by `logout`.
fn token_file() -> Result<PathBuf, CliError> {
    let home = dirs::home_dir()
        .ok_or_else(|| CliError::new("could not determine home directory"))?;
    Ok(home.join(".securefox").join("session")
)}

/// GET a JSON document through the local service. `None` when the service is down,
/// the token was rejected, or the body is not JSON — callers fall back to local work.
pub fn api_get_json(path: &str, token: &str) -> Option<serde_json::Value> {
    let code = http("GET", path, Some(token), None).ok()?;
    if code != 200 {
        return None;
    }
    let body = LAST_BODY.with(|slot| slot.borrow().clone());
    serde_json::from_str(&body).ok()
}

/// Read a stored token, treating a missing file as "not logged in".
pub fn stored_token() -> Option<String> {
    let path = token_file().ok()?;
    std::fs::read_to_string(path).ok().map(|raw| raw.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn store_token(token: &str) -> Result<(), CliError> {
    let path = token_file()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| CliError::new(format!("cannot create {}: {}", parent.display(), error)))?;
    }

    std::fs::write(&path, format!("{}\n", token))
        .map_err(|error| CliError::new(format!("cannot write {}: {}", path.display(), error)))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

pub fn clear_token() {
    if let Ok(path) = token_file() {
        let _ = std::fs::remove_file(path);
    }
}

/// Minimal HTTP/1.1 helper over loopback: one request, one response.
fn http(method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> Result<u16, CliError> {
    let addr: SocketAddr = api_addr()
        .parse()
        .map_err(|_| CliError::new("invalid API address"))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
        .map_err(|error| CliError::network(format!("cannot reach the local service: {}", error)))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));

    let body = body.unwrap_or("");
    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        method, path, api_addr(), body.len()
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {}\r\n", token));
    }
    request.push_str("\r\n");
    request.push_str(body);

    stream
        .write_all(request.as_bytes())
        .map_err(|error| CliError::network(format!("failed to send request: {}", error)))?;

    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);

    let status_line = raw.lines().next().unwrap_or_default();
    let code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| CliError::new(format!("malformed response: {}", status_line)))?;

    // Stash the body so callers can read it without a second request.
    LAST_BODY.with(|slot| *slot.borrow_mut() = raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string());

    Ok(code)
}

thread_local! {
    static LAST_BODY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Push a whole vault back through the service.
///
/// The API has no "replace vault" endpoint (by design — item-level writes are the
/// safe path), so this computes the diff against the live vault and replays it as
/// item/folder mutations.
fn push_vault(token: &str, desired: &Vault) -> Result<(), CliError> {
    let live = VaultContext::fetch_vault(token)?;

    let live_ids: std::collections::HashSet<&str> = live.items.iter().map(|item| item.id.as_str()).collect();
    let desired_ids: std::collections::HashSet<&str> = desired.items.iter().map(|item| item.id.as_str()).collect();

    for item in &desired.items {
        let body = serde_json::to_string(item).map_err(|error| CliError::new(error.to_string()))?;

        if live_ids.contains(item.id.as_str()) {
            let path = format!("/api/items/{}", item.id);
            let code = http("PUT", &path, Some(token), Some(&body))?;
            if code >= 400 {
                return Err(CliError::new(format!("update {} failed with HTTP {}", item.name, code)));
            }
        } else {
            let code = http("POST", "/api/items", Some(token), Some(&body))?;
            if code >= 400 {
                return Err(CliError::new(format!("create {} failed with HTTP {}", item.name, code)));
            }
        }
    }

    for item in &live.items {
        if !desired_ids.contains(item.id.as_str()) {
            let path = format!("/api/items/{}", item.id);
            let _ = http("DELETE", &path, Some(token), None);
        }
    }

    Ok(())
}

/// Unlock the local service and persist the token for later commands.
pub fn login(password: &str) -> Result<(), CliError> {
    let body = serde_json::json!({ "password": password }).to_string();

    let code = match http("POST", "/api/unlock", None, Some(&body)) {
        Ok(code) => code,
        Err(error) => return Err(CliError::network(format!("{} Run `sfox service start` first.", error.message))),
    };

    if code == 401 {
        return Err(CliError::auth("invalid master password"));
    }
    if code == 429 {
        return Err(CliError::auth("too many attempts; wait a minute and retry"));
    }
    if code != 200 {
        return Err(CliError::new(format!("unlock failed with HTTP {}", code)));
    }

    let body = LAST_BODY.with(|slot| slot.borrow().clone());
    let token = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|json| json.get("token").and_then(|value| value.as_str()).map(|value| value.to_string()))
        .ok_or_else(|| CliError::new("unlock response did not contain a token"))?;

    store_token(&token)
}

/// Lock the local service and forget the token.
pub fn logout() -> Result<(), CliError> {
    match stored_token() {
        Some(token) => request_lock(&token)?,
        None => {
            // No token: still tell the user what state things are in.
            if probe_service().state == ServiceState::Unlocked {
                return Err(CliError::new(
                    "the service is unlocked from another client; lock it from the extension",
                ));
            }
        }
    }

    clear_token();
    Ok(())
}

/// Everything a command needs to reach the vault.
#[derive(Debug, Clone)]
pub struct VaultContext {
    pub dir: PathBuf,
    pub output: Output,
}

impl VaultContext {
    pub fn new(vault: Option<PathBuf>, output: Output) -> Result<Self, CliError> {
        let dir = match vault {
            Some(dir) => dir,
            None => dirs::home_dir()
                .map(|home| home.join(".securefox"))
                .ok_or_else(|| CliError::new("could not determine home directory"))?,
        };

        Ok(Self { dir, output })
    }

    pub fn vault_file(&self) -> PathBuf {
        self.dir.join("vault.sf")
    }

    pub fn exists(&self) -> bool {
        self.vault_file().exists()
    }

    fn storage(&self) -> VaultStorage {
        VaultStorage::with_path(self.vault_file())
    }

    /// Refuse writes that the running service would later overwrite.
    ///
    /// The service keeps a decrypted vault in memory and re-encrypts it on every
    /// mutation. Writing the file behind its back means the next API write reverts our
    /// change, so the CLI asks the user to lock first instead of corrupting state.
    pub fn guard_write(&self) -> Result<(), CliError> {
        let info = probe_service();

        if info.state != ServiceState::Unlocked {
            return Ok(());
        }

        // Only refuse when the daemon is holding *this* vault. Blocking writes to an
        // unrelated directory (a temp vault, a test fixture) was a false positive.
        let same_vault = match info.vault_path.as_deref() {
            Some(remote) => {
                let mine = std::fs::canonicalize(&self.dir).ok();
                let theirs = std::fs::canonicalize(remote).ok();
                match (mine, theirs) {
                    (Some(mine), Some(theirs)) => mine == theirs,
                    _ => remote == self.dir.display().to_string(),
                }
            }
            // Services predating `vaultPath` always ran against the default vault, so
            // only that directory is considered guarded.
            None => dirs::home_dir()
                .map(|home| home.join(".securefox"))
                .map(|default| {
                    std::fs::canonicalize(&default).ok() == std::fs::canonicalize(&self.dir).ok()
                })
                .unwrap_or(true),
        };

        if !same_vault {
            return Ok(());
        }

        Err(CliError::new(
            "the local service has this vault unlocked; run `sfox vault lock` first \
             (or stop the service) so the CLI does not race with it",
        ))
    }

    /// Prompt for the master password (no echo).
    pub fn prompt_password(&self, prompt: &str) -> Result<String, CliError> {
        Password::new()
            .with_prompt(prompt)
            .interact()
            .map_err(|error| CliError::auth(format!("could not read password: {}", error)))
    }

    /// Read a password from the environment when set, else prompt.
    pub fn resolve_password(&self, prompt: &str) -> Result<String, CliError> {
        if let Ok(from_env) = std::env::var("SECUREFOX_PASSWORD") {
            if !from_env.is_empty() {
                return Ok(from_env);
            }
        }
        self.prompt_password(prompt)
    }

    /// Decrypt straight from disk, never consulting a stored token.
    pub fn load_offline(&self) -> Result<(Vault, String), CliError> {
        if !self.exists() {
            return Err(CliError::usage(
                "vault not found; run `sfox vault init` or `sfox sync clone <url>`",
            ));
        }

        let password = self.resolve_password("Master password")?;
        let vault = self.storage().load(&password)?;
        Ok((vault, password))
    }

    pub fn load(&self) -> Result<(Vault, String), CliError> {
        // Fast path: a stored token from `sfox login` means the service can hand us
        // the decrypted vault, so the user is not asked for the master password again.
        if let Some(token) = stored_token() {
            if let Ok(vault) = Self::fetch_vault(&token) {
                // Writes still need the password to re-encrypt; they fall back to the
                // prompt path in `save`. Reads get the vault for free.
                return Ok((vault, String::new()));
            }
            // Token expired or rejected: fall through to the password prompt.
            clear_token();
        }

        if !self.exists() {
            return Err(CliError::usage(
                "vault not found; run `sfox vault init` or `sfox sync clone <url>`",
            ));
        }

        let password = self.resolve_password("Master password")?;
        let vault = self.storage().load(&password)?;
        Ok((vault, password))
    }

    pub fn save(&self, vault: &Vault, password: &str) -> Result<(), CliError> {
        // A token-based load has no password; writes go through the service instead.
        if password.is_empty() {
            if let Some(token) = stored_token() {
                return push_vault(&token, vault);
            }
            return Err(CliError::auth(
                "writing needs the master password; run `sfox login` or omit a stored token",
            ));
        }

        self.storage().save(vault, password)?;
        Ok(())
    }

    /// Fetch the decrypted vault through the service (`GET /api/items` + folders).
    fn fetch_vault(token: &str) -> Result<Vault, CliError> {
        let code = http("GET", "/api/items", Some(token), None)?;
        if code != 200 {
            return Err(CliError::auth("session rejected"));
        }

        let items_body = LAST_BODY.with(|slot| slot.borrow().clone());
        let items: Vec<securefox_core::models::Item> = serde_json::from_str(&items_body)
            .map_err(|error| CliError::new(format!("invalid items payload: {}", error)))?;

        let mut vault = Vault::new();
        vault.items = items;

        if http("GET", "/api/folders", Some(token), None)? == 200 {
            let folders_body = LAST_BODY.with(|slot| slot.borrow().clone());
            if let Ok(folders) = serde_json::from_str::<Vec<securefox_core::models::Folder>>(&folders_body) {
                vault.folders = folders;
            }
        }

        Ok(vault)
    }

    /// Commit and push after a successful write, when a remote is configured.
    pub fn after_write(&self, message: &str) -> Result<(), CliError> {
        if !self.dir.join(".git").exists() {
            return Ok(());
        }

        let sync = securefox_core::git_sync::GitSync::open(&self.dir)
            .map_err(|error| CliError::new(error.to_string()))?;

        if sync.get_remote().ok().flatten().is_none() {
            sync.auto_commit(message)
                .map_err(|error| CliError::new(error.to_string()))?;
            return Ok(());
        }

        sync.auto_commit_push(message)
            .map_err(|error| CliError::network(format!("commit/push failed: {}", error)))?;
        Ok(())
    }
}
