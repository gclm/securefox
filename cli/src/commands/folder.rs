//! `sfox folder ...` — folder management.

use std::io::IsTerminal;

use dialoguer::Confirm;
use securefox_core::models::Folder;

use crate::output::{CliError, Format};
use crate::session::VaultContext;
use crate::FolderCommand;

pub fn run(ctx: &VaultContext, command: FolderCommand) -> Result<(), CliError> {
    match command {
        FolderCommand::List => list(ctx),
        FolderCommand::Create { name } => create(ctx, &name),
        FolderCommand::Rename { name, to } => rename(ctx, &name, &to),
        FolderCommand::Delete { name, force } => delete(ctx, &name, force),
    }
}

fn list(ctx: &VaultContext) -> Result<(), CliError> {
    let (vault, _password) = ctx.load()?;

    let mut folders: Vec<&Folder> = vault.folders.iter().collect();
    folders.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    if ctx.output.format == Format::Json {
        ctx.output.json(&folders);
        return Ok(());
    }

    if folders.is_empty() {
        eprintln!("no folders");
        return Ok(());
    }

    for folder in folders {
        let count = vault
            .items
            .iter()
            .filter(|item| item.folder_id.as_deref() == Some(folder.id.as_str()))
            .count();
        println!("{:<32} {} items", folder.name, count);
    }

    Ok(())
}

fn create(ctx: &VaultContext, name: &str) -> Result<(), CliError> {
    ctx.guard_write()?;

    let name = name.trim();
    if name.is_empty() {
        return Err(CliError::usage("folder name is required"));
    }

    let (mut vault, master) = ctx.load()?;
    let folder = Folder::new(name);

    if !vault.add_folder(folder.clone()) {
        return Err(CliError::new(format!("folder {:?} already exists", name)));
    }

    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: create folder {}", name))?;

    if ctx.output.format == Format::Json {
        ctx.output.json(&folder);
    } else {
        ctx.output.line(format!("created folder {}", name));
    }

    Ok(())
}

fn rename(ctx: &VaultContext, old: &str, new: &str) -> Result<(), CliError> {
    ctx.guard_write()?;

    let (mut vault, master) = ctx.load()?;

    let id = vault
        .folders
        .iter()
        .find(|folder| folder.name.eq_ignore_ascii_case(old))
        .map(|folder| folder.id.clone())
        .ok_or_else(|| CliError::new(format!("no such folder: {}", old)))?;

    if !vault.rename_folder(&id, new.trim()) {
        return Err(CliError::new(
            "rename failed: unknown folder or name already in use",
        ));
    }

    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: rename folder {} -> {}", old, new))?;
    ctx.output.line(format!("renamed {} -> {}", old, new));

    Ok(())
}

fn delete(ctx: &VaultContext, name: &str, force: bool) -> Result<(), CliError> {
    ctx.guard_write()?;

    let (mut vault, master) = ctx.load()?;

    let id = vault
        .folders
        .iter()
        .find(|folder| folder.name.eq_ignore_ascii_case(name))
        .map(|folder| folder.id.clone())
        .ok_or_else(|| CliError::new(format!("no such folder: {}", name)))?;

    if !force && std::io::stdin().is_terminal() {
        let confirmed = Confirm::new()
            .with_prompt(format!(
                "Delete folder {:?}? Its items stay, they just become unfiled.",
                name
            ))
            .default(false)
            .interact()
            .map_err(|error| CliError::new(format!("aborted: {}", error)))?;

        if !confirmed {
            return Err(CliError::new("aborted"));
        }
    }

    if !vault.remove_folder(&id) {
        return Err(CliError::new(format!("no such folder: {}", name)));
    }

    ctx.save(&vault, &master)?;
    ctx.after_write(&format!("CLI: delete folder {}", name))?;
    ctx.output.line(format!("deleted folder {}", name));

    Ok(())
}
