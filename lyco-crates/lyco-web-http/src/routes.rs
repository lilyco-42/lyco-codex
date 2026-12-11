//! HTTP 处理器、鉴权与 CORS 中间件。

use std::convert::Infallible;
use std::sync::Arc;

use axum::Json;
use axum::extract::Path;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderValue;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::response::sse::Event;
use axum::response::sse::KeepAlive;
use axum::response::sse::Sse;
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::ReceiverStream;

use crate::WebHttpState;
use crate::error::ApiError;

/// 单轮输入上限，避免把超大 prompt 直接送进模型。
const MAX_INPUT_BYTES: usize = 32 * 1024;

#[derive(Debug, Deserialize)]
pub(crate) struct TurnRequest {
    input: String,
}

pub(crate) async fn healthz(State(state): State<Arc<WebHttpState>>) -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "sessions": state.session_count(),
    }))
}

pub(crate) async fn create_session(
    State(state): State<Arc<WebHttpState>>,
) -> Result<(StatusCode, Json<lyco_web::SessionSummary>), ApiError> {
    // `AgentSession::start` builds a blocking reqwest client, which must not run
    // on an async worker thread.
    let manager = state.manager.clone();
    let config = state.lyco.clone();
    let api_key = state.api_key.to_string();
    let (manager, id) = tokio::task::spawn_blocking(move || {
        let id = manager.create_session(config, api_key)?;
        Ok::<_, lyco_web::WebError>((manager, id))
    })
    .await
    .map_err(|_| ApiError::internal("会话创建线程异常退出"))??;
    let summary = manager.session_summary(id.as_str())?;
    Ok((StatusCode::CREATED, Json(summary)))
}

pub(crate) async fn list_sessions(
    State(state): State<Arc<WebHttpState>>,
) -> Json<Vec<lyco_web::SessionSummary>> {
    Json(state.manager.list_sessions())
}

pub(crate) async fn show_session(
    State(state): State<Arc<WebHttpState>>,
    Path(id): Path<String>,
) -> Result<Json<lyco_web::SessionSummary>, ApiError> {
    Ok(Json(state.manager.session_summary(&id)?))
}

pub(crate) async fn delete_session(
    State(state): State<Arc<WebHttpState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let manager = state.manager.clone();
    tokio::task::spawn_blocking(move || manager.close_session(&id))
        .await
        .map_err(|_| ApiError::internal("会话关闭线程异常退出"))??;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn run_turn(
    State(state): State<Arc<WebHttpState>>,
    Path(id): Path<String>,
    Json(payload): Json<TurnRequest>,
) -> Result<Json<lyco_web::TurnOutcome>, ApiError> {
    validate_input(&payload.input)?;
    let manager = state.manager.clone();
    let outcome = tokio::task::spawn_blocking(move || manager.send_turn(&id, &payload.input))
        .await
        .map_err(|_| ApiError::internal("会话执行线程异常退出"))??;
    Ok(Json(outcome))
}

/// 边执行边推送 SSE。事件顺序与工具调用一致，末尾总是 `done` 或 `error`。
pub(crate) async fn stream_turn(
    State(state): State<Arc<WebHttpState>>,
    Path(id): Path<String>,
    Json(payload): Json<TurnRequest>,
) -> Result<Response, ApiError> {
    validate_input(&payload.input)?;
    // 未知会话在建立流之前返回 404，避免浏览器收到一个空的 200 流。
    state.manager.session_summary(&id)?;

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let manager = state.manager.clone();
    let input = payload.input;

    tokio::task::spawn_blocking(move || {
        let result = manager.stream_turn(&id, &input, &mut |event| {
            let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
            let _ = tx.blocking_send(Ok(Event::default().event(event.name()).data(data)));
        });

        let terminal = match result {
            Ok(outcome) => Event::default()
                .event("done")
                .data(json!({ "type": "done", "turn_count": outcome.turn_count }).to_string()),
            Err(err) => Event::default()
                .event("error")
                .data(json!({ "type": "error", "message": err.to_string() }).to_string()),
        };
        let _ = tx.blocking_send(Ok(terminal));
    });

    let stream = ReceiverStream::new(rx);
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

fn validate_input(input: &str) -> Result<(), ApiError> {
    if input.trim().is_empty() {
        return Err(ApiError::bad_request("input 不能为空"));
    }
    if input.len() > MAX_INPUT_BYTES {
        return Err(ApiError::bad_request(format!(
            "input 超过 {MAX_INPUT_BYTES} 字节上限"
        )));
    }
    Ok(())
}

/// Bearer token 鉴权。比较过程与长度无关，避免时序侧信道。
pub(crate) async fn require_auth(
    State(state): State<Arc<WebHttpState>>,
    request: Request,
    next: Next,
) -> Response {
    let provided = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());

    match provided {
        Some(token) if constant_time_eq(token.as_bytes(), state.token.as_bytes()) => {
            next.run(request).await
        }
        _ => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({
                "error": { "status": 401, "message": "缺少或无效的网关 token" }
            })),
        )
            .into_response(),
    }
}

/// 可选 CORS：仅当 `allowed_origin` 与请求 Origin 完全一致时才放行。
pub(crate) async fn cors(
    State(state): State<Arc<WebHttpState>>,
    request: Request,
    next: Next,
) -> Response {
    let allowed_origin = state.allowed_origin.as_deref();
    let request_origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok());
    let origin = match (allowed_origin, request_origin) {
        (Some(allowed), Some(requested)) if allowed == requested => Some(requested.to_string()),
        _ => None,
    };
    let preflight = request.method() == Method::OPTIONS;

    let mut response = if preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(request).await
    };

    if let Some(origin) = origin
        && let Ok(value) = HeaderValue::from_str(&origin)
    {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
        if preflight {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("authorization, content-type"),
            );
            headers.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
        }
    }

    response
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut diff = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        diff |= usize::from(
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
        );
    }
    diff == 0
}
