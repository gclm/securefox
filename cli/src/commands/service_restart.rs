use anyhow::Result;
use super::is_brew_install;
use std::path::PathBuf;

pub async fn execute(
    vault_path: Option<PathBuf>,
    host: String,
    port: u16,
    timeout: u64,
) -> Result<()> {
    // Homebrew 安装时委托 brew services
    if is_brew_install() {
        return restart_brew_service();
    }

    println!("Restarting SecureFox service...");
    println!();

    // Try to stop the service (ignore errors if not running)
    println!("Stopping service...");
    match crate::commands::service_stop::execute().await {
        Ok(_) => {
            println!("✓ Service stopped");
        }
        Err(e) => {
            println!("⚠ Stop failed: {} (continuing anyway)", e);
        }
    }

    println!();

    // Wait a moment for cleanup
    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;

    // Start the service with new parameters
    println!("Starting service...");
    crate::commands::service_start::execute(vault_path, host, port, timeout).await?;

    Ok(())
}

/// 通过 Homebrew 重启服务
fn restart_brew_service() -> Result<()> {
    println!("检测到 Homebrew 安装，使用 brew services 管理服务...");

    let output = std::process::Command::new("brew")
        .args(["services", "restart", "securefox"])
        .output()
        .map_err(|e| anyhow::anyhow!("执行 brew services 失败: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("brew services restart 失败: {}", stderr);
    }

    println!("✓ 服务已通过 Homebrew 重启");
    Ok(())
}
