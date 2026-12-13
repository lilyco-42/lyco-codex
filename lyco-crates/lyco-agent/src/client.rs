//! OpenAI-compatible HTTP 客户端（纯 Rust `rustls-tls`），直连 `https://dev.lain42.top/relay/v1`
//! 并支持模型列表查询、对话补全与 `tool_calls` 解析。

use std::time::Duration;

use reqwest::blocking::Client;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("HTTP 客户端初始化失败: {0}")]
    ClientInit(String),

    #[error("请求上游 '{url}' 网络错误: {detail}")]
    Network { url: String, detail: String },

    #[error("上游返回 HTTP {status}: {body}")]
    Upstream { status: u16, body: String },

    #[error("响应 JSON 解析失败: {0}")]
    Parse(String),

    #[error(
        "未找到 API Key：请设置 DEVLAIN42_API_KEY / LYCO_API_KEY 或写入 ~/.dsh/.credentials.yaml"
    )]
    MissingApiKey,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct AssistantTurn {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
}

/// 面向 `dev.lain42.top/relay/v1` 的强类型 OpenAI-compat 客户端。
pub struct RelayClient {
    base_url: String,
    api_key: String,
    http: Client,
}

impl RelayClient {
    pub fn new(base_url: &str, api_key: &str, timeout_secs: u64) -> Result<Self, AgentError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(timeout_secs.max(10)))
            .build()
            .map_err(|e| AgentError::ClientInit(e.to_string()))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.to_string(),
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 调用 `GET /models` 返回可用模型 ID 列表。
    pub fn list_models(&self) -> Result<Vec<String>, AgentError> {
        let url = format!("{}/models", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.api_key)
            .send()
            .map_err(|e| AgentError::Network {
                url: url.clone(),
                detail: e.to_string(),
            })?;
        let status = resp.status().as_u16();
        let text = resp.text().map_err(|e| AgentError::Network {
            url,
            detail: e.to_string(),
        })?;
        if !(200..300).contains(&status) {
            return Err(AgentError::Upstream { status, body: text });
        }
        let val: Value =
            serde_json::from_str(&text).map_err(|e| AgentError::Parse(e.to_string()))?;
        let ids = val
            .get("data")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok(ids)
    }

    /// 调用 `POST /chat/completions`（带 `tools` 定义，自动聚合 SSE 或 JSON 响应）。
    pub fn chat(
        &self,
        model: &str,
        messages: &[Value],
        tools: &[Value],
    ) -> Result<AssistantTurn, AgentError> {
        let url = format!("{}/chat/completions", self.base_url);
        let mut body = json!({
            "model": model,
            "messages": messages,
            "stream": false,
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            body["tool_choice"] = Value::String("auto".into());
        }
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .map_err(|e| AgentError::Network {
                url: url.clone(),
                detail: e.to_string(),
            })?;
        let status = resp.status().as_u16();
        let text = resp.text().map_err(|e| AgentError::Network {
            url,
            detail: e.to_string(),
        })?;
        if !(200..300).contains(&status) {
            return Err(AgentError::Upstream {
                status,
                body: text.chars().take(600).collect(),
            });
        }
        parse_chat_response(&text)
    }
}

fn parse_chat_response(raw: &str) -> Result<AssistantTurn, AgentError> {
    let val: Value = serde_json::from_str(raw).map_err(|e| AgentError::Parse(e.to_string()))?;
    let msg = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .ok_or_else(|| AgentError::Parse("missing choices[0].message".into()))?;

    let content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reasoning = msg
        .get("reasoning_content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tool_calls = msg
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|tc| {
                    let id = tc.get("id").and_then(Value::as_str)?.to_string();
                    let func = tc.get("function")?;
                    let name = func.get("name").and_then(Value::as_str)?.to_string();
                    let arguments = func
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string();
                    Some(ToolCall {
                        id,
                        name,
                        arguments,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(AssistantTurn {
        content,
        reasoning,
        tool_calls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_tool_call_response() {
        let raw = r#"{
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "shell", "arguments": "{\"command\":\"ls\"}"}
                    }]
                }
            }]
        }"#;
        let turn = parse_chat_response(raw).expect("parse");
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].name, "shell");
    }
}
