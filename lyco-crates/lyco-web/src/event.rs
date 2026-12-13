//! 可序列化的会话事件：同一份结构既供 Rust 调用方消费，也可直接写入 SSE 流。

use lyco_agent::AgentEvent;
use serde::Serialize;

/// Web 会话产生的事件（拥有所有权，可跨线程/跨网络边界传递）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WebEvent {
    /// 本轮修改前已创建回滚快照。
    Snapshot { rev: String },
    /// 主模型失败后自动切换到免费兜底模型。
    FallbackModel {
        from: String,
        to: String,
        reason: String,
    },
    /// 上游拒绝原生 `tools` 字段，已降级为文本工具协议。
    ToolModeFallback { reason: String },
    /// 开始执行一个本地工具。
    ToolStart { name: String, args: String },
    /// 本地工具执行完成（预览已截断）。
    ToolDone { name: String, preview: String },
    /// 模型的推理片段。
    Reasoning { text: String },
    /// 本轮的最终答复。
    Reply { text: String },
}

impl From<AgentEvent<'_>> for WebEvent {
    fn from(event: AgentEvent<'_>) -> Self {
        match event {
            AgentEvent::SnapshotCreated { rev } => Self::Snapshot {
                rev: rev.to_string(),
            },
            AgentEvent::FallbackModel { from, to, reason } => Self::FallbackModel {
                from: from.to_string(),
                to: to.to_string(),
                reason: reason.to_string(),
            },
            AgentEvent::ToolModeFallback { reason } => Self::ToolModeFallback {
                reason: reason.to_string(),
            },
            AgentEvent::ToolStart { name, args } => Self::ToolStart {
                name: name.to_string(),
                args: args.to_string(),
            },
            AgentEvent::ToolDone { name, preview } => Self::ToolDone {
                name: name.to_string(),
                preview: preview.to_string(),
            },
            AgentEvent::Reasoning(text) => Self::Reasoning {
                text: text.to_string(),
            },
            AgentEvent::Reply(text) => Self::Reply {
                text: text.to_string(),
            },
        }
    }
}

impl WebEvent {
    /// 事件名，对应 SSE 的 `event:` 字段。
    pub fn name(&self) -> &'static str {
        match self {
            Self::Snapshot { .. } => "snapshot",
            Self::FallbackModel { .. } => "fallback_model",
            Self::ToolModeFallback { .. } => "tool_mode_fallback",
            Self::ToolStart { .. } => "tool_start",
            Self::ToolDone { .. } => "tool_done",
            Self::Reasoning { .. } => "reasoning",
            Self::Reply { .. } => "reply",
        }
    }

    /// 渲染为一条 SSE 记录，便于直接写入 `text/event-stream` 响应。
    pub fn to_sse(&self) -> String {
        let data = serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string());
        format!("event: {}\ndata: {}\n\n", self.name(), data)
    }
}
