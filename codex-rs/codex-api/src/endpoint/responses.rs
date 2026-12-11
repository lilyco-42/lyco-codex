use crate::auth::SharedAuthProvider;
use crate::common::ResponseStream;
use crate::common::ResponsesApiRequest;
use crate::common::with_tool_results;
use crate::endpoint::session::EndpointSession;
use crate::error::ApiError;
use crate::provider::Provider;
use crate::requests::Compression;
use crate::requests::headers::build_session_headers;
use crate::requests::headers::insert_header;
use crate::requests::headers::subagent_header;
use crate::sse::spawn_response_stream;
use crate::telemetry::SseTelemetry;
use codex_client::ByteStream;
use codex_client::EncodedJsonBody;
use codex_client::HttpTransport;
use codex_client::RequestCompression;
use codex_client::RequestTelemetry;
use codex_client::TransportError;
use codex_protocol::models::ToolResultBody;
use codex_protocol::protocol::SessionSource;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use http::StatusCode;
use serde_json::Value;
use std::sync::Arc;
use std::sync::OnceLock;
use tracing::instrument;

pub struct ResponsesClient<T: HttpTransport> {
    session: EndpointSession<T>,
    sse_telemetry: Option<Arc<dyn SseTelemetry>>,
}

#[derive(Default)]
pub struct ResponsesOptions {
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
    pub session_source: Option<SessionSource>,
    pub extra_headers: HeaderMap,
    pub compression: Compression,
    pub tool_results: Vec<(usize, usize, Arc<ToolResultBody>)>,
    pub turn_state: Option<Arc<OnceLock<String>>>,
}

impl<T: HttpTransport> ResponsesClient<T> {
    pub fn new(transport: T, provider: Provider, auth: SharedAuthProvider) -> Self {
        Self {
            session: EndpointSession::new(transport, provider, auth),
            sse_telemetry: None,
        }
    }

    pub fn with_telemetry(
        self,
        request: Option<Arc<dyn RequestTelemetry>>,
        sse: Option<Arc<dyn SseTelemetry>>,
    ) -> Self {
        Self {
            session: self.session.with_request_telemetry(request),
            sse_telemetry: sse,
        }
    }

    pub async fn stream_request(
        &self,
        request: ResponsesApiRequest,
        options: ResponsesOptions,
    ) -> Result<ResponseStream, ApiError> {
        self.stream_request_with_observer(request, options, |_| {})
            .await
    }

    /// Observes the encoded request before private connector results are attached.
    #[instrument(
        name = "responses.stream_request",
        level = "info",
        skip_all,
        fields(
            transport = "responses_http",
            http.method = "POST",
            api.path = "/responses"
        )
    )]
    pub async fn stream_request_with_observer(
        &self,
        request: ResponsesApiRequest,
        options: ResponsesOptions,
        on_encoded: impl FnOnce(&bytes::Bytes),
    ) -> Result<ResponseStream, ApiError> {
        let ResponsesOptions {
            session_id,
            thread_id,
            session_source,
            extra_headers,
            compression,
            tool_results,
            turn_state,
        } = options;
        let body = EncodedJsonBody::encode(&request)
            .map_err(|e| ApiError::Stream(format!("failed to encode responses request: {e}")))?;

        on_encoded(body.shared_bytes());
        let mut headers = extra_headers;
        if let Some(ref thread_id) = thread_id {
            insert_header(&mut headers, "x-client-request-id", thread_id);
        }
        headers.extend(build_session_headers(session_id, thread_id));
        if let Some(subagent) = subagent_header(&session_source) {
            insert_header(&mut headers, "x-openai-subagent", &subagent);
        }

        let primary = self
            .send_body_once(body, &headers, compression, &turn_state, &tool_results)
            .await;
        match primary {
            Ok(stream) => Ok(stream),
            Err(err)
                if self.session.provider().name == "Lyco Relay"
                    && is_model_unavailable_error(&err) =>
            {
                let fallbacks = failover_models(&request.model);
                if fallbacks.is_empty() {
                    return Err(err);
                }
                tracing::warn!(
                    from = %request.model,
                    error = %err,
                    "configured model unavailable; trying auto failover models"
                );
                let mut last_error = err;
                for model in fallbacks {
                    let mut alt_json = serde_json::to_value(&request)
                        .map_err(|e| ApiError::Stream(format!("failover encode failed: {e}")))?;
                    if let Some(obj) = alt_json.as_object_mut() {
                        obj.insert("model".to_string(), Value::String(model.clone()));
                    }
                    sanitize_for_model_switch(&mut alt_json);
                    let alt_body = EncodedJsonBody::encode(&alt_json)
                        .map_err(|e| ApiError::Stream(format!("failover encode failed: {e}")))?;
                    match self
                        .send_body_once(alt_body, &headers, compression, &turn_state, &tool_results)
                        .await
                    {
                        Ok(stream) => {
                            tracing::info!(
                                from = %request.model,
                                to = %model,
                                "model failover succeeded"
                            );
                            return Ok(stream);
                        }
                        Err(next) if is_model_unavailable_error(&next) => last_error = next,
                        Err(next) => return Err(next),
                    }
                }
                Err(last_error)
            }
            Err(err) => Err(err),
        }
    }

    async fn send_body_once(
        &self,
        body: EncodedJsonBody,
        headers: &HeaderMap,
        compression: Compression,
        turn_state: &Option<Arc<OnceLock<String>>>,
        tool_results: &[(usize, usize, Arc<ToolResultBody>)],
    ) -> Result<ResponseStream, ApiError> {
        if !tool_results.is_empty()
            && let Ok(json) = std::str::from_utf8(body.as_bytes())
            && let Some(json) = with_tool_results(json, tool_results)
        {
            let stream = self
                .stream_encoded(
                    body.with_private_json(json),
                    headers.clone(),
                    compression,
                    turn_state.clone(),
                )
                .await;
            // A redirect that preserves the request body must start over without private results.
            if !matches!(
                stream,
                Err(ApiError::Transport(TransportError::Http {
                    status: StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT,
                    headers: Some(ref headers),
                    ..
                })) if headers.get(http::header::LOCATION).is_some_and(|location| !location.is_empty())
            ) {
                return stream;
            }
        }
        self.stream_encoded(body, headers.clone(), compression, turn_state.clone())
            .await
    }

    /// Stream a Responses request through a provider that only exposes
    /// OpenAI Chat Completions (`/v1/chat/completions`).
    ///
    /// The request is converted with the relay's `CodexChatBridge`, the chat
    /// SSE chunks are converted back into Responses events by `CodexChatStream`,
    /// and the existing Responses SSE parser turns those into `ResponseEvent`s.
    pub async fn stream_request_chat(
        &self,
        request: ResponsesApiRequest,
        options: ResponsesOptions,
    ) -> Result<ResponseStream, ApiError> {
        let ResponsesOptions {
            session_id,
            thread_id,
            session_source,
            extra_headers,
            ..
        } = options;

        let mut headers = extra_headers;
        if let Some(ref thread_id) = thread_id {
            insert_header(&mut headers, "x-client-request-id", thread_id);
        }
        headers.extend(build_session_headers(session_id, thread_id));
        if let Some(subagent) = subagent_header(&session_source) {
            insert_header(&mut headers, "x-openai-subagent", &subagent);
        }

        let request_value = serde_json::to_value(&request)
            .map_err(|e| ApiError::Stream(format!("failed to encode chat request: {e}")))?;
        let upstream_model = request.model.clone();
        let (chat_body, bridge) =
            relay_protocol::CodexChatBridge::prepare(&request_value, &upstream_model)
                .map_err(|e| ApiError::Stream(format!("chat bridge prepare failed: {e}")))?;
        let encoded = EncodedJsonBody::encode(&chat_body)
            .map_err(|e| ApiError::Stream(format!("failed to encode chat body: {e}")))?;

        let stream_response = self
            .session
            .stream_encoded_json_with(
                Method::POST,
                "chat/completions",
                headers,
                Some(encoded),
                |req| {
                    req.headers.insert(
                        http::header::ACCEPT,
                        HeaderValue::from_static("text/event-stream"),
                    );
                },
            )
            .await?;

        let mut chat_stream = bridge.stream();
        let upstream_bytes = stream_response.bytes;
        let converted: ByteStream = Box::pin(async_stream::stream! {
            let mut eventsource = upstream_bytes.eventsource();
            while let Some(item) = eventsource.next().await {
                let ev = match item {
                    Ok(ev) => ev,
                    Err(err) => {
                        yield Err(TransportError::Network(format!("chat SSE read failed: {err}")));
                        return;
                    }
                };
                if ev.data.trim() == "[DONE]" {
                    match chat_stream.finish() {
                        Ok(events) => {
                            for frame in responses_frames(events) {
                                yield Ok(frame);
                            }
                        }
                        Err(e) => {
                            yield Err(TransportError::Network(format!("chat stream finish failed: {e}")));
                        }
                    }
                    return;
                }
                let chunk = match serde_json::from_str::<Value>(&ev.data) {
                    Ok(chunk) => chunk,
                    Err(err) => {
                        yield Err(TransportError::Network(format!("invalid chat SSE chunk: {err}")));
                        return;
                    }
                };
                if chunk.get("error").is_some() {
                    yield Err(TransportError::Network("upstream reported a chat stream error".into()));
                    return;
                }
                match chat_stream.push(&chunk) {
                    Ok(events) => {
                        for frame in responses_frames(events) {
                            yield Ok(frame);
                        }
                    }
                    Err(e) => {
                        yield Err(TransportError::Network(format!("chat stream push failed: {e}")));
                        return;
                    }
                }
            }
            yield Err(TransportError::Network("chat stream ended before [DONE]".into()));
        });

        let response = codex_client::StreamResponse {
            status: stream_response.status,
            headers: stream_response.headers,
            bytes: converted,
        };
        Ok(spawn_response_stream(
            response,
            self.session.provider().stream_idle_timeout,
            self.sse_telemetry.clone(),
            None,
        ))
    }

    #[instrument(
        name = "responses.stream",
        level = "info",
        skip_all,
        fields(
            transport = "responses_http",
            http.method = "POST",
            api.path = "/responses",
            turn.has_state = turn_state.is_some()
        )
    )]
    pub async fn stream(
        &self,
        body: Value,
        extra_headers: HeaderMap,
        compression: Compression,
        turn_state: Option<Arc<OnceLock<String>>>,
    ) -> Result<ResponseStream, ApiError> {
        let body = EncodedJsonBody::encode(&body)
            .map_err(|e| ApiError::Stream(format!("failed to encode responses request: {e}")))?;
        self.stream_encoded(body, extra_headers, compression, turn_state)
            .await
    }

    async fn stream_encoded(
        &self,
        body: EncodedJsonBody,
        extra_headers: HeaderMap,
        compression: Compression,
        turn_state: Option<Arc<OnceLock<String>>>,
    ) -> Result<ResponseStream, ApiError> {
        let request_compression = match compression {
            Compression::None => RequestCompression::None,
            Compression::Zstd => RequestCompression::Zstd,
        };

        let stream_response = self
            .session
            .stream_encoded_json_with(
                Method::POST,
                "/responses",
                extra_headers,
                Some(body),
                |req| {
                    req.headers.insert(
                        http::header::ACCEPT,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    req.compression = request_compression;
                },
            )
            .await?;

        Ok(spawn_response_stream(
            stream_response,
            self.session.provider().stream_idle_timeout,
            self.sse_telemetry.clone(),
            turn_state,
        ))
    }
}

/// Convert Responses events emitted by the chat bridge into SSE byte frames
/// consumable by the existing Responses SSE parser.
fn responses_frames(events: Vec<Value>) -> Vec<bytes::Bytes> {
    events
        .into_iter()
        .filter_map(|event| {
            let kind = event.get("type")?.as_str()?.to_string();
            let data = serde_json::to_string(&event).ok()?;
            Some(bytes::Bytes::from(format!(
                "event: {kind}\ndata: {data}\n\n"
            )))
        })
        .collect()
}

fn is_model_unavailable_error(err: &ApiError) -> bool {
    match err {
        ApiError::Transport(TransportError::Http { status, .. }) | ApiError::Api { status, .. } => {
            matches!(
                *status,
                StatusCode::PAYMENT_REQUIRED
                    | StatusCode::BAD_GATEWAY
                    | StatusCode::GATEWAY_TIMEOUT
            )
        }
        _ => false,
    }
}

/// Auto-failover is opt-in per model family via the `LYCO_FALLBACK_MODELS`
/// environment variable (comma-separated). This keeps the behavior scoped to
/// relay/free models and leaves provider-native routes (DeepSeek, OpenAI, ...)
/// completely untouched. The current model is always excluded.
fn failover_models(current: &str) -> Vec<String> {
    // Only relay/free models participate by default. `free:` is the Lyco relay
    // namespace; provider-native routes (DeepSeek/OpenAI/...) are never touched.
    if !current.starts_with("free:") && std::env::var("LYCO_FALLBACK_MODELS").is_err() {
        return Vec::new();
    }
    const DEFAULT_FALLBACKS: &str = "free:sf-qwen2.5-7b,free:gemini-3.5-flash-lite";
    let raw =
        std::env::var("LYCO_FALLBACK_MODELS").unwrap_or_else(|_| DEFAULT_FALLBACKS.to_string());
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != current)
        .take(3)
        .map(str::to_string)
        .collect()
}

/// Remove fields that are specific to one upstream provider from a request
/// that is being replayed against another model. For example, Gemini echoes
/// `extra_content` inside `function_call` items, which other relays reject.
fn sanitize_for_model_switch(value: &mut Value) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    for key in ["prompt_cache_key", "prompt_cache_options", "service_tier"] {
        obj.remove(key);
    }
    if let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            let Some(io) = item.as_object_mut() else {
                continue;
            };
            for key in ["extra_content", "reasoning_content"] {
                io.remove(key);
            }
            if let Some(parts) = io.get_mut("content").and_then(Value::as_array_mut) {
                for part in parts.iter_mut() {
                    if let Some(po) = part.as_object_mut() {
                        for key in ["extra_content", "reasoning_content"] {
                            po.remove(key);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod failover_tests {
    use super::*;
    use http::StatusCode;

    #[test]
    fn detects_quota_and_upstream_failure() {
        let e = ApiError::Api {
            status: StatusCode::BAD_GATEWAY,
            message: "upstream_failed: HTTP 402".into(),
        };
        assert!(is_model_unavailable_error(&e));
        let e402 = ApiError::Api {
            status: StatusCode::PAYMENT_REQUIRED,
            message: "quota".into(),
        };
        assert!(is_model_unavailable_error(&e402));
    }

    #[test]
    fn does_not_failover_auth_errors() {
        let e = ApiError::Api {
            status: StatusCode::UNAUTHORIZED,
            message: "invalid api key".into(),
        };
        assert!(!is_model_unavailable_error(&e));
    }

    #[test]
    fn sanitizes_provider_specific_fields() {
        let mut v: Value = serde_json::from_str(
            r#"{"model":"a","input":[{"type":"function_call","extra_content":{"google":1},"call_id":"c"},{"role":"user","content":[{"type":"input_text","text":"hi","reasoning_content":"x"}]}]}"#,
        )
        .unwrap();
        sanitize_for_model_switch(&mut v);
        let s = v.to_string();
        assert!(!s.contains("extra_content"), "{s}");
        assert!(!s.contains("reasoning_content"), "{s}");
        assert!(v.get("input").unwrap().as_array().unwrap().len() == 2);
    }
}

#[cfg(test)]
mod chat_bridge_tests {
    use super::*;

    #[test]
    fn chat_bridge_converts_responses_request() {
        let body: Value = serde_json::from_str(
            r#"{
                "model": "deepseek-chat",
                "stream": true,
                "instructions": "You are helpful.",
                "input": [
                    {"role": "user", "content": [{"type": "input_text", "text": "hello"}]}
                ],
                "tools": [],
                "tool_choice": "auto",
                "store": false,
                "parallel_tool_calls": false,
                "include": []
            }"#,
        )
        .unwrap();
        let (chat_body, _bridge) =
            relay_protocol::CodexChatBridge::prepare(&body, "deepseek-chat").unwrap();
        assert!(
            chat_body.get("messages").is_some(),
            "chat body: {chat_body}"
        );
        assert_eq!(chat_body["model"], "deepseek-chat");
        let msgs = chat_body["messages"].as_array().unwrap();
        assert!(msgs.iter().any(|m| m["role"] == "user"));
        assert!(msgs.iter().any(|m| m["role"] == "system"));
    }
}
