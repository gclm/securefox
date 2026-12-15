//! `sfox audit` — read-only password health report.
//!
//! Finds risk in the vault without changing anything. Breach lookup uses HaveIBeenPwned
//! k-anonymity protocol: only the first 5 hex chars of each SHA-1 leave the machine.

use std::collections::HashMap;

use chrono::Utc;
use serde::Serialize;
use sha1::{Digest, Sha1};

use crate::output::{CliError, ExitCode, Format};
use crate::session::VaultContext;
use crate::AuditArgs;

const PWNED_API: &str = "https://api.pwnedpasswords.com/range/";

/// Sites where a missing second factor is itself a finding. Kept deliberately small to
/// avoid false positives on long-tail domains.
const HIGH_VALUE_DOMAINS: &[&str] = &[
    "github.com", "gitlab.com", "bitbucket.org",
    "google.com", "gmail.com", "outlook.com", "live.com", "hotmail.com", "qq.com", "163.com", "126.com",
    "apple.com", "icloud.com", "microsoft.com",
    "alipay.com", "paypal.com", "stripe.com",
    "icbc.com.cn", "ccb.com", "abchina.com", "boc.cn", "bankcomm.com", "cmbchina.com",
    "spdb.com.cn", "cib.com.cn", "psbc.com", "cebbank.com", "cmbc.com.cn", "bosc.cn", "pingan.com",
    "aws.amazon.com", "console.cloud.tencent.com", "aliyun.com", "cloudflare.com",
];

#[derive(Serialize, Debug)]
pub struct Finding {
    pub severity: &'static str,
    pub kind: &'static str,
    pub item: String,
    pub item_id: String,
    pub detail: String,
}

#[derive(Serialize)]
struct ReuseGroup {
    count: usize,
    items: Vec<String>,
}

#[derive(Serialize)]
struct Report {
    scanned: usize,
    breached: Vec<Finding>,
    reused: Vec<ReuseGroup>,
    weak: Vec<Finding>,
    stale: Vec<Finding>,
    no_2fa: Vec<Finding>,
    breach_lookup: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Breached,
    Reused,
    Weak,
    Stale,
    No2Fa,
}

impl Check {
    fn parse(spec: &str) -> Result<Vec<Check>, CliError> {
        let mut out = Vec::new();
        for part in spec.split(',').map(|p| p.trim()).filter(|p| !p.is_empty()) {
            out.push(match part.to_ascii_lowercase().as_str() {
                "breached" | "breach" => Check::Breached,
                "reused" | "reuse" | "duplicates" => Check::Reused,
                "weak" => Check::Weak,
                "stale" | "old" => Check::Stale,
                "no2fa" | "2fa" | "totp" => Check::No2Fa,
                other => return Err(CliError::usage(format!("unknown check: {}", other))),
            });
        }
        Ok(out)
    }
}

fn domain_of(uri: &str) -> Option<String> {
    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(&host);
    let host = host.split(':').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_string())
}

fn classify_weak(password: &str) -> Option<&'static str> {
    if password.len() < 8 {
        return Some("少于 8 位");
    }
    let classes = [
        password.chars().any(|c| c.is_ascii_lowercase()),
        password.chars().any(|c| c.is_ascii_uppercase()),
        password.chars().any(|c| c.is_ascii_digit()),
        password.chars().any(|c| !c.is_alphanumeric()),
    ]
    .into_iter()
    .filter(|b| *b)
    .count();
    if classes == 1 {
        Some("仅单一字符类")
    } else if classes == 2 && password.chars().all(|c| c.is_alphanumeric()) {
        Some("仅字母+数字，无符号")
    } else {
        None
    }
}

fn sha1_hex(password: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(password.as_bytes());
    format!("{:X}", hasher.finalize())
}

/// k-anonymity lookup: send 5 chars, get back every leaked suffix under that prefix.
fn pwned_count(client: &reqwest::blocking::Client, hash: &str) -> Result<Option<u64>, CliError> {
    let (prefix, suffix) = hash.split_at(5);
    let url = format!("{}{}", PWNED_API, prefix);

    let body = client
        .get(&url)
        .header("User-Agent", "securefox-audit")
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.text())
        .map_err(|error| CliError::network(format!("breach lookup failed: {}", error)))?;

    for line in body.lines() {
        if let Some((candidate, count)) = line.split_once(':') {
            if candidate.eq_ignore_ascii_case(suffix) {
                return Ok(count.trim().parse::<u64>().ok());
            }
        }
    }
    Ok(None)
}

pub fn run(ctx: &VaultContext, args: AuditArgs) -> Result<(), CliError> {
    let checks = match &args.only {
        Some(spec) => Check::parse(spec)?,
        None => vec![Check::Breached, Check::Reused, Check::Weak, Check::Stale, Check::No2Fa],
    };
    let wants = |c: Check| checks.contains(&c);

    let (vault, _password) = ctx.load()?;
    let items: Vec<_> = vault.items.iter().filter(|i| i.login.is_some()).collect();

    let mut breached = Vec::new();
    let mut weak = Vec::new();
    let mut stale = Vec::new();
    let mut no_2fa = Vec::new();
    let mut by_password: HashMap<String, Vec<String>> = HashMap::new();

    // One client, one lookup per distinct hash: reused passwords cost a single request.
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| CliError::network(format!("http client: {}", error)))?;
    let mut seen: HashMap<String, Option<u64>> = HashMap::new();

    for item in &items {
        let login = item.login.as_ref().unwrap();
        let password = login.password.as_deref().unwrap_or("");
        // Checks that need a password are skipped for items without one; staleness and
        // 2FA coverage still apply to those items.

        let domains: Vec<String> = login
            .uris
            .as_ref()
            .map(|uris| uris.iter().filter_map(|u| domain_of(&u.uri)).collect())
            .unwrap_or_default();
        let site = domains.first().cloned().unwrap_or_else(|| "-".to_string());
        let user = login.username.clone().unwrap_or_default();
        let label = format!("{}\t{}", site, user);

        if wants(Check::Reused) && !password.is_empty() {
            by_password.entry(password.to_string()).or_default().push(label.clone());
        }

        if wants(Check::Weak) && !password.is_empty() {
            if let Some(reason) = classify_weak(password) {
                weak.push(Finding {
                    severity: "medium",
                    kind: "weak",
                    item: item.name.clone(),
                    item_id: item.id.clone(),
                    detail: format!("{} · {}", reason, site),
                });
            }
        }

        if wants(Check::Stale) {
            let age = Utc::now().signed_duration_since(item.revision_date).num_days();
            if age > args.min_age as i64 {
                stale.push(Finding {
                    severity: "low",
                    kind: "stale",
                    item: item.name.clone(),
                    item_id: item.id.clone(),
                    detail: format!("{} 天未修改", age),
                });
            }
        }

        if wants(Check::No2Fa) && login.totp.is_none() {
            let high_value = domains.iter().any(|d| HIGH_VALUE_DOMAINS.contains(&d.as_str()));
            if high_value {
                no_2fa.push(Finding {
                    severity: "low",
                    kind: "no_2fa",
                    item: item.name.clone(),
                    item_id: item.id.clone(),
                    detail: format!("{} 属于高价值站点但未配置 2FA", site),
                });
            }
        }

        if wants(Check::Breached) && !args.offline && !password.is_empty() {
            let hash = sha1_hex(password);
            let count = match seen.get(&hash) {
                Some(cached) => *cached,
                None => {
                    let found = pwned_count(&client, &hash)?;
                    seen.insert(hash, found);
                    found
                }
            };
            if let Some(count) = count {
                breached.push(Finding {
                    severity: "high",
                    kind: "breached",
                    item: item.name.clone(),
                    item_id: item.id.clone(),
                    detail: format!("出现在 {} 次泄露中", count),
                });
            }
        }
    }

    let reused: Vec<ReuseGroup> = by_password
        .into_iter()
        .filter(|(_, items)| items.len() >= 2)
        .map(|(_, items)| ReuseGroup { count: items.len(), items })
        .collect();

    let lookup = if args.offline || !wants(Check::Breached) { "off" } else { "hibp-k-anonymity" };
    let report = Report { scanned: items.len(), breached, reused, weak, stale, no_2fa, breach_lookup: lookup };

    if ctx.output.format == Format::Json {
        ctx.output.json(&report);
    } else {
        render(ctx, &report);
    }

    // Mirror grep: findings present means non-zero, so CI can gate on it.
    let total = total_of(&report);
    if total == 0 {
        Ok(())
    } else {
        Err(CliError { message: String::new(), exit: ExitCode::Failure })
    }
}

fn total_of(r: &Report) -> usize {
    r.breached.len() + r.reused.len() + r.weak.len() + r.stale.len() + r.no_2fa.len()
}

fn render(ctx: &VaultContext, r: &Report) {
    ctx.output.heading("密码健康报告");
    ctx.output.line(format!("扫描 {} 条登录 · 发现 {} 个问题", r.scanned, total_of(r)));
    ctx.output.line(format!("泄露查询：{}", match r.breach_lookup {
        "off" => "关闭".to_string(),
        _ => "HaveIBeenPwned（仅发送哈希前 5 位）".to_string(),
    }));
    ctx.output.line("");

    if !r.breached.is_empty() {
        ctx.output.line(format!("🔴 已泄露（{}）", r.breached.len()));
        for f in &r.breached {
            ctx.output.line(format!("  {:<28} {}", f.item, f.detail));
        }
        ctx.output.line("");
    }
    if !r.reused.is_empty() {
        let involved: usize = r.reused.iter().map(|g| g.count).sum();
        ctx.output.line(format!("🟠 重复使用（{} 组，涉及 {} 条）", r.reused.len(), involved));
        for g in &r.reused {
            ctx.output.line(format!("  ••••••••  × {}", g.count));
            for it in &g.items {
                let mut parts = it.split('\t');
                let site = parts.next().unwrap_or("-");
                let user = parts.next().unwrap_or("");
                ctx.output.line(format!("      {:<24} {}", site, user));
            }
        }
        ctx.output.line("");
    }
    if !r.weak.is_empty() {
        ctx.output.line(format!("🟡 弱密码（{}）", r.weak.len()));
        for f in &r.weak {
            ctx.output.line(format!("  {:<28} {}", f.item, f.detail));
        }
        ctx.output.line("");
    }
    if !r.stale.is_empty() {
        ctx.output.line(format!("🔵 长期未换（{}）", r.stale.len()));
        for f in &r.stale {
            ctx.output.line(format!("  {:<28} {}", f.item, f.detail));
        }
        ctx.output.line("");
    }
    if !r.no_2fa.is_empty() {
        ctx.output.line(format!("⚪ 高价值站点无 2FA（{}）", r.no_2fa.len()));
        for f in &r.no_2fa {
            ctx.output.line(format!("  {:<28} {}", f.item, f.detail));
        }
        ctx.output.line("");
    }
    if total_of(r) == 0 {
        ctx.output.line("✓ 未发现问题");
    }
}
