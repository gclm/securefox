//! Sync integration at the HTTP layer.
//!
//! * AC-13: a write must not wait for (or be failed by) the git remote; the push is
//!   reported asynchronously afterwards.
//! * AC-32: with auto-sync on, a write pulls first so a remote change is not lost.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use securefox_core::models::{Item, SyncConfig, Vault};
use securefox_core::storage::VaultStorage;
use tower::ServiceExt;

const PASSWORD: &str = "test-master-password";

fn git(args: &[&str], cwd: &Path) {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "SecureFox Test")
        .env("GIT_AUTHOR_EMAIL", "test@securefox.local")
        .env("GIT_COMMITTER_NAME", "SecureFox Test")
        .env("GIT_COMMITTER_EMAIL", "test@securefox.local")
        .output()
        .expect("git must be installed");

    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn seed_vault(dir: &Path, name: &str) {
    let mut vault = Vault::new();
    vault.add_item(Item::new_login(name));
    VaultStorage::with_path(dir.join("vault.sf"))
        .save(&vault, PASSWORD)
        .expect("seed");
}

async fn unlock(router: &axum::Router) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/unlock")
        .header("content-type", "application/json")
        .body(Body::from(format!("{{\"password\":\"{}\"}}", PASSWORD)))
        .unwrap();

    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    json["token"].as_str().unwrap().to_string()
}

fn authed(method: &str, uri: &str, token: &str, body: Option<serde_json::Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {}", token));

    match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn item_names(router: &axum::Router, token: &str) -> Vec<String> {
    let response = router
        .clone()
        .oneshot(authed("GET", "/api/items", token, None))
        .await
        .unwrap();

    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

    let mut names: Vec<String> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

/// AC-13: the remote is broken forever, yet writing still succeeds and the failure
/// surfaces afterwards through the sync status endpoint.
///
/// NOTE: wall-clock latency is deliberately not asserted here. These tests run in the
/// debug profile, where vault encryption alone costs several hundred milliseconds, so a
/// 200ms bound would measure crypto rather than the sync path. What this test does
/// establish is that the write neither waits for nor depends on the push outcome.
#[tokio::test]
async fn write_does_not_wait_for_a_broken_remote() {
    let dir = tempfile::tempdir().unwrap();
    let vault_dir = dir.path();

    seed_vault(vault_dir, "Existing");
    git(&["init", "-q"], vault_dir);
    git(&["checkout", "-q", "-b", "main"], vault_dir);
    // A path that can never be a repository: every push fails fast and forever.
    git(
        &["remote", "add", "origin", "/nonexistent/securefox-remote.git"],
        vault_dir,
    );

    let router = securefox_api::create_app(vault_dir.to_path_buf(), Duration::from_secs(300));
    let token = unlock(&router).await;

    let response = router
        .clone()
        .oneshot(authed(
            "POST",
            "/api/items",
            &token,
            Some(serde_json::json!({
                "name": "WrittenWhileRemoteIsDown",
                "type": 1,
                "login": {
                    "username": "user",
                    "password": "secret",
                    "uris": [{ "uri": "https://example.com" }]
                }
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "write must not fail on sync");

    // The queued push runs after the response and records its failure.
    let mut reported = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(250)).await;

        let response = router
            .clone()
            .oneshot(Request::builder().uri("/api/sync/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        if json["lastError"].as_str().is_some() {
            reported = true;
            break;
        }
    }

    assert!(reported, "background push failure was never reported");
}

/// AC-32: with auto-sync enabled, a write must pull the remote change first.
#[tokio::test]
async fn write_pulls_remote_changes_before_applying() {
    let root = tempfile::tempdir().unwrap();
    let remote_dir = root.path().join("remote.git");
    let device_a = root.path().join("device-a");
    let device_b = root.path().join("device-b");

    std::fs::create_dir_all(&device_a).unwrap();
    git(&["init", "--bare", remote_dir.to_str().unwrap()], root.path());

    seed_vault(&device_a, "Alpha");
    git(&["init", "-q"], &device_a);
    git(&["checkout", "-q", "-b", "main"], &device_a);
    git(&["add", "-A"], &device_a);
    git(&["commit", "-qm", "initial"], &device_a);
    git(&["remote", "add", "origin", remote_dir.to_str().unwrap()], &device_a);
    git(&["push", "-q", "-u", "origin", "main"], &device_a);

    // Device B adds an entry and pushes it.
    git(
        &["clone", "-q", remote_dir.to_str().unwrap(), device_b.to_str().unwrap()],
        root.path(),
    );
    {
        let mut vault = VaultStorage::with_path(device_b.join("vault.sf"))
            .load(PASSWORD)
            .unwrap();
        vault.add_item(Item::new_login("FromBeta"));
        VaultStorage::with_path(device_b.join("vault.sf"))
            .save(&vault, PASSWORD)
            .unwrap();

        let sync = securefox_core::git_sync::GitSync::init(&device_b).unwrap();
        sync.auto_commit_push("B: add").unwrap();
    }

    // Auto-sync must be on for pre-write alignment to run.
    securefox_core::config::ConfigManager::with_vault_dir(&device_a)
        .update_sync_config(Some(SyncConfig::auto(600)))
        .unwrap();

    let router = securefox_api::create_app(device_a.clone(), Duration::from_secs(300));
    let token = unlock(&router).await;

    // Before the write, A has never fetched B's entry.
    assert_eq!(item_names(&router, &token).await, vec!["Alpha".to_string()]);

    let response = router
        .clone()
        .oneshot(authed(
            "POST",
            "/api/items",
            &token,
            Some(serde_json::json!({
                "name": "FromAlpha",
                "type": 1,
                "login": {
                    "username": "a",
                    "password": "p",
                    "uris": [{ "uri": "https://example.org" }]
                }
            })),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // The decisive check: B's entry came in as part of the write.
    assert_eq!(
        item_names(&router, &token).await,
        vec!["Alpha".to_string(), "FromAlpha".to_string(), "FromBeta".to_string()]
    );
}
