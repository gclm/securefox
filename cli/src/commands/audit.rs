//! `sfox audit` — read-only password health report.
//!
//! The checks live in `securefox_core::audit` so the CLI and the extension agree on
//! what counts as weak, reused or high-value. This module fetches a report and renders it:
//! through the local service when a session token exists, otherwise computed in-process.

use securefox_core::audit::{AuditOptions, AuditReport, Check, HibpLookup, NoLookup, ReuseGroup};

use crate::output::{CliError, ExitCode, Format};
use crate::session::{self, VaultContext};
use crate::AuditArgs;

pub fn run(ctx: &VaultContext, args: AuditArgs) -> Result<(), CliError> {
    let checks = match &args.only {
        Some(spec) => Check::parse_many(spec)
            .ok_or_else(|| CliError::usage(format!("unknown check in {:?}", spec)))?,
        None => Check::ALL.to_vec(),
    };

    let report = fetch_report(ctx, &args, &checks)?;

    if ctx.output.format == Format::Json {
        ctx.output.json(&report);
    } else {
        render(ctx, &report);
    }

    // Mirror grep: findings present means non-zero, so CI can gate on it.
    if report.total == 0 {
        Ok(())
    } else {
        Err(CliError { message: String::new(), exit: ExitCode::Failure })
    }
}

/// Service path first: the service already holds the decrypted vault and makes the
/// HIBP call from one place. Fall back to local computation when there is no session
/// (service down, locked, or the token expired) so `audit --offline` always works.
fn fetch_report(ctx: &VaultContext, args: &AuditArgs, checks: &[Check]) -> Result<AuditReport, CliError> {
    if let Some(token) = session::stored_token() {
        let only = checks.iter().map(|c| format!("{:?}", c).to_lowercase()).collect::<Vec<_>>().join(",");
        let path = format!(
            "/api/audit?min_age={}{}{}",
            args.min_age,
            if args.offline { "&offline=1" } else { "" },
            if only.is_empty() { String::new() } else { format!("&only={}", only) },
        );
        if let Some(json) = session::api_get_json(&path, &token) {
            if let Ok(report) = serde_json::from_value::<AuditReport>(json) {
                return Ok(report);
            }
        }
        // Token rejected or service unreachable: drop it and compute locally.
        session::clear_token();
    }

    let (vault, _password) = ctx.load()?;
    let options = AuditOptions { checks: checks.to_vec(), offline: args.offline, min_age_days: args.min_age };
    let result = if args.offline {
        securefox_core::audit::run_audit(&vault, &options, &NoLookup)
    } else {
        securefox_core::audit::run_audit(&vault, &options, &HibpLookup::new())
    };
    result.map_err(|e| CliError::network(e))
}

fn render(ctx: &VaultContext, r: &AuditReport) {
    ctx.output.heading("密码健康报告");
    ctx.output.line(format!("扫描 {} 条登录 · 发现 {} 个问题", r.scanned, r.total));
    ctx.output.line(format!("泄露查询：{}", match r.breach_lookup {
        securefox_core::audit::LookupMode::Off => "关闭".to_string(),
        securefox_core::audit::LookupMode::HibpKAnonymity => "HaveIBeenPwned（仅发送哈希前 5 位）".to_string(),
    }));
    ctx.output.line("");

    let section = |ctx: &VaultContext, title: String, rows: Vec<(String, String)>| {
        ctx.output.line(title);
        for (left, right) in rows {
            ctx.output.line(format!("  {:<28} {}", left, right));
        }
        ctx.output.line("");
    };

    if !r.breached.is_empty() {
        section(ctx, format!("🔴 已泄露（{}）", r.breached.len()), r.breached.iter().map(|f| (f.item_name.clone(), f.detail.clone())).collect());
    }
    if !r.reused.is_empty() {
        let involved: usize = r.reused.iter().map(|g: &ReuseGroup| g.count).sum();
        ctx.output.line(format!("🟠 重复使用（{} 组，涉及 {} 条）", r.reused.len(), involved));
        for g in &r.reused {
            ctx.output.line(format!("  ••••••••  × {}", g.count));
            for m in &g.members {
                ctx.output.line(format!("      {:<24} {}", m.site, m.username));
            }
        }
        ctx.output.line("");
    }
    if !r.weak.is_empty() {
        section(ctx, format!("🟡 弱密码（{}）", r.weak.len()), r.weak.iter().map(|f| (f.item_name.clone(), format!("{} · {}", f.detail, f.site))).collect());
    }
    if !r.stale.is_empty() {
        section(ctx, format!("🔵 长期未换（{}）", r.stale.len()), r.stale.iter().map(|f| (f.item_name.clone(), f.detail.clone())).collect());
    }
    if !r.no_2fa.is_empty() {
        section(ctx, format!("⚪ 高价值站点无 2FA（{}）", r.no_2fa.len()), r.no_2fa.iter().map(|f| (f.item_name.clone(), format!("{} 属于高价值站点但未配置 2FA", f.site))).collect());
    }
    if r.total == 0 {
        ctx.output.line("✓ 未发现问题");
    }
}
