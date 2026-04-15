use anyhow::Result;
use super::is_brew_install;
#[cfg(target_os = "macos")]
use dialoguer::Confirm;

pub async fn execute() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if is_brew_install() {
            uninstall_brew_service()
        } else {
            uninstall_launchd_service().await
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        anyhow::bail!("Service uninstallation is only supported on macOS");
    }
}

/// 通过 Homebrew 停止并移除服务
fn uninstall_brew_service() -> Result<()> {
    println!("检测到 Homebrew 安装，使用 brew services 管理服务...");

    let output = std::process::Command::new("brew")
        .args(["services", "stop", "securefox"])
        .output()
        .map_err(|e| anyhow::anyhow!("执行 brew services 失败: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // 服务未运行不算错误
        if !stderr.contains("not running") && !stderr.contains("could not find") {
            eprintln!("警告: brew services stop 失败: {}", stderr);
        }
    }

    println!();
    println!("✓ 服务已停止");
    println!();
    println!("如需完全卸载，请运行:");
    println!("  brew uninstall securefox");

    Ok(())
}

#[cfg(target_os = "macos")]
async fn uninstall_launchd_service() -> Result<()> {
    let home_dir =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Could not determine home directory"))?;

    let plist_path = home_dir.join("Library/LaunchAgents/club.gclmit.securefox.plist");

    if !plist_path.exists() {
        anyhow::bail!("Service is not installed");
    }

    // Try to stop the service first
    let _ = std::process::Command::new("launchctl")
        .arg("stop")
        .arg("club.gclmit.securefox")
        .output();

    // Try to kill the service if it's still running
    let _ = std::process::Command::new("launchctl")
        .arg("kill")
        .arg("SIGTERM")
        .arg("club.gclmit.securefox")
        .output();

    // Bootout the service (for modern macOS)
    let bootout_result = std::process::Command::new("launchctl")
        .arg("bootout")
        .arg(format!("gui/{}", users::get_current_uid()))
        .arg(&plist_path)
        .output();

    if let Ok(output) = bootout_result {
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            // Only warn if it's not "service not found"
            if !error.contains("Could not find") && !error.contains("not found") {
                eprintln!("Warning: Failed to bootout service: {}", error);
            }
        }
    }

    // Try legacy unload as fallback
    let output = std::process::Command::new("launchctl")
        .arg("unload")
        .arg("-w")
        .arg(&plist_path)
        .output()
        .map_err(|e| anyhow::anyhow!("Failed to unload launchd service: {}", e))?;

    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        // Only warn if it's not "service not found"
        if !error.contains("Could not find") && !error.contains("not found") {
            eprintln!("Warning: Failed to unload service: {}", error);
        }
    }

    // Remove plist file
    std::fs::remove_file(&plist_path)
        .map_err(|e| anyhow::anyhow!("Failed to remove plist file: {}", e))?;

    println!("✓ Service unloaded successfully");
    println!();

    // Ask user about removing the binary
    let binary_path = std::path::Path::new("/usr/local/bin/securefox");
    if binary_path.exists() {
        // Get current running binary path
        let current_exe = std::env::current_exe().ok();
        let current_canonical = current_exe.as_ref().and_then(|p| p.canonicalize().ok());
        let target_canonical = binary_path.canonicalize().ok();

        // Check if we're running from the same binary that would be deleted
        let is_same_binary = current_canonical
            .as_ref()
            .zip(target_canonical.as_ref())
            .map(|(a, b)| a == b)
            .unwrap_or(false);

        if is_same_binary {
            println!(
                "Note: You are currently running from {}",
                binary_path.display()
            );
        }

        let should_remove = Confirm::new()
            .with_prompt(format!(
                "Do you want to remove the binary at {}?",
                binary_path.display()
            ))
            .default(false)
            .interact()
            .unwrap_or(false);

        if should_remove {
            println!("Removing binary from {}...", binary_path.display());
            let remove_result = std::process::Command::new("sudo")
                .arg("rm")
                .arg("-f")
                .arg(binary_path)
                .status();

            match remove_result {
                Ok(status) if status.success() => {
                    println!("✓ Binary removed from {}", binary_path.display());
                }
                Ok(_) => {
                    eprintln!("Warning: Failed to remove binary (non-zero exit code)");
                    eprintln!("You may need to remove it manually with:");
                    eprintln!("  sudo rm {}", binary_path.display());
                }
                Err(e) => {
                    eprintln!("Warning: Failed to execute rm command: {}", e);
                    eprintln!("You may need to remove it manually with:");
                    eprintln!("  sudo rm {}", binary_path.display());
                }
            }
        } else {
            println!("Binary at {} was kept.", binary_path.display());
            println!("You can remove it later with:");
            println!("  sudo rm {}", binary_path.display());
        }
    } else {
        println!("No binary found at /usr/local/bin/securefox");
    }

    println!();
    println!("✓ Service disabled successfully");
    println!("  The service will no longer start automatically");

    Ok(())
}
