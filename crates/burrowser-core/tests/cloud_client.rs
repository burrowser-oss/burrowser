// The cloud client against a local server that answers like Burrowser's API and its storage.
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path as P, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use burrowser_core::engine::cloud::{content_version, CloudClient, CloudCopy, SyncProblem, SyncRemote};
use burrowser_core::engine::devices::LibraryAccount;
use serde_json::{json, Value};

#[derive(Default)]
struct Server {
    base: Mutex<String>,
    file: Mutex<Option<Vec<u8>>>,
    registered: Mutex<Option<(String, String)>>,
    /// Another computer's upload that lands right after ours.
    overtaken_by: Mutex<Option<Vec<u8>>>,
    refuse: Mutex<Option<(u16, &'static str)>>,
    storage_auth: Mutex<Option<String>>,
}

type S = State<Arc<Server>>;

fn fail(status: u16, code: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), Json(json!({ "error": { "code": code, "message": format!("server says {code}") } }))).into_response()
}

fn refused(s: &Server, h: &HeaderMap) -> Option<Response> {
    if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer key-1") {
        return Some(fail(401, "invalid_key"));
    }
    s.refuse.lock().unwrap().map(|(st, c)| fail(st, c))
}

/// The storage writes its ETags in upper case, in quotes.
fn etag(d: &[u8]) -> String {
    content_version(d).to_uppercase()
}

async fn serve() -> (Arc<Server>, CloudClient) {
    let s = Arc::new(Server::default());
    let app = Router::new()
        .route("/api/v1/account", get(|State(s): S, h: HeaderMap| async move {
            refused(&s, &h).unwrap_or_else(|| Json(json!({ "user": { "id": "u1", "email": "a@example.com" }, "plan": { "name": "Pro", "maxConcurrentBrowsers": 20 } })).into_response())
        }))
        .route("/api/v1/identities", get(|State(s): S, h: HeaderMap| async move {
            if let Some(r) = refused(&s, &h) { return r; }
            let file = s.file.lock().unwrap().clone();
            let list: Vec<Value> = s.registered.lock().unwrap().iter().map(|(id, name)| json!({
                "id": "row1", "clientId": id, "name": name, "createdAt": 1, "updatedAt": 1,
                "archive": file.as_ref().map(|f| json!({ "version": etag(f), "size": f.len(), "uploadedAt": "2026-12-28T10:00:00.000Z" })),
            })).collect();
            Json(json!({ "identities": list, "limit": 100, "storage": true })).into_response()
        }))
        .route("/api/v1/identities/{id}", put(|State(s): S, P(id): P<String>, h: HeaderMap, Json(b): Json<Value>| async move {
            if let Some(r) = refused(&s, &h) { return r; }
            *s.registered.lock().unwrap() = Some((id, b["name"].as_str().unwrap().into()));
            Json(json!({ "identity": {} })).into_response()
        }).delete(|State(s): S, h: HeaderMap| async move {
            if let Some(r) = refused(&s, &h) { return r; }
            match s.registered.lock().unwrap().take() { Some(_) => StatusCode::NO_CONTENT.into_response(), None => fail(404, "no_identity") }
        }))
        .route("/api/v1/identities/{id}/archive", post(|State(s): S, h: HeaderMap| async move {
            if let Some(r) = refused(&s, &h) { return r; }
            Json(json!({ "uploadUrl": format!("{}/store", s.base.lock().unwrap()), "expiresIn": 900 })).into_response()
        }).get(|State(s): S, h: HeaderMap| async move {
            if let Some(r) = refused(&s, &h) { return r; }
            if s.registered.lock().unwrap().is_none() { return fail(404, "no_identity"); }
            match s.file.lock().unwrap().as_ref() {
                None => fail(404, "no_archive"),
                Some(f) => Json(json!({ "downloadUrl": format!("{}/store", s.base.lock().unwrap()), "expiresIn": 900, "version": etag(f), "size": f.len(), "uploadedAt": "2026-12-28T10:00:00.000Z" })).into_response(),
            }
        }))
        .route("/store", put(|State(s): S, h: HeaderMap, b: Bytes| async move {
            *s.storage_auth.lock().unwrap() = h.get("authorization").map(|v| v.to_str().unwrap().into());
            let tag = etag(&b);
            *s.file.lock().unwrap() = Some(s.overtaken_by.lock().unwrap().take().unwrap_or_else(|| b.to_vec()));
            [("etag", format!("\"{tag}\""))].into_response()
        }).get(|State(s): S| async move {
            let f = s.file.lock().unwrap().clone().unwrap();
            ([("etag", format!("W/\"{}\"", etag(&f)))], f).into_response()
        }))
        .with_state(s.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    *s.base.lock().unwrap() = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (s, client(&base, "key-1"))
}

fn client(server: &str, key: &'static str) -> CloudClient {
    let server = server.to_string();
    CloudClient::new(Arc::new(move || Some(LibraryAccount { server: server.clone(), key: key.into() })))
}

#[tokio::test]
async fn a_file_goes_up_and_comes_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, c) = serve().await;
    assert_eq!(c.account().await.unwrap(), "u1");
    assert_eq!(c.copy("p1").await.unwrap(), CloudCopy::Gone);
    c.register("p1", "Shop").await.unwrap();
    assert_eq!(c.copy("p1").await.unwrap(), CloudCopy::Empty);
    let up = tmp.path().join("up");
    std::fs::write(&up, b"profile").unwrap();
    // One spelling of the version everywhere, whatever the storage or a proxy in between writes.
    let v = content_version(b"profile");
    assert_eq!(c.upload("p1", &up).await.unwrap(), v);
    assert_eq!(c.copy("p1").await.unwrap(), CloudCopy::Version(v.clone()));
    assert_eq!(*s.storage_auth.lock().unwrap(), None, "the account key never goes to the storage");
    let down = tmp.path().join("down");
    assert_eq!(c.download("p1", &down).await.unwrap(), v);
    assert_eq!(std::fs::read(&down).unwrap(), b"profile");
    let l = c.list().await.unwrap();
    assert_eq!((l[0].sync_id.as_str(), l[0].name.as_str(), l[0].size), ("p1", "Shop", Some(7)));
    c.remove("p1").await.unwrap();
    c.remove("p1").await.unwrap();
}

/// Reporting it as done would make this computer take the other's copy for its own.
#[tokio::test]
async fn an_upload_overtaken_by_another_computer_is_not_reported_as_done() {
    let tmp = tempfile::tempdir().unwrap();
    let (s, c) = serve().await;
    c.register("p1", "Shop").await.unwrap();
    *s.overtaken_by.lock().unwrap() = Some(b"theirs".to_vec());
    let up = tmp.path().join("up");
    std::fs::write(&up, b"mine").unwrap();
    assert!(matches!(c.upload("p1", &up).await, Err(SyncProblem::Other { .. })));
}

#[tokio::test]
async fn refusals_say_what_to_do_about_them() {
    let (s, c) = serve().await;
    for (refusal, want) in [
        ((403, "plan_required"), SyncProblem::PlanRequired),
        ((403, "identity_limit"), SyncProblem::LimitReached),
        ((401, "invalid_key"), SyncProblem::SignedOut),
        ((503, "storage_unavailable"), SyncProblem::other("server says storage_unavailable")),
    ] {
        *s.refuse.lock().unwrap() = Some(refusal);
        assert_eq!(c.register("p1", "Shop").await, Err(want));
    }
    let base = s.base.lock().unwrap().clone();
    assert_eq!(client(&base, "wrong").account().await, Err(SyncProblem::SignedOut));
    assert_eq!(client("http://127.0.0.1:1", "key-1").account().await, Err(SyncProblem::Offline));
    assert_eq!(CloudClient::new(Arc::new(|| None)).account().await, Err(SyncProblem::SignedOut));
    // The key goes only to HTTPS or to this computer.
    assert!(matches!(client("http://example.com", "key-1").account().await, Err(SyncProblem::Other { .. })));
}
