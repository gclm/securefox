//! `sfox sync ...` — Git sync with explicit, fail-fast semantics (FR-26..FR-30).

use std::path::PathBuf;

use securefox_core::config::ConfigManager;
use securefox_core::git_sync::{ConflictChoice, GitSync, SyncState};
use securefox_core::models::{SyncConfig, SyncMode};

use crate::output::{CliError, Format};
use crate::session::VaultContext;
use crate::{AutoMode, SyncCommand};

const DEFAULT_INTERVAL: u64 = 600;

pub fn run(ctx: &VaultContext, command: Option<SyncCommand>) -> Result<(), CliError> {
    match command {
        // `sync` with no subcommand means "align with upstream" — the same meaning
        // `bw sync` has, because writes are already pushed by the service/CLI.
        None => pull(ctx, "merge".to_string(), false),
        Some(SyncCommand::Pull { strategy, dry_run }) => pull(ctx, strategy, dry_run),
        Some(SyncCommand::Full { dry_run }) => run_both(ctx, dry_run),
        Some(SyncCommand::Status { fetch, last }) => status(ctx, fetch, last),
        Some(SyncCommand::Push { dry_run }) => push(ctx, dry_run),
        Some(SyncCommand::Resolve {
            list,
            theirs,
            ours,
            abort,
        }) => resolve(ctx, list, theirs, ours, abort),
        Some(SyncCommand::Log { limit }) => log(ctx, limit),
        Some(SyncCommand::Remote { url, unset, test }) => remote(ctx, url, unset, test),
        Some(SyncCommand::Clone { url, dir }) => clone(ctx, &url, dir),
        Some(SyncCommand::Auto { mode, interval }) => auto(ctx, mode, interval),
        Some(SyncCommand::Doctor) => doctor(ctx),
    }
}

fn open(ctx: &VaultContext) -> Result<GitSync, CliError> {
    GitSync::open(&ctx.dir).map_err(|_| {
        CliError::new("sync is not configured; run `sfox sync remote <url>` first")
    })
}

fn pull(ctx: &VaultContext, strategy: String, dry_run: bool) -> Result<(), CliError> {
    let sync = open(ctx)?;

    if dry_run {
        report_dry_run(ctx, &sync, "pull")?;
        return Ok(());
    }

    if strategy == "ff-only" && sync.detect_state() == SyncState::Diverged {
        return Err(CliError::new(
            "history has diverged; --strategy ff-only refuses to merge",
        ));
    }

    match sync.pull() {
        Ok(()) => {
            record_success(ctx);
            ctx.output.line("pulled (or already up to date)");
            Ok(())
        }
        Err(error) => {
            record_failure(ctx, &error.to_string());

            if sync.detect_state() == SyncState::Conflicted {
                let files = sync.conflict_paths().join(", ");
                return Err(CliError::new(format!(
                    "merge conflicts in {}; resolve with `sfox sync resolve --ours|--theirs|--abort`",
                    files
                )));
            }

            Err(CliError::network(format!("pull failed: {}", error)))
        }
    }
}

fn run_both(ctx: &VaultContext, dry_run: bool) -> Result<(), CliError> {
    let sync = open(ctx)?;

    if dry_run {
        report_dry_run(ctx, &sync, "run")?;
        return Ok(());
    }

    match sync.smart_sync() {
        Ok(result) => {
            record_success(ctx);
            ctx.output.line(format!(
                "pulled: {}, pushed: {}, already up to date: {}",
                result.pulled, result.pushed, result.already_up_to_date
            ));
            Ok(())
        }
        Err(error) => {
            record_failure(ctx, &error.to_string());
            Err(CliError::network(format!("sync failed: {}", error)))
        }
    }
}

fn push(ctx: &VaultContext, dry_run: bool) -> Result<(), CliError> {
    let sync = open(ctx)?;

    if dry_run {
        report_dry_run(ctx, &sync, "push")?;
        return Ok(());
    }

    // No `--force`: a non-fast-forward push is rejected by the remote on purpose.
    match sync.auto_commit_push("CLI: sync push") {
        Ok(()) => {
            record_success(ctx);
            ctx.output.line("pushed");
            Ok(())
        }
        Err(error) => {
            record_failure(ctx, &error.to_string());
            Err(CliError::network(format!("push failed: {}", error)))
        }
    }
}

fn report_dry_run(ctx: &VaultContext, sync: &GitSync, action: &str) -> Result<(), CliError> {
    let view = sync.status_view();

    ctx.output.line(format!("dry-run {} (no network, no writes)", action));
    ctx.output.line(format!("state:  {}", view.state));
    ctx.output.line(format!("ahead:  {}", view.ahead));
    ctx.output.line(format!("behind: {}", view.behind));
    ctx.output.line(format!("dirty:  {}", view.dirty_files));

    Ok(())
}

fn status(ctx: &VaultContext, fetch: bool, last: bool) -> Result<(), CliError> {
    let config = ConfigManager::with_vault_dir(&ctx.dir).load().ok();

    let sync = match GitSync::open(&ctx.dir) {
        Ok(sync) => sync,
        Err(_) => {
            if last {
                print_last_sync(ctx, config.as_ref());
                return Ok(());
            }

            let report = serde_json::json!({
                "state": "unconfigured",
                "configured": config.as_ref().and_then(|c| c.remote_url.clone()).is_some(),
                "ahead": 0,
                "behind": 0,
                "dirtyFiles": 0,
            });

            if ctx.output.format == Format::Json {
                ctx.output.json(&report);
            } else {
                ctx.output.line("state:  unconfigured");
            }
            return Ok(());
        }
    };

    if fetch {
        // The only network-touching read. Errors are reported but do not abort the
        // status output: a stale state is still useful.
        if let Err(error) = sync.has_remote_updates() {
            eprintln!("warning: fetch failed: {}", error);
        }
    }

    if last {
        print_last_sync(ctx, config.as_ref());
        return Ok(());
    }

    let view = sync.status_view();

    if ctx.output.format == Format::Json {
        let report = serde_json::json!({
            "state": view.state.as_str(),
            "branch": view.branch,
            "ahead": view.ahead,
            "behind": view.behind,
            "dirtyFiles": view.dirty_files,
            "conflicts": sync.conflict_paths(),
            "lastSync": config.as_ref().and_then(|c| c.last_sync_at).map(|t| t.to_rfc3339()),
        });
        ctx.output.json(&report);
        return Ok(());
    }

    if ctx.output.raw {
        ctx.output.value(view.state.as_str());
        return Ok(());
    }

    ctx.output.heading("Sync status");
    ctx.output.line(format!("state:   {}", view.state));
    ctx.output.line(format!("branch:  {}", view.branch));
    ctx.output.line(format!("ahead:   {}", view.ahead));
    ctx.output.line(format!("behind:  {}", view.behind));
    ctx.output.line(format!("dirty:   {}", view.dirty_files));

    if view.state == SyncState::Conflicted {
        ctx.output.line(format!(
            "conflicts: {}",
            sync.conflict_paths().join(", ")
        ));
    }

    Ok(())
}

fn print_last_sync(ctx: &VaultContext, config: Option<&securefox_core::models::SyncConfigFile>) {
    match config.and_then(|c| c.last_sync_at) {
        Some(timestamp) => ctx.output.value(&timestamp.to_rfc3339()),
        None => {
            if ctx.output.format == Format::Json {
                ctx.output.json(&serde_json::Value::Null);
            } else if !ctx.output.raw {
                ctx.output.line("never");
            }
        }
    }
}

fn resolve(
    ctx: &VaultContext,
    list: bool,
    theirs: bool,
    ours: bool,
    abort: bool,
) -> Result<(), CliError> {
    let sync = open(ctx)?;

    if !sync.is_conflicted() {
        return Err(CliError::new("no merge in progress"));
    }

    if list {
        let files = sync.conflict_paths();
        if ctx.output.format == Format::Json {
            ctx.output.json(&files);
        } else if files.is_empty() {
            ctx.output.line("no conflicting files");
        } else {
            for file in files {
                ctx.output.line(file);
            }
        }
        return Ok(());
    }

    if abort {
        sync.abort_merge()
            .map_err(|error| CliError::new(format!("abort failed: {}", error)))?;
        ctx.output.line("merge aborted; local vault restored");
        return Ok(());
    }

    let choice = match (theirs, ours) {
        (true, false) => ConflictChoice::Theirs,
        (false, true) => ConflictChoice::Ours,
        _ => {
            return Err(CliError::usage(
                "choose exactly one of --ours, --theirs or --abort (or --list)",
            ))
        }
    };

    let backup = sync
        .resolve_conflict(choice)
        .map_err(|error| CliError::new(format!("resolve failed: {}", error)))?;

    match backup {
        Some(path) => ctx.output.line(format!("resolved; snapshot at {}", path.display())),
        None => ctx.output.line("resolved (no vault snapshot was needed)"),
    }

    Ok(())
}

fn log(ctx: &VaultContext, limit: usize) -> Result<(), CliError> {
    let sync = open(ctx)?;
    let commits = sync.recent_commits(limit);

    if ctx.output.format == Format::Json {
        let rows: Vec<serde_json::Value> = commits
            .iter()
            .map(|(id, summary, time)| {
                serde_json::json!({ "id": id, "summary": summary, "timestamp": time })
            })
            .collect();
        ctx.output.json(&rows);
        return Ok(());
    }

    for (id, summary, _time) in commits {
        ctx.output.line(format!("{} {}", id, summary));
    }

    Ok(())
}

/// A remote URL must look like one. Without this, a typo (or the verb `test`) is
/// silently written into git config as a remote named after the typo — which is
/// exactly what happened once.
fn looks_like_remote(value: &str) -> bool {
    value.contains(':') || value.contains('/') || value.starts_with('.')
}

fn remote(
    ctx: &VaultContext,
    url: Option<String>,
    unset: bool,
    test: bool,
) -> Result<(), CliError> {
    if unset {
        let sync = open(ctx)?;
        sync.unset_remote()
            .map_err(|error| CliError::new(format!("unset failed: {}", error)))?;
        ConfigManager::with_vault_dir(&ctx.dir)
            .update_remote_url(None)
            .map_err(|error| CliError::new(error.to_string()))?;

        ctx.output.line("remote unbound; local history kept");
        return Ok(());
    }

    // `sfox sync remote test` is the documented spelling; accept it in the positional
    // slot so the verb never gets mistaken for a URL.
    let test = test || url.as_deref() == Some("test");

    if let Some(value) = url.as_deref() {
        if !test && !looks_like_remote(value) {
            return Err(CliError::usage(format!(
                "{:?} does not look like a remote URL; use `sfox sync remote test` to probe, \
                 or pass something like git@host:owner/repo.git",
                value
            )));
        }
    }

    if test {
        let sync = open(ctx)?;
        match sync.has_remote_updates() {
            Ok(_) => {
                ctx.output.line("remote reachable and authenticated");
                Ok(())
            }
            Err(error) => Err(CliError::network(format!("remote check failed: {}", error))),
        }
    } else if let Some(url) = url.filter(|value| value != "test") {
        let sync =
            GitSync::init(&ctx.dir).map_err(|error| CliError::new(error.to_string()))?;
        sync.set_remote(&url)
            .map_err(|error| CliError::new(error.to_string()))?;
        ConfigManager::with_vault_dir(&ctx.dir)
            .update_remote_url(Some(url.clone()))
            .map_err(|error| CliError::new(error.to_string()))?;

        ctx.output.line(format!("remote set to {}", url));
        Ok(())
    } else {
        // Config is the primary source, but after a `git clone` only git knows the
        // remote; fall back to it rather than claiming nothing is configured.
        let from_config = ConfigManager::with_vault_dir(&ctx.dir)
            .load()
            .ok()
            .and_then(|config| config.remote_url);

        let url = from_config.or_else(|| {
            GitSync::open(&ctx.dir)
                .ok()
                .and_then(|sync| sync.get_remote().ok().flatten())
        });

        match url {
            Some(url) => {
                ctx.output.value(&url);
                Ok(())
            }
            None => Err(CliError::new("no remote configured")),
        }
    }
}

fn clone(ctx: &VaultContext, url: &str, dir: Option<PathBuf>) -> Result<(), CliError> {
    let target = dir.unwrap_or_else(|| ctx.dir.clone());

    if target.join("vault.sf").exists() {
        return Err(CliError::new(format!(
            "{} already contains a vault",
            target.display()
        )));
    }

    let result = GitSync::clone(url, &target)
        .map_err(|error| CliError::network(format!("clone failed: {}", error)))?;

    ConfigManager::with_vault_dir(&target)
        .update_remote_url(Some(url.to_string()))
        .map_err(|error| CliError::new(error.to_string()))?;

    ctx.output.line(format!("cloned to {}", result.vault_path));
    Ok(())
}

fn auto(ctx: &VaultContext, mode: Option<AutoMode>, interval: u64) -> Result<(), CliError> {
    let manager = ConfigManager::with_vault_dir(&ctx.dir);

    match mode {
        Some(AutoMode::On) => {
            let interval = if interval == 0 {
                DEFAULT_INTERVAL
            } else {
                interval
            };
            manager
                .update_sync_config(Some(SyncConfig::auto(interval)))
                .map_err(|error| CliError::new(error.to_string()))?;
            ctx.output.line(format!("auto sync on (every {}s)", interval));
        }
        Some(AutoMode::Off) => {
            manager
                .update_sync_config(Some(SyncConfig::disabled()))
                .map_err(|error| CliError::new(error.to_string()))?;
            ctx.output.line("auto sync off");
        }
        None => {
            let config = manager.load().ok();
            match config.and_then(|c| c.sync_config) {
                Some(sync) if sync.enabled => match sync.mode {
                    SyncMode::Auto { interval_seconds } => {
                        ctx.output.line(format!("auto sync on (every {}s)", interval_seconds))
                    }
                    SyncMode::Manual => ctx.output.line("auto sync on (manual)"),
                },
                _ => ctx.output.line("auto sync off"),
            }
        }
    }

    Ok(())
}

fn doctor(ctx: &VaultContext) -> Result<(), CliError> {
    ctx.output.heading("Sync doctor");

    let vault_present = ctx.exists();
    ctx.output.line(format!(
        "vault file:   {}",
        if vault_present { "ok" } else { "MISSING" }
    ));

    let repo_present = ctx.dir.join(".git").exists();
    ctx.output.line(format!(
        "git repo:     {}",
        if repo_present {
            "ok"
        } else {
            "MISSING (sync never configured)"
        }
    ));

    if repo_present {
        match GitSync::open(&ctx.dir) {
            Ok(sync) => {
                let view = sync.status_view();
                ctx.output.line(format!("state:        {}", view.state));
                ctx.output.line(format!("branch:       {}", view.branch));

                match sync.get_remote() {
                    Ok(Some(url)) => ctx.output.line(format!("remote:       {}", url)),
                    Ok(None) => ctx.output.line("remote:       MISSING"),
                    Err(error) => ctx.output.line(format!("remote:       error: {}", error)),
                }

                if view.state == SyncState::Conflicted {
                    ctx.output.line("conflicts:    pending; run `sfox sync resolve --list`");
                }
            }
            Err(error) => ctx.output.line(format!("git repo:     unreadable: {}", error)),
        }
    }

    let config_present = ctx.dir.join("config").exists();
    ctx.output.line(format!(
        "config file:  {}",
        if config_present { "ok" } else { "not created yet" }
    ));

    Ok(())
}

fn record_success(ctx: &VaultContext) {
    let manager = ConfigManager::with_vault_dir(&ctx.dir);
    let _ = manager.update_last_sync_at(chrono::Utc::now());
}

fn record_failure(_ctx: &VaultContext, message: &str) {
    eprintln!("sync error: {}", message);
}
