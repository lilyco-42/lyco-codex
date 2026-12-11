//! HTTP 层隔离与安全测试：鉴权、会话隔离、容量、输入校验、CORS。

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Method;
use axum::http::Request;
use axum::http::StatusCode;
use axum::http::header;
use http_body_util::BodyExt;
use lyco_config::LycoConfig;
use lyco_web_http::WebHttpConfig;
use lyco_web_http::WebHttpState;
use serde_json::Value;
use serde_json::json;
use tower::ServiceExt;

const TOKEN: &str = "gateway-token";

fn state(root: &std::path::Path, max_sessions: usize) -> Arc<WebHttpState> {
    state_with_origin(root, max_sessions, None)
}

fn state_with_origin(
    root: &std::path::Path,
    max_sessions: usize,
    allowed_origin: Option<&str>,
) -> Arc<WebHttpState> {
    Arc::new(
        WebHttpState::new(WebHttpConfig {
            sessions_root: root.join("sessions"),
            token: TOKEN.to_string(),
            api_key: "relay-key".to_string(),
            lyco: LycoConfig::load_default().expect("config"),
            ttl: Duration::from_secs(600),
            max_sessions,
            allowed_origin: allowed_origin.map(str::to_string),
        })
        .expect("state"),
    )
}

fn request(method: Method, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

async fn send(
    state: &Arc<WebHttpState>,
    request: Request<Body>,
) -> (StatusCode, Option<String>, Value) {
    let response = state.router().oneshot(request).await.expect("response");
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, content_type, body)
}

async fn create(state: &Arc<WebHttpState>) -> Value {
    let (status, _, body) = send(
        state,
        request(Method::POST, "/v1/sessions", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create failed: {body}");
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn healthz_is_public_and_sessions_require_a_valid_token() {
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), 4);

    let (status, _, body) = send(&state, request(Method::GET, "/healthz", None, None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["sessions"], 0);

    for token in [None, Some("wrong-token")] {
        let (status, _, body) =
            send(&state, request(Method::POST, "/v1/sessions", token, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"]["status"], 401);
    }

    let (status, _, _) = send(&state, request(Method::GET, "/v1/sessions", None, None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_keep_separate_workspaces_and_deletion_scope() {
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), 4);

    let first = create(&state).await;
    let second = create(&state).await;
    let first_id = first["id"].as_str().unwrap().to_string();
    let second_id = second["id"].as_str().unwrap().to_string();

    assert_ne!(first_id, second_id);
    assert_eq!(first_id.len(), 32);
    assert!(first_id.chars().all(|ch| ch.is_ascii_hexdigit()));

    let root = state.manager().root();
    let first_workspace = root.join(&first_id).join("workspace");
    let second_workspace = root.join(&second_id).join("workspace");
    assert!(first_workspace.is_dir());
    assert!(second_workspace.is_dir());

    let (status, _, body) = send(
        &state,
        request(Method::GET, "/v1/sessions", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 2);

    let (status, _, _) = send(
        &state,
        request(
            Method::DELETE,
            &format!("/v1/sessions/{first_id}"),
            Some(TOKEN),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!first_workspace.exists(), "closed workspace is removed");
    assert!(second_workspace.exists(), "other workspace is untouched");

    let (status, _, _) = send(
        &state,
        request(
            Method::GET,
            &format!("/v1/sessions/{first_id}"),
            Some(TOKEN),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, body) = send(
        &state,
        request(
            Method::GET,
            &format!("/v1/sessions/{second_id}"),
            Some(TOKEN),
            None,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], second_id);

    let (status, _, _) = send(
        &state,
        request(Method::DELETE, "/v1/sessions/deadbeef", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, body) = send(
        &state,
        request(Method::GET, "/v1/sessions", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn capacity_and_input_limits_are_enforced_before_execution() {
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), 1);

    let session = create(&state).await;
    let id = session["id"].as_str().unwrap();

    let (status, _, body) = send(
        &state,
        request(Method::POST, "/v1/sessions", Some(TOKEN), None),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["status"], 429);

    let empty = json!({ "input": "   " });
    let (status, _, _) = send(
        &state,
        request(
            Method::POST,
            &format!("/v1/sessions/{id}/turns"),
            Some(TOKEN),
            Some(empty),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let oversized = json!({ "input": "x".repeat(32 * 1024 + 1) });
    let (status, _, _) = send(
        &state,
        request(
            Method::POST,
            &format!("/v1/sessions/{id}/turns"),
            Some(TOKEN),
            Some(oversized),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _, _) = send(
        &state,
        request(
            Method::POST,
            "/v1/sessions/unknown/turns",
            Some(TOKEN),
            Some(json!({ "input": "hello" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, content_type, body) = send(
        &state,
        request(
            Method::POST,
            "/v1/sessions/unknown/turns/stream",
            Some(TOKEN),
            Some(json!({ "input": "hello" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(content_type.as_deref(), Some("application/json"));
    assert_eq!(body["error"]["status"], 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_creation_keeps_each_session_distinct() {
    let temp = tempfile::tempdir().unwrap();
    let state = state(temp.path(), 4);

    let (first, second, third, fourth) = tokio::join!(
        create(&state),
        create(&state),
        create(&state),
        create(&state)
    );

    let mut ids: Vec<String> = [first, second, third, fourth]
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 4, "concurrent creates must not share IDs");
    assert_eq!(state.session_count(), 4);

    for id in &ids {
        assert!(
            state.manager().root().join(id).join("workspace").is_dir(),
            "every concurrent session owns its workspace"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cors_only_allows_the_configured_origin() {
    let temp = tempfile::tempdir().unwrap();
    let state = state_with_origin(temp.path(), 4, Some("https://app.example"));

    let allowed = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/sessions")
        .header(header::ORIGIN, "https://app.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .unwrap();
    let response = state.router().oneshot(allowed).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "https://app.example"
    );

    let denied = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/sessions")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .unwrap();
    let response = state.router().oneshot(denied).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
}
