//! `sfox service ...` — launchd-only service management (FR-18).
//!
//! macOS only: the Homebrew-based service management path was removed on purpose so
//! there is exactly one way the daemon can be registered.

use std::path::PathBuf;
use std::process::Command;

use crate::output::CliError;
use crate::session::VaultContext;
use crate::ServiceCommand;

const LABEL: &str = "club.gclmit.securefox";

fn plist_path() -> Result<PathBuf, CliError> {
    let home = dirs::home_dir()
        .ok_or_else(|| CliError::new("could not determine home directory"))?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", LABEL)))
}

fn domain_target() -> Result<String, CliError> {
    let uid = current_uid()?;
    Ok(format!("gui/{}/{}", uid, LABEL))
}

fn current_uid() -> Result<u32, CliError> {
    let output = Command::new("id")
        .arg("-u")
        .output()
        .map_err(|error| CliError::new(format!("failed to run id: {}", error)))?;

    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u32>()
        .map_err(|_| CliError::new("could not determine uid"))
}

fn launchctl(args: &[&str]) -> Result<String, CliError> {
    let output = Command::new("launchctl")
        .args(args)
        .output()
        .map_err(|error| CliError::new(format!("failed to run launchctl: {}", error)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::new(format!(
            "launchctl {} failed: {}",
            args.join(" "),
            stderr.trim()
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn write_plist(ctx: &VaultContext) -> Result<PathBuf, CliError> {
    let path = plist_path()?;
    let exe = std::env::current_exe()
        .map_err(|error| CliError::new(format!("cannot locate own binary: {}", error)))?;
    let vault = ctx.dir.display();
    let log = ctx.dir.join("service.log");
    let err = ctx.dir.join("service.err");

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| CliError::new(format!("cannot create LaunchAgents: {}", error)))?;
    }

    let contents = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>--vault</string>
        <string>{vault}</string>
        <string>service</string>
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>WorkingDirectory</key>
    <string>{vault}</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{err}</string>
</dict>
</plist>
"#,
        label = LABEL,
        exe = exe.display(),
        vault = vault,
        log = log.display(),
        err = err.display(),
    );

    std::fs::write(&path, contents)
        .map_err(|error| CliError::new(format!("cannot write plist: {}", error)))?;

    Ok(path)
}

pub fn run(ctx: &VaultContext, command: ServiceCommand) -> Result<(), CliError> {
    match command {
        ServiceCommand::Install => install(ctx),
        ServiceCommand::Uninstall => uninstall(ctx),
        ServiceCommand::Start => {
            let path = write_plist(ctx)?;
            launchctl(&["bootstrap", &domain_root()?, path.to_str().unwrap_or_default()])?;
            ctx.output.line("service started");
            Ok(())
        }
        ServiceCommand::Stop => {
            let _ = launchctl(&["bootout", &domain_target()?]);
            ctx.output.line("service stopped");
            Ok(())
        }
        ServiceCommand::Restart => {
            let _ = launchctl(&["bootout", &domain_target()?]);
            let path = write_plist(ctx)?;
            launchctl(&["bootstrap", &domain_root()?, path.to_str().unwrap_or_default()])?;
            ctx.output.line("service restarted");
            Ok(())
        }
        ServiceCommand::Status => status(ctx),
        ServiceCommand::Logs { lines, follow } => logs(ctx, lines, follow),
        ServiceCommand::Run {
            port,
            host,
            timeout,
        } => run_foreground(ctx, host, port, timeout),
    }
}

fn domain_root() -> Result<String, CliError> {
    Ok(format!("gui/{}", current_uid()?))
}

/// `sfox service install` only registers the agent. Starting is a separate, explicit
/// step (`sfox service start`) so that installing never silently launches a daemon.
fn install(ctx: &VaultContext) -> Result<(), CliError> {
    let path = write_plist(ctx)?;

    // If an older copy is loaded, unload it so the new plist takes effect on next start.
    let _ = launchctl(&["bootout", &domain_target()?]);

    ctx.output.line(format!("registered {} ({})", LABEL, path.display()));
    ctx.output.line("start it with `sfox service start`; it will also start on login");
    Ok(())
}

fn uninstall(ctx: &VaultContext) -> Result<(), CliError> {
    let _ = launchctl(&["bootout", &domain_target()?]);

    if let Ok(path) = plist_path() {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|error| {
                CliError::new(format!("cannot remove {}: {}", path.display(), error))
            })?;
        }
    }

    ctx.output.line("service uninstalled");
    Ok(())
}

fn status(ctx: &VaultContext) -> Result<(), CliError> {
    let target = domain_target()?;

    let installed = plist_path().map(|path| path.exists()).unwrap_or(false);

    let running = Command::new("launchctl")
        .args(["print", &target])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);

    let probe = crate::session::probe_service();

    if ctx.output.format == crate::output::Format::Json {
        ctx.output.json(&serde_json::json!({
            "installed": installed,
            "running": running,
            "api": format!("{:?}", probe),
        }));
        return Ok(());
    }

    ctx.output.heading("Service status");
    ctx.output.line(format!(
        "plist:  {}",
        if installed { "installed" } else { "absent" }
    ));
    ctx.output.line(format!(
        "launchd: {}",
        if running { "running" } else { "not loaded" }
    ));
    ctx.output.line(format!("api:     {:?}", probe));
    Ok(())
}

fn logs(ctx: &VaultContext, lines: usize, follow: bool) -> Result<(), CliError> {
    let out_path = ctx.dir.join("service.log");
    let err_path = ctx.dir.join("service.err");

    let mut printed = 0usize;

    for path in [out_path.clone(), err_path.clone()] {
        if !path.exists() {
            continue;
        }

        let contents = std::fs::read_to_string(&path).unwrap_or_default();
        let tail: Vec<&str> = contents.lines().rev().take(lines).collect();

        for line in tail.into_iter().rev() {
            println!("{}", line);
            printed += 1;
        }
    }

    if printed == 0 {
        eprintln!("no logs yet at {}", ctx.dir.display());
    }

    if !follow {
        return Ok(());
    }

    // Naive tail -f: poll both files and print appended bytes.
    let mut offsets = (
        std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0),
        std::fs::metadata(&err_path).map(|m| m.len()).unwrap_or(0),
    );

    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));

        for (index, path) in [out_path.clone(), err_path.clone()].iter().enumerate() {
            let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let offset = if index == 0 { offsets.0 } else { offsets.1 };

            if len > offset {
                use std::io::{Read, Seek, SeekFrom};
                if let Ok(mut file) = std::fs::File::open(path) {
                    let _ = file.seek(SeekFrom::Start(offset));
                    let mut buffer = String::new();
                    let _ = file.read_to_string(&mut buffer);
                    print!("{}", buffer);
                }
            }

            if index == 0 {
                offsets.0 = len;
            } else {
                offsets.1 = len;
            }
        }
    }
}

fn run_foreground(
    ctx: &VaultContext,
    host: String,
    port: u16,
    timeout: u64,
) -> Result<(), CliError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| CliError::new(format!("cannot start runtime: {}", error)))?;

    runtime.block_on(async move {
        securefox_api::run(ctx.dir.clone(), host, port, timeout)
            .await
            .map_err(|error| CliError::new(error.to_string()))
    })
}