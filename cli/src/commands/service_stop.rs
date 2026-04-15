use anyhow::{Context, Result};
use super::is_brew_install;
use std::fs;

pub async fn execute() -> Result<()> {
    // Homebrew 安装时委托 brew services
    if is_brew_install() {
        return stop_brew_service();
    }

    let vault_path = dirs::home_dir()
        .ok_or_else(|| anyhow::anyhow!("Could not determine home directory"))?
        .join(".securefox");

    let pid_file = vault_path.join("service.pid");

    if !pid_file.exists() {
        anyhow::bail!("Service is not running (no PID file found)");
    }

    let pid_str = fs::read_to_string(&pid_file).context("Failed to read PID file")?;
    let pid: u32 = pid_str.trim().parse().context("Invalid PID in file")?;

    // Try to stop the process
    #[cfg(unix)]
    {
        use std::process::Command;
        let result = Command::new("kill")
            .arg(pid.to_string())
            .output()
            .context("Failed to send kill signal")?;

        if result.status.success() {
            // Wait a bit for graceful shutdown
            std::thread::sleep(std::time::Duration::from_secs(1));

            // Check if still running
            let still_running = Command::new("kill")
                .arg("-0")
                .arg(pid.to_string())
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false);

            if still_running {
                // Force kill if still running
                Command::new("kill")
                    .arg("-9")
                    .arg(pid.to_string())
                    .output()
                    .context("Failed to force kill process")?;

                println!("⚠ Service forcefully stopped");
            } else {
                println!("✓ Service stopped gracefully");
            }
        } else {
            anyhow::bail!("Failed to stop service (PID: {})", pid);
        }
    }

    #[cfg(not(unix))]
    {
        anyhow::bail!("Service stop not implemented for this platform");
    }

    // Clean up PID file
    fs::remove_file(&pid_file).context("Failed to remove PID file")?;

    Ok(())
}

/// 通过 Homebrew 停止服务
fn stop_brew_service() -> Result<()> {
    println!("检测到 Homebrew 安装，使用 brew services 管理服务...");

    let output = std::process::Command::new("brew")
        .args(["services", "stop", "securefox"])
        .output()
        .map_err(|e| anyhow::anyhow!("执行 brew services 失败: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.contains("not running") && !stderr.contains("could not find") {
            anyhow::bail!("brew services stop 失败: {}", stderr);
        }
    }

    println!("✓ 服务已通过 Homebrew 停止");
    Ok(())
}
