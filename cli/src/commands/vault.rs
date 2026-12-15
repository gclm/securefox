//! `sfox vault ...` — lifecycle and import/export.

use dialoguer::Password;
use securefox_core::crypto::KdfParams;
use securefox_core::importers::bitwarden::BitwardenImporter;
use securefox_core::importers::Importer;
use securefox_core::models::Vault;
use securefox_core::storage::VaultStorage;

use crate::output::CliError;
use crate::session::VaultContext;
use crate::VaultCommand;

pub fn run(ctx: &VaultContext, command: VaultCommand) -> Result<(), CliError> {
    match command {
        VaultCommand::Init { remote, kdf } => init(ctx, remote, &kdf),
        VaultCommand::Verify => verify(ctx),
        VaultCommand::Import { file, from } => import(ctx, &file, &from),
        VaultCommand::Export { file, to } => export(ctx, &file, &to),
    }
}

fn init(ctx: &VaultContext, remote: Option<String>, kdf: &str) -> Result<(), CliError> {
    if ctx.exists() {
        return Err(CliError::new(format!(
            "vault already exists at {}",
            ctx.vault_file().display()
        )));
    }

    let password = Password::new()
        .with_prompt("Master password")
        .with_confirmation("Confirm master password", "passwords do not match")
        .interact()
        .map_err(|error| CliError::new(format!("could not read password: {}", error)))?;

    if password.len() < 8 {
        return Err(CliError::usage("master password must be at least 8 characters"));
    }

    let params = match kdf.to_ascii_lowercase().as_str() {
        "argon2" | "argon2id" => KdfParams::argon2(),
        "pbkdf2" => KdfParams::pbkdf2(),
        other => return Err(CliError::usage(format!("unknown kdf: {}", other))),
    };

    let vault = Vault::new();
    VaultStorage::with_path(ctx.vault_file()).save_with_kdf(&vault, &password, params)?;

    if let Some(remote) = remote {
        let sync = securefox_core::git_sync::GitSync::init(&ctx.dir)
            .map_err(|error| CliError::new(error.to_string()))?;
        sync.set_remote(&remote)
            .map_err(|error| CliError::new(error.to_string()))?;

        let manager = securefox_core::config::ConfigManager::with_vault_dir(&ctx.dir);
        manager
            .update_remote_url(Some(remote.clone()))
            .map_err(|error| CliError::new(error.to_string()))?;

        ctx.output.line(format!("remote set to {}", remote));
    }

    ctx.output.line(format!("initialised vault at {}", ctx.dir.display()));
    Ok(())
}

/// `sfox login`: unlock the service once and keep the token so later commands
/// do not prompt for the master password.
pub fn login(ctx: &VaultContext) -> Result<(), CliError> {
    if !ctx.exists() {
        return Err(CliError::usage(
            "vault not found; run `sfox vault init` or `sfox sync clone <url>`",
        ));
    }

    // Honour SECUREFOX_PASSWORD like every other command, so scripts can log in too.
    let password = ctx.resolve_password("Master password")?;
    crate::session::login(&password)?;

    ctx.output.line("logged in; later commands reuse this session until `sfox logout`");
    Ok(())
}

/// `sfox logout`: lock the service and drop the stored token.
pub fn logout(ctx: &VaultContext) -> Result<(), CliError> {
    crate::session::logout()?;
    ctx.output.line("logged out");
    Ok(())
}

/// `sfox vault verify`: prove the password decrypts the vault, without a session.
fn verify(ctx: &VaultContext) -> Result<(), CliError> {
    let (vault, _password) = ctx.load_offline()?;

    ctx.output.line(format!(
        "ok: {} items, {} folders",
        vault.items.len(),
        vault.folders.len()
    ));

    Ok(())
}

fn import(ctx: &VaultContext, file: &std::path::Path, format: &str) -> Result<(), CliError> {
    ctx.guard_write()?;

    if format.to_ascii_lowercase() != "bitwarden" {
        return Err(CliError::usage(format!(
            "unsupported import format: {} (only bitwarden)",
            format
        )));
    }

    let data = std::fs::read_to_string(file).map_err(|error| {
        CliError::new(format!("failed to read {}: {}", file.display(), error))
    })?;

    let imported = BitwardenImporter::new()
        .import(&data)
        .map_err(|error| CliError::new(format!("parse failed: {}", error)))?;

    let (mut vault, master) = if ctx.exists() {
        ctx.load()?
    } else {
        let password = Password::new()
            .with_prompt("Master password for the new vault")
            .with_confirmation("Confirm", "passwords do not match")
            .interact()
            .map_err(|error| CliError::new(format!("could not read password: {}", error)))?;
        (Vault::new(), password)
    };

    let added = imported.items.len();
    for item in imported.items {
        vault.add_item(item);
    }
    for folder in imported.folders {
        vault.add_folder(folder);
    }

    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: import {} items", added))?;

    ctx.output.line(format!("imported {} items", added));
    Ok(())
}

fn export(ctx: &VaultContext, file: &std::path::Path, format: &str) -> Result<(), CliError> {
    if format.to_ascii_lowercase() != "bitwarden" {
        return Err(CliError::usage(format!(
            "unsupported export format: {} (only bitwarden)",
            format
        )));
    }

    let (vault, _password) = ctx.load()?;

    // The on-disk model is already Bitwarden-shaped, so a plain serialisation
    // round-trips through our own importer.
    let json = serde_json::to_string_pretty(&vault)
        .map_err(|error| CliError::new(format!("serialise failed: {}", error)))?;

    std::fs::write(file, json).map_err(|error| {
        CliError::new(format!("failed to write {}: {}", file.display(), error))
    })?;

    ctx.output.line(format!("exported to {}", file.display()));
    Ok(())
}
