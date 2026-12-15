//! End-to-end HTTP tests for the endpoints added in M1.
//!
//! These drive the real router through `tower::ServiceExt::oneshot`, so routing,
//! middleware, CORS and the auth extractors are all exercised together.

use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use securefox_core::models::{Folder, Item, Vault};
use securefox_core::storage::VaultStorage;
use tower::ServiceExt;

const PASSWORD: &str = "test-master-password";

fn seed_vault(dir: &Path) {
    let mut vault = Vault::new();
    vault.add_item(Item::new_login("GitHub"));
    vault.add_item(Item::new_login("Gitee"));
    vault.add_folder(Folder::new("Work"));

    VaultStorage::with_path(dir.join("vault.sf"))
        .save(&vault, PASSWORD)
        .expect("seed vault");
}

fn app(dir: &Path) -> axum::Router {
    securefox_api::create_app(dir.to_path_buf(), Duration::from_secs(300))
}

async fn body_json(response: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    serde_json::from_slice(&bytes).expect("json body")
}

async fn unlock(router: &axum::Router) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/unlock")
        .header("content-type", "application/json")
        .body(Body::from(format!("{{\"password\":\"{}\"}}", PASSWORD)))
        .unwrap();

    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "unlock should succeed");

    let json = body_json(response).await;
    json["token"].as_str().expect("token").to_string()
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

#[tokio::test]
async fn status_reports_unconfigured_then_locked() {
    let dir = tempfile::tempdir().unwrap();
    let router = app(dir.path());

    let request = Request::builder()
        .uri("/api/status")
        .body(Body::empty())
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let json = body_json(response).await;

    assert_eq!(json["status"], "unconfigured", "no vault yet");
    assert_eq!(json["vaultExists"], false);
    assert_eq!(json["sessionValid"], false);

    // After seeding, the same endpoint reports a locked vault.
    seed_vault(dir.path());
    let request = Request::builder()
        .uri("/api/status")
        .body(Body::empty())
        .unwrap();
    let json = body_json(router.clone().oneshot(request).await.unwrap()).await;
    assert_eq!(json["status"], "locked");
    assert_eq!(json["vaultExists"], true);
}

#[tokio::test]
async fn health_route_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let request = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();

    let response = app(dir.path()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn protected_routes_require_a_token() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());

    for uri in ["/api/items", "/api/folders"] {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{}", uri);
    }
}

#[tokio::test]
async fn items_can_be_filtered_by_search_and_domain() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    let all = body_json(
        router
            .clone()
            .oneshot(authed("GET", "/api/items", &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(all.as_array().unwrap().len(), 2);

    // Case-insensitive substring on the name.
    let filtered = body_json(
        router
            .clone()
            .oneshot(authed("GET", "/api/items?search=hub", &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(filtered.as_array().unwrap().len(), 1);

    // Type filter that matches nothing.
    let none = body_json(
        router
            .clone()
            .oneshot(authed("GET", "/api/items?item_type=card", &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(none.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn folders_crud_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    // Seeded vault already has one folder.
    let listed = body_json(
        router
            .clone()
            .oneshot(authed("GET", "/api/folders", &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    // Create.
    let created = body_json(
        router
            .clone()
            .oneshot(authed(
                "POST",
                "/api/folders",
                &token,
                Some(serde_json::json!({ "name": "Personal" })),
            ))
            .await
            .unwrap(),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["name"], "Personal");

    // Duplicate names are rejected.
    let duplicate = router
        .clone()
        .oneshot(authed(
            "POST",
            "/api/folders",
            &token,
            Some(serde_json::json!({ "name": "personal" })),
        ))
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);

    // Rename.
    let renamed = body_json(
        router
            .clone()
            .oneshot(authed(
                "PUT",
                &format!("/api/folders/{}", id),
                &token,
                Some(serde_json::json!({ "name": "Private" })),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(renamed["name"], "Private");

    // Delete.
    let deleted = router
        .clone()
        .oneshot(authed(
            "DELETE",
            &format!("/api/folders/{}", id),
            &token,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);

    let listed = body_json(
        router
            .clone()
            .oneshot(authed("GET", "/api/folders", &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn keychain_unlock_is_forbidden_until_enabled() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());

    // Enabled flag absent => 403, before any keychain access is attempted.
    let request = Request::builder()
        .method("POST")
        .uri("/api/unlock/keychain")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn sync_status_is_offline_and_side_effect_free() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());

    let json = body_json(
        router
            .clone()
            .oneshot(Request::builder().uri("/api/sync/status").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;

    assert_eq!(json["state"], "unconfigured");
    assert_eq!(json["configured"], false);
    assert_eq!(json["ahead"], 0);

    // Reading status must not `git init` the vault directory.
    assert!(!dir.path().join(".git").exists(), "status created a repository");
}

#[tokio::test]
async fn resolving_without_a_conflict_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    seed_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    let response = router
        .oneshot(authed(
            "POST",
            "/api/sync/resolve",
            &token,
            Some(serde_json::json!({ "choice": "ours" })),
        ))
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

// ---- audit (PLAN-002 T02) ----

fn seed_audit_vault(dir: &Path) {
    use securefox_core::models::{LoginData, LoginUri};
    let mk = |name: &str, user: &str, pass: &str, uri: &str| {
        let mut item = Item::new_login(name);
        item.login = Some(LoginData {
            username: Some(user.to_string()),
            password: Some(pass.to_string()),
            totp: None,
            uris: Some(vec![LoginUri { uri: uri.to_string(), match_type: None }]),
        });
        item
    };
    let mut vault = Vault::new();
    let reused = "{{SECRET_4vxfnqpm}}";
    vault.add_item(mk("GitHub", "alice", reused, "https://github.com"));
    vault.add_item(mk("GitLab", "alice", reused, "https://gitlab.com"));
    vault.add_item(mk("Weak", "bob", "abc", "https://example.org"));
    VaultStorage::with_path(dir.join("vault.sf"))
        .save(&vault, PASSWORD)
        .expect("seed audit vault");
}

#[tokio::test]
async fn audit_requires_an_unlocked_session() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let router = app(dir.path());

    let response = router
        .oneshot(Request::builder().uri("/api/audit?offline=1").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn audit_offline_reports_findings_without_the_network() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    let response = router
        .oneshot(authed("GET", "/api/audit?offline=1", &token, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;

    assert_eq!(json["scanned"], 3);
    assert_eq!(json["breachLookup"], "off");
    assert_eq!(json["breached"].as_array().unwrap().len(), 0);
    assert_eq!(json["reused"].as_array().unwrap().len(), 1);
    assert_eq!(json["reused"][0]["count"], 2);
    let weak_names: Vec<_> = json["weak"].as_array().unwrap().iter().map(|f| f["itemName"].as_str().unwrap()).collect();
    assert_eq!(weak_names, vec!["Weak"]);
    // github + gitlab are high-value domains without TOTP.
    assert_eq!(json["no2fa"].as_array().unwrap().len(), 2);
    assert_eq!(json["total"], 4);
    // Field names are camelCase for the extension.
    assert!(json["reused"][0]["members"][0].get("itemId").is_some());
}

#[tokio::test]
async fn audit_only_filter_narrows_the_report() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    let response = router
        .oneshot(authed("GET", "/api/audit?offline=1&only=weak", &token, None))
        .await
        .unwrap();
    let json = body_json(response).await;
    assert_eq!(json["weak"].as_array().unwrap().len(), 1);
    assert_eq!(json["reused"].as_array().unwrap().len(), 0);
    assert_eq!(json["no2fa"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn audit_rejects_an_unknown_check() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let router = app(dir.path());
    let token = unlock(&router).await;

    let response = router
        .oneshot(authed("GET", "/api/audit?offline=1&only=nonsense", &token, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
