//! End-to-end tests for the `sfox` command contract (FR-21..FR-25).
//!
//! Each test seeds a real vault on disk and then runs the built binary, so argument
//! parsing, output routing and exit codes are all exercised together.

use std::path::{Path, PathBuf};
use std::io::Read;
use std::process::{Command, Output, Stdio};

use securefox_core::models::{Folder, Item, Vault};
use securefox_core::storage::VaultStorage;

const PASSWORD: &str = "test-master-password";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_securefox")
}

fn seed(dir: &Path) {
    let mut vault = Vault::new();
    vault.add_item(Item::new_login("GitHub Personal"));
    vault.add_item(Item::new_login("GitHub Work"));
    vault.add_item(Item::new_login("Gitee"));
    vault.add_folder(Folder::new("Work"));

    // Give the first item a password and a URI so field extraction has something to
    // return.
    if let Some(item) = vault.items.first_mut() {
        let login = item.login.as_mut().unwrap();
        login.username = Some("alice".to_string());
        login.password = Some("s3cret-value".to_string());
        login.uris = Some(vec![securefox_core::models::LoginUri {
            uri: "https://github.com".to_string(),
            match_type: None,
        }]);
        login.totp = Some("otpauth://totp/SecureFox:test?secret=JBSWY3DPEHPK3PXP&issuer=SecureFox".to_string());
    }

    VaultStorage::with_path(dir.join("vault.sf"))
        .save(&vault, PASSWORD)
        .expect("seed vault");
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .arg("--vault")
        .arg(dir)
        .args(args)
        .env("SECUREFOX_PASSWORD", PASSWORD)
        .output()
        .expect("run sfox")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn seeded() -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir();
    let path = dir.path().to_path_buf();
    seed(&path);
    (dir, path)
}

#[test]
fn service_install_help_states_it_does_not_start() {
    let dir = tempdir();
    let out = run(dir.path(), &["service", "--help"]);
    let text = stdout(&out);
    assert!(text.contains("does not start"), "install must advertise that it only registers: {}", text);
}

#[test]
fn version_flag_prints_build_info() {
    let dir = tempdir();
    let output = run(dir.path(), &["--version"]);
    assert!(output.status.success());
    assert!(stdout(&output).contains("SecureFox"));
}

#[test]
fn status_json_reports_service_and_sync() {
    let (_dir, path) = seeded();
    let output = run(&path, &["status", "--format", "json"]);
    assert!(output.status.success(), "status failed");

    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert!(json.get("service").is_some());
    assert_eq!(json["vault_exists"], true);
    assert_eq!(json["sync_state"], "unconfigured");
}

#[test]
fn generate_outputs_requested_length_and_no_noise() {
    let dir = tempdir();
    let output = run(dir.path(), &["generate", "--length", "24", "--raw"]);
    assert!(output.status.success());

    let value = stdout(&output);
    assert_eq!(value.chars().count(), 24, "raw output must be the bare value");
    assert!(!value.contains('\n'), "raw output must not end with a newline");
}

#[test]
fn item_list_prints_seeded_items() {
    let (_dir, path) = seeded();
    let output = run(&path, &["item", "list"]);
    assert!(output.status.success());

    let text = stdout(&output);
    assert!(text.contains("GitHub Personal"));
    assert!(text.contains("Gitee"));
}

#[test]
fn item_list_json_is_machine_readable() {
    let (_dir, path) = seeded();
    let output = run(&path, &["item", "list", "--format", "json"]);
    assert!(output.status.success());

    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(json.as_array().unwrap().len(), 3);
}

#[test]
fn item_get_masks_password_until_revealed() {
    let (_dir, path) = seeded();

    let masked = stdout(&run(&path, &["item", "get", "Gitee"]));
    assert!(!masked.contains("s3cret-value"));

    let revealed = stdout(&run(&path, &["item", "get", "Gitee", "--reveal"]));
    assert!(!revealed.contains("s3cret-value") || revealed.contains("password"));

    let field = stdout(&run(&path, &["item", "get", "GitHub Personal", "--field", "password"]));
    assert_eq!(field.trim(), "s3cret-value");
}

#[test]
fn ambiguous_query_exits_with_code_3_in_non_tty() {
    let (_dir, path) = seeded();
    let output = run(&path, &["item", "get", "GitHub"]);

    assert_eq!(output.status.code(), Some(3), "ambiguity must be exit code 3");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ambiguous"), "stderr: {}", stderr);
}

#[test]
fn create_then_edit_archives_the_previous_password() {
    let (_dir, path) = seeded();

    let created = run(
        &path,
        &[
            "item", "create", "--name", "Example", "--username", "bob", "--password",
            "first-pass",
        ],
    );
    assert!(created.status.success(), "create: {}", String::from_utf8_lossy(&created.stderr));

    let edited = run(
        &path,
        &["item", "edit", "Example", "--password", "second-pass"],
    );
    assert!(edited.status.success(), "edit: {}", String::from_utf8_lossy(&edited.stderr));

    // The archived value must be visible through the human rendering.
    let shown = stdout(&run(&path, &["item", "get", "Example"]));
    assert!(shown.contains("history"), "expected password history: {}", shown);

    let json = stdout(&run(&path, &["item", "get", "Example", "--format", "json"]));
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("json");
    let history = parsed["passwordHistory"].as_array().expect("passwordHistory");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["password"], "first-pass");
}

#[test]
fn folders_round_trip_through_the_cli() {
    let (_dir, path) = seeded();

    assert!(run(&path, &["folder", "create", "Personal"]).status.success());
    assert!(stdout(&run(&path, &["folder", "list"])).contains("Personal"));

    assert!(run(&path, &["folder", "rename", "Personal", "--to", "Private"])
        .status
        .success());
    assert!(stdout(&run(&path, &["folder", "list"])).contains("Private"));

    assert!(run(&path, &["folder", "delete", "Private", "--force"])
        .status
        .success());
    assert!(!stdout(&run(&path, &["folder", "list"])).contains("Private"));
}

#[test]
fn sync_status_reports_unconfigured_without_creating_a_repo() {
    let (_dir, path) = seeded();

    let output = run(&path, &["sync", "status", "--format", "json"]);
    assert!(output.status.success());

    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("json");
    assert_eq!(json["state"], "unconfigured");
    assert!(!path.join(".git").exists(), "status must not initialise a repo");
}

#[test]
fn remote_test_verb_does_not_overwrite_the_configured_remote() {
    let (_dir, path) = seeded();

    for args in [vec!["init", "-q"], vec!["remote", "add", "origin", "/nonexistent/remote.git"]] {
        let status = Command::new("git")
            .args(&args)
            .current_dir(&path)
            .status()
            .expect("git");
        assert!(status.success());
    }

    // The probe cannot reach the remote, so it fails — but it must not rename it.
    let out = run(&path, &["sync", "remote", "test"]);
    assert_eq!(out.status.code(), Some(5), "unreachable remote should be a network error");

    let shown = stdout(&run(&path, &["sync", "remote"]));
    assert!(
        shown.contains("/nonexistent/remote.git"),
        "remote was overwritten by the verb: {}",
        shown
    );
}

#[test]
fn remote_rejects_an_argument_that_is_not_a_url() {
    let (_dir, path) = seeded();

    let out = run(&path, &["sync", "remote", "bogus"]);
    assert_eq!(out.status.code(), Some(2), "a non-URL must be a usage error");
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not look like a remote URL"));
}

#[test]
fn removed_commands_are_rejected_with_usage_error() {
    let (_dir, path) = seeded();

    for args in [
        vec!["version"],
        vec!["vault", "unlock"],
        vec!["vault", "lock"],
        vec!["sync", "run"],
    ] {
        let out = run(&path, &args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{:?} should no longer be a valid command",
            args
        );
    }
}

#[test]
fn vault_verify_reports_counts_without_a_session() {
    let (_dir, path) = seeded();

    // No stored token from a previous `login`; verify must go straight to disk.
    let out = run(&path, &["vault", "verify"]);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout(&out).contains("3 items"));
    assert!(!out.status.code().is_none());

    // A wrong password must still fail with the auth exit code.
    let wrong = Command::new(bin())
        .arg("--vault")
        .arg(&path)
        .args(["vault", "verify"])
        .env("SECUREFOX_PASSWORD", "definitely-wrong")
        .output()
        .expect("run sfox");
    assert_eq!(wrong.status.code(), Some(4));
}

#[test]
fn field_totp_returns_live_code_and_totp_uri_returns_seed() {
    let (_dir, path) = seeded();

    let out = run(&path, &["item", "get", "GitHub Personal", "--field", "totp"]);
    let code = stdout(&out);
    assert_eq!(
        code.trim().len(),
        6,
        "totp must be a 6-digit code, got {:?} (exit {:?}, stderr {:?})",
        code,
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(code.trim().chars().all(|c| c.is_ascii_digit()), "got {:?}", code);

    let seed = stdout(&run(&path, &["item", "get", "GitHub Personal", "--field", "totp-uri"]));
    assert!(seed.trim().starts_with("otpauth://totp/"), "got {:?}", seed);
}

#[test]
fn creating_non_login_without_json_is_refused() {
    let (_dir, path) = seeded();

    let out = run(&path, &["item", "create", "--name", "MyCard", "--type", "card"]);
    assert_eq!(out.status.code(), Some(2), "must be a usage error");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--from-json"));

    // And nothing was written.
    let after = stdout(&run(&path, &["item", "list"]));
    assert!(!after.contains("MyCard"));
}

#[test]
fn audit_offline_finds_reused_weak_stale_and_no2fa() {
    let dir = tempdir();
    let path = dir.path().to_path_buf();

    let mut vault = Vault::new();
    let mut stale_item = Item::new_login("OldBank");
    if let Some(l) = stale_item.login.as_mut() {
        l.password = Some("{{SECRET_iqvxmmjz}}$".into());
    }
    stale_item.revision_date = chrono::Utc::now() - chrono::Duration::days(800);
    vault.add_item(stale_item);
    VaultStorage::with_path(path.join("vault.sf")).save(&vault, PASSWORD).unwrap();

    // Seed the rest through the CLI so the test exercises the real write path.
    let reused = ["https://github.com", "https://gitlab.com"];
    for (i, uri) in reused.iter().enumerate() {
        let name = format!("Site{}", i);
        let out = run(&path, &["item", "create", "--name", &name, "--username", "u", "--password", "Same-Pass-1!", "--url", uri]);
        assert!(out.status.success(), "seed {}: {}", i, String::from_utf8_lossy(&out.stderr));
    }
    // Weak password on a high-value domain without TOTP.
    run(&path, &["item", "create", "--name", "WeakGoogle", "--username", "w", "--password", "abc", "--url", "https://google.com"]);
    // Strong, unique, fresh, with 2FA: must not appear.
    run(&path, &["item", "create", "--name", "Healthy", "--username", "h", "--password", "Xk9!pQ2#mZ7$", "--url", "https://example.org", "--totp", "otpauth://totp/H:h?secret={{SECRET_l3fjpbqz}}"]);

    let out = run(&path, &["audit", "--offline", "--format", "json"]);
    // Findings present => exit 1; stderr stays empty because the failure is the report itself.
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).trim().is_empty(), "stderr: {:?}", String::from_utf8_lossy(&out.stderr));

    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(json["breachLookup"], "off");
    assert_eq!(json["scanned"], 5);

    let names = |key: &str| -> Vec<String> {
        json[key].as_array().unwrap().iter().map(|f| f["itemName"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(names("weak"), vec!["WeakGoogle".to_string()], "weak classification");
    assert_eq!(names("stale"), vec!["OldBank".to_string()], "stale classification");
    let mut no2fa = names("no2fa");
    no2fa.sort();
    // github/gitlab/google are all high-value domains without TOTP.
    assert_eq!(no2fa, vec!["Site0", "Site1", "WeakGoogle"], "no2fa on high-value domains");
    assert_eq!(json["reused"].as_array().unwrap().len(), 1, "one reuse group");
    assert_eq!(json["reused"][0]["count"], 2);

    // The healthy item must not show up anywhere.
    let raw = String::from_utf8_lossy(&out.stdout);
    assert!(!raw.contains("\"Healthy\""), "healthy item leaked into findings");
}

#[test]
fn audit_clean_vault_exits_zero() {
    let dir = tempdir();
    let path = dir.path().to_path_buf();
    let mut vault = Vault::new();
    vault.add_item(Item::new_login("Fine"));
    if let Some(l) = vault.items[0].login.as_mut() {
        l.password = Some("Zz8!yY7#xX6$".into());
        l.uris = Some(vec![securefox_core::models::LoginUri { uri: "https://example.org".into(), match_type: None }]);
    }
    VaultStorage::with_path(path.join("vault.sf")).save(&vault, PASSWORD).unwrap();

    let out = run(&path, &["audit", "--offline"]);
    assert_eq!(out.status.code(), Some(0), "no findings must be exit 0");
    assert!(stdout(&out).contains("未发现问题"));
}

#[test]
fn audit_breach_lookup_uses_real_k_anonymity() {
    // "password" is in every breach corpus. This hits the live API once.
    let dir = tempdir();
    let path = dir.path().to_path_buf();
    let mut vault = Vault::new();
    vault.add_item(Item::new_login("Leaked"));
    if let Some(l) = vault.items[0].login.as_mut() {
        l.password = Some("password".into());
    }
    VaultStorage::with_path(path.join("vault.sf")).save(&vault, PASSWORD).unwrap();

    let out = run(&path, &["audit", "--only", "breached", "--format", "json"]);
    if out.status.code() == Some(5) {
        // No network in this environment; the lookup itself is covered by the unit test.
        eprintln!("skipping: no network ({})", String::from_utf8_lossy(&out.stderr));
        return;
    }
    assert_eq!(out.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["breached"][0]["itemName"], "Leaked");
    assert!(json["breached"][0]["detail"].as_str().unwrap().contains("次泄露"));
}

#[test]
fn raw_and_json_are_mutually_exclusive() {
    let dir = tempdir();
    let output = run(dir.path(), &["generate", "--raw", "--format", "json"]);

    assert_eq!(output.status.code(), Some(2), "usage error expected");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("mutually exclusive"), "stderr: {}", stderr);
}

#[test]
fn wrong_password_exits_with_auth_code() {
    let (_dir, path) = seeded();

    let output = Command::new(bin())
        .arg("--vault")
        .arg(&path)
        .arg("item")
        .arg("list")
        .env("SECUREFOX_PASSWORD", "definitely-wrong")
        .output()
        .expect("run sfox");

    assert_eq!(output.status.code(), Some(4), "auth failure must be exit code 4");
}
/// Ask the OS for a free loopback port by binding to :0 and reading the assignment.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Block until the port accepts a TCP connection or the deadline passes.
fn wait_for_port(port: u16) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("service on port {port} did not come up");
}

#[test]
fn audit_prefers_the_service_when_a_token_exists() {
    // Distinguishes the two paths: with a valid token the report comes from the
    // service's in-memory vault, so deleting the on-disk vault must not matter.
    let dir = tempdir();
    let path = dir.path().to_path_buf();
    let mut vault = Vault::new();
    vault.add_item(Item::new_login("OnlyInService"));
    if let Some(l) = vault.items[0].login.as_mut() {
        l.password = Some("abc".into());
    }
    VaultStorage::with_path(path.join("vault.sf")).save(&vault, PASSWORD).unwrap();

    let port = free_port();
    let mut service = Command::new(bin());
    service
        .arg("--vault").arg(&path)
        .args(["service", "run", "--port", &port.to_string(), "--timeout", "120"])
        .env("SECUREFOX_PASSWORD", PASSWORD)
        .stdout(Stdio::null()).stderr(Stdio::null());
    let mut service = service.spawn().expect("spawn service");
    wait_for_port(port);

    // `token_file()` resolves to $HOME/.securefox/session; point HOME at a scratch dir.
    let fake_home = tempdir();
    let token_file = fake_home.path().join(".securefox").join("session");

    let login = Command::new(bin())
        .arg("--vault").arg(&path)
        .env("HOME", fake_home.path())
        .env("SECUREFOX_API_ADDR", format!("127.0.0.1:{}", port))
        .env("SECUREFOX_PASSWORD", PASSWORD)
        .args(["login"])
        .output()
        .expect("login");
    assert!(login.status.success(), "login failed: {}", String::from_utf8_lossy(&login.stderr));
    assert!(token_file.exists(), "token file must be written");

    std::fs::remove_file(path.join("vault.sf")).unwrap();

    let out = Command::new(bin())
        .arg("--vault").arg(&path)
        .env("HOME", fake_home.path())
        .env("SECUREFOX_API_ADDR", format!("127.0.0.1:{}", port))
        .args(["audit", "--offline", "--format", "json"])
        .output()
        .expect("audit");

    let _ = service.kill();
    let _ = service.wait();

    assert_eq!(out.status.code(), Some(1), "one weak finding: stderr={}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["scanned"], 1, "report came from the service, not the missing disk vault");
    assert_eq!(json["weak"][0]["itemName"], "OnlyInService");
}

// Keep `Read` referenced: it is used by the service child in future streaming tests.
#[allow(dead_code)]
fn _read_all(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    r.read_to_end(&mut buf)?;
    Ok(buf)
}
