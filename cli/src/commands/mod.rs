pub mod placeholder;

pub mod add;
pub mod edit;
pub mod export;
pub mod generate;
pub mod import;
pub mod init;
pub mod list;
pub mod lock;
pub mod remove;
pub mod show;
pub mod sync;
pub mod totp;
pub mod unlock;

// Sync subcommands
pub mod sync_clone;
pub mod sync_disable;
pub mod sync_enable;
pub mod sync_remote;
pub mod sync_status;

// Service commands
pub mod service_disable;
pub mod service_enable;
pub mod service_restart;
pub mod service_run;
pub mod service_start;
pub mod service_status;
pub mod service_stop;

/// 检测当前 securefox 是否通过 Homebrew 安装
pub fn is_brew_install() -> bool {
    std::env::current_exe()
        .map(|p| {
            let path = p.to_string_lossy();
            path.contains("homebrew") || path.contains("Cellar")
        })
        .unwrap_or(false)
}
