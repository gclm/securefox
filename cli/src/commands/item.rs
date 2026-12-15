//! `sfox item ...` — CRUD over vault items.
//!
//! Query resolution is fuzzy: one substring match acts directly, several matches open a
//! picker on a TTY and fail with exit code 3 elsewhere (FR-23).

use std::io::IsTerminal;
use std::path::PathBuf;

use dialoguer::Confirm;
use securefox_core::models::{Item, ItemType, LoginData, LoginUri, Vault};
use securefox_core::totp::TotpConfig;

use crate::commands::generate::copy_secret;
use crate::output::{CliError, Format};
use crate::session::VaultContext;
use crate::ItemCommand;

fn item_type_from(value: &str) -> Result<ItemType, CliError> {
    match value.to_ascii_lowercase().as_str() {
        "login" => Ok(ItemType::LOGIN),
        "note" | "secure_note" | "securenote" => Ok(ItemType::SECURE_NOTE),
        "card" => Ok(ItemType::CARD),
        "identity" => Ok(ItemType::IDENTITY),
        other => Err(CliError::usage(format!("unknown item type: {}", other))),
    }
}

/// Matches on name, username, any URI, or an exact id.
fn matches(item: &Item, needle: &str) -> bool {
    if item.id == needle {
        return true;
    }

    let needle = needle.to_lowercase();
    if item.name.to_lowercase().contains(&needle) {
        return true;
    }

    if let Some(login) = item.login.as_ref() {
        if let Some(username) = login.username.as_ref() {
            if username.to_lowercase().contains(&needle) {
                return true;
            }
        }

        if let Some(uris) = login.uris.as_ref() {
            if uris
                .iter()
                .any(|uri| uri.uri.to_lowercase().contains(&needle))
            {
                return true;
            }
        }
    }

    false
}

/// Resolve a query to exactly one item index.
fn resolve(items: &[Item], query: &str) -> Result<usize, CliError> {
    let hits: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches(item, query))
        .map(|(index, _)| index)
        .collect();

    match hits.len() {
        0 => Err(CliError::new(format!("no item matches {:?}", query))),
        1 => Ok(hits[0]),
        _ => {
            let labels: Vec<String> = hits
                .iter()
                .map(|index| {
                    let item = &items[*index];
                    let username = item
                        .login
                        .as_ref()
                        .and_then(|login| login.username.clone())
                        .unwrap_or_else(|| "-".to_string());
                    format!("{} ({})", item.name, username)
                })
                .collect();

            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                let choice = dialoguer::Select::new()
                    .with_prompt(format!("{} items match {:?}", hits.len(), query))
                    .items(&labels)
                    .default(0)
                    .interact()
                    .map_err(|error| CliError::new(format!("selection aborted: {}", error)))?;
                Ok(hits[choice])
            } else {
                let ids: Vec<String> = hits
                    .iter()
                    .map(|index| format!("{}={}", labels[*index], items[*index].id))
                    .collect();
                Err(CliError::ambiguous(format!(
                    "{:?} is ambiguous: {}",
                    query,
                    ids.join(", ")
                )))
            }
        }
    }
}

fn field_of(item: &Item, field: &str) -> Result<String, CliError> {
    let login = item.login.as_ref();

    // `totp` returns the live 6-digit code, not the otpauth:// seed: what a human
    // wants on a terminal is the code to type right now. Use `--field totp-uri` for
    // the raw seed.
    match field.to_ascii_lowercase().as_str() {
        "totp" | "otp" => {
            let uri = login
                .and_then(|login| login.totp.as_deref())
                .ok_or_else(|| CliError::new("item has no TOTP secret"))?;
            return Ok(TotpConfig::from_uri(uri)
                .map_err(|error| CliError::new(format!("invalid TOTP uri: {}", error)))?
                .generate()?
            );
        }
        "totp-uri" | "otpauth" => {
            return login
                .and_then(|login| login.totp.clone())
                .ok_or_else(|| CliError::new("item has no TOTP secret"));
        }
        _ => {}
    }

    let value = match field.to_ascii_lowercase().as_str() {
        "name" => Some(item.name.clone()),
        "notes" => item.notes.clone(),
        "username" => login.and_then(|login| login.username.clone()),
        "password" => login.and_then(|login| login.password.clone()),
        "totp" | "otp" | "totp-uri" | "otpauth" => unreachable!("handled above"),
        "uri" => login
            .and_then(|login| login.uris.as_ref())
            .and_then(|uris| uris.first())
            .map(|uri| uri.uri.clone()),
        other => return Err(CliError::usage(format!("unknown field: {}", other))),
    };

    value.ok_or_else(|| CliError::new(format!("item has no field {:?}", field)))
}

fn folder_id_for(vault: &Vault, name: &str) -> Result<String, CliError> {
    vault
        .folders
        .iter()
        .find(|folder| folder.name.eq_ignore_ascii_case(name))
        .map(|folder| folder.id.clone())
        .ok_or_else(|| CliError::usage(format!("no such folder: {}", name)))
}

fn read_json_item(path: &PathBuf) -> Result<Item, CliError> {
    let raw = if path.as_os_str() == "-" {
        use std::io::Read;
        let mut buffer = String::new();
        std::io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|error| CliError::new(format!("failed to read stdin: {}", error)))?;
        buffer
    } else {
        std::fs::read_to_string(path).map_err(|error| {
            CliError::new(format!("failed to read {}: {}", path.display(), error))
        })?
    };

    serde_json::from_str(&raw)
        .map_err(|error| CliError::new(format!("invalid item JSON: {}", error)))
}

fn generate_password(length: usize) -> Result<String, CliError> {
    let generator = passwords::PasswordGenerator {
        length,
        numbers: true,
        lowercase_letters: true,
        uppercase_letters: true,
        symbols: true,
        spaces: false,
        exclude_similar_characters: true,
        strict: true,
    };

    generator
        .generate_one()
        .map_err(|error| CliError::new(format!("password generation failed: {}", error)))
}

pub fn run(ctx: &VaultContext, command: ItemCommand) -> Result<(), CliError> {
    match command {
        ItemCommand::List {
            query,
            item_type,
            folder,
            favorite,
        } => list(ctx, query, item_type, folder, favorite),
        ItemCommand::Get {
            query,
            reveal,
            copy,
            field,
        } => get(ctx, &query, reveal, copy, field),
        ItemCommand::Create {
            name,
            item_type,
            username,
            password,
            generate,
            urls,
            totp,
            folder,
            favorite,
            from_json,
        } => create(
            ctx, name, item_type, username, password, generate, urls, totp, folder, favorite,
            from_json,
        ),
        ItemCommand::Edit {
            query,
            name,
            username,
            password,
            generate,
            urls,
            totp,
            folder,
            favorite,
            from_json,
        } => edit(
            ctx, &query, name, username, password, generate, urls, totp, folder, favorite,
            from_json,
        ),
        ItemCommand::Delete { query, force } => delete(ctx, &query, force),
    }
}

fn list(
    ctx: &VaultContext,
    query: Option<String>,
    item_type: Option<String>,
    folder: Option<String>,
    favorite: bool,
) -> Result<(), CliError> {
    let (vault, _password) = ctx.load()?;

    let wanted_type = match item_type.as_deref() {
        Some(value) => Some(item_type_from(value)?),
        None => None,
    };

    let folder_name = folder.clone();

    let mut items: Vec<&Item> = vault
        .items
        .iter()
        .filter(|item| match wanted_type {
            Some(wanted) => item.item_type == wanted,
            None => true,
        })
        .filter(|item| !favorite || item.favorite)
        .filter(|item| match folder_name.as_deref() {
            Some(name) => vault
                .folders
                .iter()
                .find(|folder| folder.name.eq_ignore_ascii_case(name))
                .map(|folder| item.folder_id.as_deref() == Some(folder.id.as_str()))
                .unwrap_or(false),
            None => true,
        })
        .filter(|item| match query.as_deref() {
            Some(needle) => matches(item, needle),
            None => true,
        })
        .collect();

    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    if ctx.output.format == Format::Json {
        // Compact projection: ids plus the fields scripts actually filter on.
        let rows: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "id": item.id,
                    "name": item.name,
                    "type": item.item_type.0,
                    "username": item.login.as_ref().and_then(|l| l.username.clone()),
                    "favorite": item.favorite,
                    "folderId": item.folder_id,
                })
            })
            .collect();
        ctx.output.json(&rows);
        return Ok(());
    }

    if items.is_empty() {
        eprintln!("no items matched");
        return Ok(());
    }

    for item in items {
        let username = item
            .login
            .as_ref()
            .and_then(|login| login.username.clone())
            .unwrap_or_default();
        let star = if item.favorite { "*" } else { " " };
        println!("{} {:<32} {}", star, item.name, username);
    }

    Ok(())
}

fn get(
    ctx: &VaultContext,
    query: &str,
    reveal: bool,
    copy: bool,
    field: Option<String>,
) -> Result<(), CliError> {
    let (vault, _password) = ctx.load()?;
    let index = resolve(&vault.items, query)?;
    let item = &vault.items[index];

    if let Some(field) = field.as_deref() {
        let value = field_of(item, field)?;
        if copy {
            return copy_secret(ctx, &value);
        }
        ctx.output.value(&value);
        return Ok(());
    }

    if copy {
        let password = item
            .login
            .as_ref()
            .and_then(|login| login.password.clone())
            .ok_or_else(|| CliError::new("item has no password"))?;
        return copy_secret(ctx, &password);
    }

    if ctx.output.format == Format::Json {
        ctx.output.json(item);
        return Ok(());
    }

    ctx.output.heading(&item.name);

    if let Some(login) = item.login.as_ref() {
        if let Some(username) = login.username.as_ref() {
            ctx.output.line(format!("username: {}", username));
        }

        if let Some(password) = login.password.as_ref() {
            let shown = if reveal {
                password.clone()
            } else {
                "*".repeat(password.chars().count().max(8))
            };
            ctx.output.line(format!("password: {}", shown));
            if !reveal {
                ctx.output.line("(use --reveal to show it)");
            }
        }

        if let Some(uris) = login.uris.as_ref() {
            for uri in uris {
                ctx.output.line(format!("uri:      {}", uri.uri));
            }
        }

        if login.totp.is_some() {
            ctx.output.line("totp:     configured");
        }
    }

    if let Some(history) = item.password_history.as_ref() {
        if !history.is_empty() {
            ctx.output.line(format!("history:  {} previous", history.len()));
            for entry in history.iter().take(5) {
                ctx.output.line(format!(
                    "          {}  {}",
                    entry.last_used_date.format("%Y-%m-%d %H:%M"),
                    "*".repeat(entry.password.chars().count().min(8))
                ));
            }
        }
    }

    if let Some(notes) = item.notes.as_ref() {
        ctx.output.line(format!("notes:    {}", notes));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn create(
    ctx: &VaultContext,
    name: Option<String>,
    item_type: String,
    username: Option<String>,
    password: Option<String>,
    generate: bool,
    urls: Vec<String>,
    totp: Option<String>,
    folder: Option<String>,
    favorite: bool,
    from_json: Option<PathBuf>,
) -> Result<(), CliError> {
    ctx.guard_write()?;

    let wanted_type = item_type_from(&item_type)?;

    // Only login items have dedicated flags. Other types carry fields the flags cannot
    // express (card number, identity name parts, note body), so creating one without a
    // JSON template would silently produce an empty item — refuse instead.
    if from_json.is_none() && wanted_type != ItemType::LOGIN {
        return Err(CliError::usage(format!(
            "creating a {} item needs --from-json (flags only cover login fields)",
            item_type
        )));
    }

    let mut item = match from_json.as_ref() {
        Some(path) => read_json_item(path)?,
        None => {
            let mut fresh = Item::new_login(name.clone().unwrap_or_default());
            fresh.item_type = wanted_type;
            fresh
        }
    };

    if let Some(name) = name {
        item.name = name;
    }

    if item.name.trim().is_empty() {
        return Err(CliError::usage("--name is required"));
    }

    if item.item_type == ItemType::LOGIN {
        let login = item.login.get_or_insert_with(LoginData::default);

        if let Some(username) = username {
            login.username = Some(username);
        }
        if let Some(password) = password {
            login.password = Some(password);
        }
        if generate {
            login.password = Some(generate_password(24)?);
        }
        if let Some(totp) = totp {
            login.totp = Some(totp);
        }
        if !urls.is_empty() {
            login.uris = Some(
                urls.into_iter()
                    .map(|uri| LoginUri {
                        uri,
                        match_type: None,
                    })
                    .collect(),
            );
        }
    }

    item.favorite = favorite || item.favorite;

    let (mut vault, master) = ctx.load()?;

    if let Some(folder) = folder {
        item.folder_id = Some(folder_id_for(&vault, &folder)?);
    }

    let created = item.clone();
    vault.add_item(item);
    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: add item {}", created.name))?;

    if ctx.output.format == Format::Json {
        ctx.output.json(&created);
    } else {
        ctx.output.line(format!("created {} ({})", created.name, created.id));
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn edit(
    ctx: &VaultContext,
    query: &str,
    name: Option<String>,
    username: Option<String>,
    password: Option<String>,
    generate: bool,
    urls: Vec<String>,
    totp: Option<String>,
    folder: Option<String>,
    favorite: Option<bool>,
    from_json: Option<PathBuf>,
) -> Result<(), CliError> {
    ctx.guard_write()?;

    let (mut vault, master) = ctx.load()?;
    let index = resolve(&vault.items, query)?;
    let original = vault.items[index].clone();

    let mut updated = match from_json.as_ref() {
        Some(path) => {
            let mut patch = read_json_item(path)?;
            patch.id = original.id.clone();
            patch.creation_date = original.creation_date;
            patch
        }
        None => original.clone(),
    };

    if let Some(name) = name {
        updated.name = name;
    }
    if let Some(favorite) = favorite {
        updated.favorite = favorite;
    }
    if let Some(folder) = folder {
        updated.folder_id = Some(folder_id_for(&vault, &folder)?);
    }

    let login = updated.login.get_or_insert_with(LoginData::default);
    if let Some(username) = username {
        login.username = Some(username);
    }
    if let Some(totp) = totp {
        login.totp = Some(totp);
    }
    if !urls.is_empty() {
        login.uris = Some(
            urls.into_iter()
                .map(|uri| LoginUri {
                    uri,
                    match_type: None,
                })
                .collect(),
        );
    }

    let new_password = if generate {
        Some(generate_password(24)?)
    } else {
        password
    };

    if let Some(new_password) = new_password {
        let previous = original
            .login
            .as_ref()
            .and_then(|login| login.password.clone());

        if previous.as_deref() != Some(new_password.as_str()) {
            // Archive before overwriting (FR-19).
            updated.archive_current_password();
        }

        updated.login.as_mut().unwrap().password = Some(new_password);
    }

    updated.revision_date = chrono::Utc::now();
    let snapshot = updated.clone();

    vault.items[index] = updated;
    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: edit item {}", snapshot.name))?;

    if ctx.output.format == Format::Json {
        ctx.output.json(&snapshot);
    } else {
        ctx.output.line(format!("updated {}", snapshot.name));
    }

    Ok(())
}

fn delete(ctx: &VaultContext, query: &str, force: bool) -> Result<(), CliError> {
    ctx.guard_write()?;

    let (mut vault, master) = ctx.load()?;
    let index = resolve(&vault.items, query)?;
    let name = vault.items[index].name.clone();
    let id = vault.items[index].id.clone();

    if !force && std::io::stdin().is_terminal() {
        let confirmed = Confirm::new()
            .with_prompt(format!("Delete {:?}?", name))
            .default(false)
            .interact()
            .map_err(|error| CliError::new(format!("aborted: {}", error)))?;

        if !confirmed {
            return Err(CliError::new("aborted"));
        }
    }

    vault.remove_item(&id);
    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: delete item {}", name))?;

    ctx.output.line(format!("deleted {}", name));
    Ok(())
}
