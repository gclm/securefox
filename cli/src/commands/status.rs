//! `sfox status` — one screen that answers "is anything wrong?".

use serde::Serialize;

use crate::output::CliError;
use crate::session::{probe_service, ServiceState, VaultContext};

#[derive(Serialize)]
struct StatusReport {
    service: String,
    vault_exists: bool,
    remote_url: Option<String>,
    sync_state: String,
    ahead: usize,
    behind: usize,
    dirty_files: usize,
    last_sync: Option<String>,
    auto_sync: String,
}

pub fn run(ctx: &VaultContext) -> Result<(), CliError> {
    let service = match probe_service().state {
        ServiceState::Down => "down".to_string(),
        ServiceState::Locked => "locked".to_string(),
        ServiceState::Unlocked => "unlocked".to_string(),
        ServiceState::Other(value) => value,
    };

    let config = securefox_core::config::ConfigManager::with_vault_dir(&ctx.dir).load().ok();

    let (sync_state, ahead, behind, dirty_files) =
        match securefox_core::git_sync::GitSync::open(&ctx.dir) {
            Ok(sync) => {
                let view = sync.status_view();
                (
                    view.state.as_str().to_string(),
                    view.ahead,
                    view.behind,
                    view.dirty_files,
                )
            }
            Err(_) => ("unconfigured".to_string(), 0, 0, 0),
        };

    let auto_sync = config
        .as_ref()
        .and_then(|config| config.sync_config.as_ref())
        .map(|sync| {
            if !sync.enabled {
                "off".to_string()
            } else {
                match sync.mode.interval_seconds() {
                    Some(interval) => format!("every {}s", interval),
                    None => "manual".to_string(),
                }
            }
        })
        .unwrap_or_else(|| "off".to_string());

    let report = StatusReport {
        service,
        vault_exists: ctx.exists(),
        remote_url: config.as_ref().and_then(|config| config.remote_url.clone()),
        sync_state,
        ahead,
        behind,
        dirty_files,
        last_sync: config
            .as_ref()
            .and_then(|config| config.last_sync_at)
            .map(|timestamp| timestamp.to_rfc3339()),
        auto_sync,
    };

    if ctx.output.format == crate::output::Format::Json {
        ctx.output.json(&report);
        return Ok(());
    }

    if ctx.output.raw {
        // Scripts mostly want "is the vault usable": unlocked/locked/down.
        ctx.output.value(&report.service);
        return Ok(());
    }

    ctx.output.heading("SecureFox status");
    ctx.output.line(format!("service:     {}", report.service));
    ctx.output.line(format!(
        "vault:       {}",
        if report.vault_exists { "present" } else { "missing" }
    ));
    ctx.output.line(format!(
        "remote:      {}",
        report.remote_url.as_deref().unwrap_or("(not configured)")
    ));
    ctx.output.line(format!(
        "sync:        {} (ahead {}, behind {}, dirty {})",
        report.sync_state, report.ahead, report.behind, report.dirty_files
    ));
    ctx.output.line(format!("auto-sync:   {}", report.auto_sync));
    ctx.output.line(format!(
        "last sync:   {}",
        report.last_sync.as_deref().unwrap_or("never")
    ));

    Ok(())
}
