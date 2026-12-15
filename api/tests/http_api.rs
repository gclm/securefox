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
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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

// ---- streaming audit + WebSocket ticket (PLAN-003) ----

/// Bind the router on a random loopback port and return (addr, handle).
async fn serve(dir: &Path) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let router = app(dir);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (addr, handle)
}

/// Minimal HTTP/1.1 request over a raw TCP stream, so tests need no HTTP client crate.
/// Returns `(status, json body)`; a non-JSON body yields `Value::Null`.
async fn http(addr: std::net::SocketAddr, method: &str, path: &str, token: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(), body
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let status = StatusCode::from_u16(text.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap()).unwrap();
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(serde_json::Value::Null))
}

async fn unlock_over_http(addr: std::net::SocketAddr) -> String {
    let (_, body) = http(addr, "POST", "/api/unlock", "", &format!("{{\"password\":\"{}\"}}", PASSWORD)).await;
    body["token"].as_str().expect("token").to_string()
}

#[tokio::test]
async fn ws_without_or_bad_ticket_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let (addr, handle) = serve(dir.path()).await;

    for query in ["", "?ticket=not-a-real-ticket"] {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request = format!("GET /ws{query} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 256];
        let n = tokio::time::timeout(std::time::Duration::from_secs(3), stream.read(&mut buf)).await.unwrap_or(Ok(0)).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]);
        assert!(head.starts_with("HTTP/1.1 401"), "expected 401 for {query:?}, got: {}", head.lines().next().unwrap_or(""));
    }
    handle.abort();
}

#[tokio::test]
async fn post_audit_returns_offline_report_and_a_ticket() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let (addr, handle) = serve(dir.path()).await;
    let token = unlock_over_http(addr).await;

    let (status, body) = http(addr, "POST", "/api/audit", &token, "").await;
    assert_eq!(status, StatusCode::OK);
    let task_id = body["taskId"].as_str().expect("taskId").to_string();
    let ticket = body["wsTicket"].as_str().expect("wsTicket").to_string();
    assert!(!task_id.is_empty() && !ticket.is_empty());
    // The offline half is already complete in the response.
    assert_eq!(body["offline"]["scanned"], 3);
    assert_eq!(body["offline"]["reused"].as_array().unwrap().len(), 1);
    assert_eq!(body["offline"]["weak"].as_array().unwrap().len(), 1);
    handle.abort();
}

#[tokio::test]
async fn ws_streams_audit_events_and_ticket_is_single_use() {
    let dir = tempfile::tempdir().unwrap();
    seed_audit_vault(dir.path());
    let (addr, handle) = serve(dir.path()).await;
    let token = unlock_over_http(addr).await;

    let (_, body) = http(addr, "POST", "/api/audit?only=breached", &token, "").await;
    let ticket = body["wsTicket"].as_str().unwrap().to_string();

    let url = format!("ws://{addr}/ws?ticket={ticket}");
    let (ws, _) = tokio_tungstenite::connect_async(&url).await.expect("upgrade should succeed");
    let (mut sink, mut stream) = ws.split();
    sink.send(tokio_tungstenite::tungstenite::Message::Text("{}".into())).await.unwrap();

    // Expect audit.started, then a terminal event (done, or error if HIBP is unreachable).
    let mut saw_started = false;
    let mut saw_terminal = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, stream.next()).await {
        if let tokio_tungstenite::tungstenite::Message::Text(text) = msg {
            let v: serde_json::Value = serde_json::from_str(&text).unwrap();
            match v["type"].as_str().unwrap_or("") {
                "audit.started" => saw_started = true,
                "audit.done" | "audit.error" => { saw_terminal = true; break; }
                _ => {}
            }
        }
    }
    assert!(saw_started, "audit.started must be the first event");
    assert!(saw_terminal, "stream must end with done or error");

    // The same ticket must not open a second socket.
    let again = tokio_tungstenite::connect_async(&url).await;
    assert!(again.is_err(), "ticket must be single-use");
    handle.abort();
}
