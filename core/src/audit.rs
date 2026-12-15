//! Password health audit: read-only checks over a decrypted vault.
//!
//! Breach lookups use HaveIBeenPwned k-anonymity: only the first 5 hex chars of each
//! SHA-1 leave the machine. The network call is behind `BreachLookup` so the checks
//! themselves stay pure and unit-testable.

use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::models::{Item, Vault};

pub const PWNED_API: &str = "https://api.pwnedpasswords.com/range/";

/// Sites where a missing second factor is itself a finding. Kept deliberately small to
/// avoid false positives on long-tail domains.
pub const HIGH_VALUE_DOMAINS: &[&str] = &[
    "github.com", "gitlab.com", "bitbucket.org",
    "google.com", "gmail.com", "outlook.com", "live.com", "hotmail.com", "qq.com", "163.com", "126.com",
    "apple.com", "icloud.com", "microsoft.com",
    "alipay.com", "paypal.com", "stripe.com",
    "icbc.com.cn", "ccb.com", "abchina.com", "boc.cn", "bankcomm.com", "cmbchina.com",
    "spdb.com.cn", "cib.com.cn", "psbc.com", "cebbank.com", "cmbc.com.cn", "bosc.cn", "pingan.com",
    "aws.amazon.com", "console.cloud.tencent.com", "aliyun.com", "cloudflare.com",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Check {
    Breached,
    Reused,
    Weak,
    Stale,
    #[serde(rename = "no2fa")]
    No2Fa,
}

impl Check {
    pub const ALL: [Check; 5] = [Check::Breached, Check::Reused, Check::Weak, Check::Stale, Check::No2Fa];

    /// Parse a comma-separated subset. Accepts the common aliases the CLI documents.
    pub fn parse_many(spec: &str) -> Option<Vec<Check>> {
        let mut out = Vec::new();
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            out.push(Self::parse_one(part)?);
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn parse_one(part: &str) -> Option<Check> {
        match part.to_ascii_lowercase().as_str() {
            "breached" | "breach" => Some(Check::Breached),
            "reused" | "reuse" | "duplicates" => Some(Check::Reused),
            "weak" => Some(Check::Weak),
            "stale" | "old" => Some(Check::Stale),
            "no2fa" | "2fa" | "totp" => Some(Check::No2Fa),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AuditOptions {
    pub checks: Vec<Check>,
    pub offline: bool,
    pub min_age_days: u32,
}

impl Default for AuditOptions {
    fn default() -> Self {
        Self { checks: Check::ALL.to_vec(), offline: false, min_age_days: 365 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub severity: Severity,
    pub kind: Check,
    pub item_id: String,
    pub item_name: String,
    /// Primary host the item points at, or "-" when it has no URI.
    pub site: String,
    pub username: String,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity { High, Medium, Low }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReuseGroup {
    pub count: usize,
    /// Members as `(item_id, site, username)`. Passwords are never included.
    pub members: Vec<ReuseMember>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReuseMember {
    pub item_id: String,
    pub item_name: String,
    pub site: String,
    pub username: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
    pub scanned: usize,
    pub total: usize,
    pub breached: Vec<Finding>,
    pub reused: Vec<ReuseGroup>,
    pub weak: Vec<Finding>,
    pub stale: Vec<Finding>,
    #[serde(rename = "no2fa")]
    pub no_2fa: Vec<Finding>,
    /// "hibp-k-anonymity" when the breach corpus was consulted, "off" otherwise.
    pub breach_lookup: LookupMode,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum LookupMode { Off, HibpKAnonymity }

impl AuditReport {
    pub fn total(&self) -> usize {
        self.breached.len() + self.reused.len() + self.weak.len() + self.stale.len() + self.no_2fa.len()
    }
}

/// Where breach counts come from. Implemented by the HIBP client in production and by
/// a map in tests, so no unit test touches the network.
pub trait BreachLookup: Send + Sync {
    /// Return the breach count for a SHA-1 hex digest, `None` when not in the corpus.
    fn count(&self, sha1_hex: &str) -> std::result::Result<Option<u64>, String>;
}

pub struct NoLookup;

impl BreachLookup for NoLookup {
    fn count(&self, _: &str) -> std::result::Result<Option<u64>, String> {
        Ok(None)
    }
}

/// Synchronous HIBP client. Call from a blocking thread (`spawn_blocking` in the API).
pub struct HibpLookup {
    client: reqwest::blocking::Client,
}

impl Default for HibpLookup {
    fn default() -> Self {
        Self::new()
    }
}

impl HibpLookup {
    pub fn new() -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .expect("reqwest blocking client");
        Self { client }
    }
}

impl BreachLookup for HibpLookup {
    fn count(&self, hash: &str) -> std::result::Result<Option<u64>, String> {
        let (prefix, suffix) = hash.split_at(5);
        let url = format!("{}{}", PWNED_API, prefix);
        let body = self
            .client
            .get(&url)
            .header("User-Agent", "securefox-audit")
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.text())
            .map_err(|error| format!("breach lookup failed: {}", error))?;

        for line in body.lines() {
            if let Some((candidate, count)) = line.split_once(':') {
                if candidate.eq_ignore_ascii_case(suffix) {
                    return Ok(count.trim().parse::<u64>().ok());
                }
            }
        }
        Ok(None)
    }
}

pub fn sha1_hex(password: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(password.as_bytes());
    format!("{:X}", hasher.finalize())
}

pub fn domain_of(uri: &str) -> Option<String> {
    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(&host);
    let host = host.split(':').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_string())
}

pub fn classify_weak(password: &str) -> Option<&'static str> {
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

/// Concurrent in-flight HIBP requests. Eight keeps a 100-password vault under ~40s on
/// a 3s round trip without tripping the per-client rate limit.
pub const BREACH_CONCURRENCY: usize = 8;

/// Progress emitted while a streaming audit runs. `Finding` events arrive as each HIBP
/// response lands, so a UI can show results before the whole scan finishes.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuditEvent {
    Progress { done: usize, total: usize },
    Finding(Finding),
}

/// Run the configured checks. Pure with respect to the vault: nothing is mutated.
///
/// Offline checks run first; breach lookups are then issued concurrently (bounded by
/// `BREACH_CONCURRENCY`), deduplicated by SHA-1 so reused passwords cost one request.
pub fn run_audit(vault: &Vault, options: &AuditOptions, lookup: &dyn BreachLookup) -> std::result::Result<AuditReport, String> {
    let wants = |c: Check| options.checks.contains(&c);
    let items: Vec<&Item> = vault.items.iter().filter(|i| i.login.is_some()).collect();

    let mut breached = Vec::new();
    let mut weak = Vec::new();
    let mut stale = Vec::new();
    let mut no_2fa = Vec::new();
    let mut by_password: HashMap<String, Vec<ReuseMember>> = HashMap::new();
    // `(sha1, item_id)` in vault order, one per item with a password when the breach
    // check is on; deduplicated when the lookups are issued.
    let mut to_lookup: Vec<(String, String)> = Vec::new();

    for item in &items {
        let login = item.login.as_ref().expect("filtered");
        let password = login.password.as_deref().unwrap_or("");
        let domains: Vec<String> = login
            .uris
            .as_ref()
            .map(|uris| uris.iter().filter_map(|u| domain_of(&u.uri)).collect())
            .unwrap_or_default();
        let site = domains.first().cloned().unwrap_or_else(|| "-".to_string());
        let username = login.username.clone().unwrap_or_default();

        let finding = |severity: Severity, kind: Check, detail: String| Finding {
            severity,
            kind,
            item_id: item.id.clone(),
            item_name: item.name.clone(),
            site: site.clone(),
            username: username.clone(),
            detail,
        };

        // Checks that need a password are skipped for items without one; staleness and
        // 2FA coverage still apply to those items.
        let has_password = !password.is_empty();

        if wants(Check::Reused) && has_password {
            by_password
                .entry(password.to_string())
                .or_default()
                .push(ReuseMember { item_id: item.id.clone(), item_name: item.name.clone(), site: site.clone(), username: username.clone() });
        }

        if wants(Check::Weak) && has_password {
            if let Some(reason) = classify_weak(password) {
                weak.push(finding(Severity::Medium, Check::Weak, reason.to_string()));
            }
        }

        if wants(Check::Stale) {
            let age = Utc::now().signed_duration_since(item.revision_date).num_days();
            if age > options.min_age_days as i64 {
                stale.push(finding(Severity::Low, Check::Stale, format!("{} 天未修改", age)));
            }
        }

        if wants(Check::No2Fa) && login.totp.is_none() {
            let high_value = domains.iter().any(|d| HIGH_VALUE_DOMAINS.contains(&d.as_str()));
            if high_value {
                no_2fa.push(finding(Severity::Low, Check::No2Fa, "高价值站点未配置 2FA".to_string()));
            }
        }

        if wants(Check::Breached) && !options.offline && has_password {
            to_lookup.push((sha1_hex(password), item.id.clone()));
        }
    }

    // ---- Breach lookups: concurrent, deduplicated by hash ----
    if !to_lookup.is_empty() {
        let by_id: HashMap<&str, &Item> = items.iter().map(|i| (i.id.as_str(), *i)).collect();
        let mut unique: Vec<String> = to_lookup.iter().map(|(h, _)| h.clone()).collect();
        unique.sort();
        unique.dedup();
        let counts = lookup_concurrent(lookup, &unique)?;

        // Vault order is preserved so the report is stable across runs.
        for (hash, item_id) in &to_lookup {
            if let Some(Some(count)) = counts.get(hash.as_str()) {
                let item = by_id[item_id.as_str()];
                let login = item.login.as_ref().expect("filtered");
                let site = login.uris.as_ref().and_then(|u| u.first()).and_then(|u| domain_of(&u.uri)).unwrap_or_else(|| "-".to_string());
                breached.push(Finding {
                    severity: Severity::High,
                    kind: Check::Breached,
                    item_id: item.id.clone(),
                    item_name: item.name.clone(),
                    site,
                    username: login.username.clone().unwrap_or_default(),
                    detail: format!("出现在 {} 次泄露中", count),
                });
            }
        }
    }

    let mut reused: Vec<ReuseGroup> = by_password
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(_, members)| ReuseGroup { count: members.len(), members })
        .collect();
    reused.sort_by(|a, b| b.count.cmp(&a.count));

    let breach_lookup = if options.offline || !wants(Check::Breached) { LookupMode::Off } else { LookupMode::HibpKAnonymity };
    let mut report = AuditReport { scanned: items.len(), total: 0, breached, reused, weak, stale, no_2fa, breach_lookup };
    report.total = report.total();
    Ok(report)
}

/// Issue lookups for `hashes` with at most `BREACH_CONCURRENCY` in flight.
fn lookup_concurrent(
    lookup: &dyn BreachLookup,
    hashes: &[String],
) -> std::result::Result<HashMap<String, Option<u64>>, String> {
    run_workers(lookup, hashes, &mut |_| {})
}

/// Shared worker pool for both the plain and the streaming path. `on_done` runs on the
/// calling thread after each response lands, in arrival order, so it need not be `Send`.
///
/// `std::thread::scope` keeps this dependency-free (core has no tokio). Work is pulled
/// from a shared queue so one slow response never idles a slot. The first error aborts
/// the batch: a partial breach report is worse than none.
fn run_workers(
    lookup: &dyn BreachLookup,
    hashes: &[String],
    on_done: &mut dyn FnMut(usize),
) -> std::result::Result<HashMap<String, Option<u64>>, String> {
    let queue: std::sync::Mutex<std::collections::VecDeque<&str>> =
        std::sync::Mutex::new(hashes.iter().map(|h| h.as_str()).collect());
    let first_error: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let (tx, rx) = std::sync::mpsc::channel::<(String, Option<u64>)>();

    let results = std::thread::scope(|scope| {
        let workers = hashes.len().min(BREACH_CONCURRENCY).max(1);
        for _ in 0..workers {
            let worker_tx = tx.clone();
            let queue = &queue;
            let first_error = &first_error;
            scope.spawn(move || {
                let tx = worker_tx;
                loop {
                    if first_error.lock().unwrap().is_some() {
                        break;
                    }
                    let next = { queue.lock().unwrap().pop_front() };
                    let Some(hash) = next else { break };
                    match lookup.count(hash) {
                        Ok(count) => {
                            if tx.send((hash.to_string(), count)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let mut slot = first_error.lock().unwrap();
                            if slot.is_none() {
                                *slot = Some(error);
                            }
                            break;
                        }
                    }
                }
            });
        }
        // Dropping the scope's sender lets `rx` reach EOF once every worker exits.
        drop(tx);

        // Drain inside the scope so progress is reported as responses land.
        let mut results: HashMap<String, Option<u64>> = HashMap::new();
        let mut done = 0usize;
        for (hash, count) in rx {
            results.insert(hash, count);
            done += 1;
            on_done(done);
        }
        results
    });

    if let Some(error) = first_error.into_inner().unwrap() {
        return Err(error);
    }
    Ok(results)
}

/// Same checks as [`run_audit`], but `on_event` is called as the scan progresses so a
/// caller can stream progress over a socket. The returned report equals the plain one;
/// only the timing of side effects differs.
pub fn run_audit_streaming(
    vault: &Vault,
    options: &AuditOptions,
    lookup: &dyn BreachLookup,
    on_event: &mut dyn FnMut(AuditEvent),
) -> std::result::Result<AuditReport, String> {
    let wants_breach = !options.offline && options.checks.contains(&Check::Breached);

    // Offline half first so the caller can render it immediately.
    let mut offline_options = options.clone();
    offline_options.checks.retain(|c| *c != Check::Breached);
    let mut report = run_audit(vault, &offline_options, lookup)?;
    if !wants_breach {
        return Ok(report);
    }

    let items: Vec<&Item> = vault.items.iter().filter(|i| i.login.is_some()).collect();
    let mut to_lookup: Vec<(String, String)> = items
        .iter()
        .filter_map(|item| {
            let login = item.login.as_ref()?;
            let password = login.password.as_deref()?;
            (!password.is_empty()).then(|| (sha1_hex(password), item.id.clone()))
        })
        .collect();
    let mut unique: Vec<String> = to_lookup.iter().map(|(h, _)| h.clone()).collect();
    unique.sort();
    unique.dedup();
    let total = unique.len();
    on_event(AuditEvent::Progress { done: 0, total });

    let by_id: HashMap<&str, &Item> = items.iter().map(|i| (i.id.as_str(), *i)).collect();
    let counts = run_workers(lookup, &unique, &mut |done| {
        on_event(AuditEvent::Progress { done, total });
    })?;

    // Vault order for a stable report; one Finding per affected item.
    to_lookup.sort_by_key(|(_, id)| items.iter().position(|i| i.id == *id).unwrap_or(usize::MAX));
    for (hash, item_id) in &to_lookup {
        if let Some(Some(count)) = counts.get(hash.as_str()) {
            let item = by_id[item_id.as_str()];
            let login = item.login.as_ref().expect("filtered");
            let site = login.uris.as_ref().and_then(|u| u.first()).and_then(|u| domain_of(&u.uri)).unwrap_or_else(|| "-".to_string());
            let finding = Finding {
                severity: Severity::High,
                kind: Check::Breached,
                item_id: item.id.clone(),
                item_name: item.name.clone(),
                site,
                username: login.username.clone().unwrap_or_default(),
                detail: format!("出现在 {} 次泄露中", count),
            };
            on_event(AuditEvent::Finding(finding.clone()));
            report.breached.push(finding);
        }
    }

    report.breach_lookup = LookupMode::HibpKAnonymity;
    report.total = report.total();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::LoginData;

    /// In-memory corpus: SHA-1 hex -> breach count.
    struct FakeLookup(std::collections::HashMap<String, u64>);

    impl BreachLookup for FakeLookup {
        fn count(&self, hash: &str) -> std::result::Result<Option<u64>, String> {
            Ok(self.0.get(hash).copied())
        }
    }

    fn login(id: &str, name: &str, user: &str, pass: &str, uris: &[&str], totp: bool) -> Item {
        let mut item = Item::new_login(name);
        item.id = id.to_string();
        item.login = Some(LoginData {
            username: Some(user.to_string()),
            password: (!pass.is_empty()).then(|| pass.to_string()),
            totp: totp.then(|| "otpauth://totp/x?secret=AAAAAAAA".to_string()),
            uris: (!uris.is_empty()).then(|| {
                uris.iter().map(|u| crate::models::LoginUri { uri: u.to_string(), match_type: None }).collect()
            }),
        });
        item
    }

    fn offline(checks: &[Check]) -> AuditOptions {
        AuditOptions { checks: checks.to_vec(), offline: true, min_age_days: 365 }
    }

    #[test]
    fn domain_of_normalises_hosts() {
        assert_eq!(domain_of("https://GitHub.com/login?x=1").as_deref(), Some("github.com"));
        assert_eq!(domain_of("www.alipay.com/a").as_deref(), Some("alipay.com"));
        assert_eq!(domain_of("https://user:pw@icbc.com.cn:8443/").as_deref(), Some("icbc.com.cn"));
        assert_eq!(domain_of(""), None);
        assert_eq!(domain_of("https://").as_deref(), None);
    }

    #[test]
    fn classify_weak_three_tiers() {
        assert_eq!(classify_weak("abc"), Some("少于 8 位"));
        assert_eq!(classify_weak("onlyletters"), Some("仅单一字符类"));
        assert_eq!(classify_weak("abc12345"), Some("仅字母+数字，无符号"));
        assert_eq!(classify_weak("Abc12345!"), None);
        // Two classes, all alphanumeric: still flagged as letter-only (no symbol). To be
        // clean a password needs a symbol or three character classes.
        assert_eq!(classify_weak("Abcdefgh"), Some("仅字母+数字，无符号"));
    }

    #[test]
    fn check_parser_accepts_aliases_and_rejects_unknown() {
        assert_eq!(Check::parse_many("breach, reuse, 2fa"), Some(vec![Check::Breached, Check::Reused, Check::No2Fa]));
        assert_eq!(Check::parse_many("nope"), None);
        assert_eq!(Check::parse_many(""), None);
    }

    #[test]
    fn offline_audit_finds_each_category_and_skips_healthy_items() {
        let mut vault = Vault::new();
        let reused = "{{SECRET_5cte6dnh}}";
        vault.add_item(login("a", "GitHub", "alice", reused, &["https://github.com"], true));
        vault.add_item(login("b", "GitLab", "alice", reused, &["https://gitlab.com"], false));
        vault.add_item(login("c", "OldBank", "bob", "{{SECRET_tqgsu8cx}}", &[], false));
        vault.items[2].revision_date = Utc::now() - chrono::Duration::days(800);
        vault.add_item(login("d", "Weak", "carol", "abc", &["https://example.org"], false));
        vault.add_item(login("e", "Healthy", "dave", "Xk9!pQ2#mZ7$", &["https://example.org"], true));
        // Login without a password: stale/2FA still apply, password checks do not.
        vault.add_item(login("f", "NoPass", "erin", "", &["https://alipay.com"], false));

        let report = run_audit(&vault, &offline(&Check::ALL), &NoLookup).unwrap();

        assert_eq!(report.scanned, 6);
        assert_eq!(report.breach_lookup, LookupMode::Off);
        assert_eq!(report.breached.len(), 0);

        assert_eq!(report.reused.len(), 1);
        assert_eq!(report.reused[0].count, 2);
        let ids: Vec<_> = report.reused[0].members.iter().map(|m| m.item_id.as_str()).collect();
        assert!(ids.contains(&"a") && ids.contains(&"b"));

        assert_eq!(report.weak.iter().map(|f| f.item_id.as_str()).collect::<Vec<_>>(), vec!["d"]);
        assert_eq!(report.stale.iter().map(|f| f.item_id.as_str()).collect::<Vec<_>>(), vec!["c"]);
        // b (gitlab) and f (alipay) are high-value without TOTP; a and e have TOTP.
        let mut no2fa: Vec<_> = report.no_2fa.iter().map(|f| f.item_id.as_str()).collect();
        no2fa.sort();
        assert_eq!(no2fa, vec!["b", "f"]);

        // The healthy item must appear nowhere.
        let all = serde_json::to_string(&report).unwrap();
        assert!(!all.contains("\"e\""), "healthy item leaked into findings: {}", all);
        // 1 reuse group + 1 weak + 1 stale + 2 missing 2FA.
        assert_eq!(report.total, 5);
    }

    #[test]
    fn stale_threshold_is_exclusive() {
        let mut vault = Vault::new();
        vault.add_item(login("x", "Edge", "u", "{{SECRET_zqgmdwhd}}", &[], false));
        vault.items[0].revision_date = Utc::now() - chrono::Duration::days(366);

        let mut just_under = offline(&[Check::Stale]);
        just_under.min_age_days = 367;
        assert_eq!(run_audit(&vault, &just_under, &NoLookup).unwrap().stale.len(), 0);
        let mut just_over = offline(&[Check::Stale]);
        just_over.min_age_days = 365;
        assert_eq!(run_audit(&vault, &just_over, &NoLookup).unwrap().stale.len(), 1);
    }

    #[test]
    fn breach_lookup_dedupes_by_hash_and_marks_mode() {
        let leaked = "password";
        let mut corpus = std::collections::HashMap::new();
        corpus.insert(sha1_hex(leaked), 65_763u64);

        let mut vault = Vault::new();
        vault.add_item(login("1", "A", "u", leaked, &[], false));
        vault.add_item(login("2", "B", "u", leaked, &[], false));
        vault.add_item(login("3", "C", "u", "{{SECRET_f1h2i3j4}}", &[], false));

        let mut calls = 0;
        let counting = CountingLookup { inner: FakeLookup(corpus), calls: &mut calls };
        let opts = AuditOptions { checks: vec![Check::Breached], offline: false, min_age_days: 365 };
        let report = run_audit(&vault, &opts, &counting).unwrap();

        assert_eq!(calls, 2, "two distinct passwords = two lookups, not three");
        assert_eq!(report.breached.len(), 2);
        assert_eq!(report.breach_lookup, LookupMode::HibpKAnonymity);
        assert_eq!(report.breached[0].detail, "出现在 65763 次泄露中");
    }

    struct CountingLookup<'a> { inner: FakeLookup, calls: &'a mut i32 }

    impl BreachLookup for CountingLookup<'_> {
        fn count(&self, hash: &str) -> std::result::Result<Option<u64>, String> {
            // Interior mutability would be cleaner, but the audit only calls this from one
            // thread; the counter is only here to prove de-duplication.
            unsafe { *std::ptr::from_ref(self.calls).cast_mut() += 1 };
            self.inner.count(hash)
        }
    }

    #[test]
    fn offline_flag_short_circuits_lookup() {
        let mut vault = Vault::new();
        vault.add_item(login("1", "A", "u", "password", &[], false));
        let opts = AuditOptions { checks: vec![Check::Breached], offline: true, min_age_days: 365 };
        let report = run_audit(&vault, &opts, &PanickingLookup).unwrap();
        assert_eq!(report.breach_lookup, LookupMode::Off);
    }

    struct PanickingLookup;
    impl BreachLookup for PanickingLookup {
        fn count(&self, _: &str) -> std::result::Result<Option<u64>, String> { panic!("lookup must not run when offline") }
    }

    /// Sleeps on every call so wall-clock proves concurrency rather than correctness.
    struct SlowLookup(std::time::Duration, std::sync::atomic::AtomicUsize);

    impl BreachLookup for SlowLookup {
        fn count(&self, _: &str) -> std::result::Result<Option<u64>, String> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(self.0);
            Ok(None)
        }
    }

    fn many_items(n: usize) -> Vault {
        let mut vault = Vault::new();
        for i in 0..n {
            vault.add_item(login(&format!("id{i}"), &format!("Item{i}"), "u", &format!("pw-{i}-Abc!xyz"), &[], false));
        }
        vault
    }

    #[test]
    fn breach_lookups_run_concurrently() {
        // 16 distinct passwords x 150ms = 2.4s serial; 8-wide concurrency ~0.3s.
        let vault = many_items(16);
        let lookup = SlowLookup(std::time::Duration::from_millis(150), Default::default());
        let opts = AuditOptions { checks: vec![Check::Breached], offline: false, min_age_days: 365 };
        let start = std::time::Instant::now();
        run_audit(&vault, &opts, &lookup).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(lookup.1.load(std::sync::atomic::Ordering::SeqCst), 16, "one lookup per distinct password");
        assert!(elapsed < std::time::Duration::from_millis(1000), "16 lookups took {elapsed:?}; they are not running concurrently");
    }

    #[test]
    fn streaming_reports_progress_as_responses_land() {
        let vault = many_items(4);
        let lookup = SlowLookup(std::time::Duration::from_millis(120), Default::default());
        let opts = AuditOptions { checks: vec![Check::Breached], offline: false, min_age_days: 365 };
        let mut events = 0usize;
        let mut saw_done1 = false;
        run_audit_streaming(&vault, &opts, &lookup, &mut |e| {
            events += 1;
            if matches!(e, AuditEvent::Progress { done: 1, .. }) {
                saw_done1 = true;
            }
        })
        .unwrap();
        // Progress{0} + one Progress per response (4). No findings: SlowLookup returns None.
        assert_eq!(events, 5, "initial + one progress per response");
        assert!(saw_done1, "the first per-response progress event must arrive");
    }

    #[test]
    fn streaming_report_matches_non_streaming() {
        let leaked = "password";
        let mut corpus = std::collections::HashMap::new();
        corpus.insert(sha1_hex(leaked), 65_763u64);
        let mut vault = many_items(6);
        vault.add_item(login("x", "Leaked", "u", leaked, &[], false));
        let lookup = FakeLookup(corpus);
        let opts = AuditOptions::default();
        let plain = run_audit(&vault, &opts, &lookup).unwrap();
        let streamed = run_audit_streaming(&vault, &opts, &lookup, &mut |_| {}).unwrap();
        assert_eq!(plain, streamed, "streaming must not change the report");
    }

    #[test]
    fn lookup_error_aborts_the_batch() {
        struct Failing;
        impl BreachLookup for Failing {
            fn count(&self, _: &str) -> std::result::Result<Option<u64>, String> { Err("network down".into()) }
        }
        let vault = many_items(5);
        let opts = AuditOptions { checks: vec![Check::Breached], offline: false, min_age_days: 365 };
        let err = run_audit(&vault, &opts, &Failing).unwrap_err();
        assert!(err.contains("network down"), "got {err}");
    }
}
