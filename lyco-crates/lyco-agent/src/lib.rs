//! Lyco 纯 Rust Agent 核心会话引擎：
//! - 直连 `https://dev.lain42.top/relay/v1`（失败自动回退到免费模型）
//! - 内置 `AGENTS.md`（融合 `lyco` + `lyco_dev` 规范，默认开启、设置中可关闭；关闭后仍保留最小任务完成基线）
//! - 完整 `tool_calls` 多轮执行闭环 + 上游不兼容原生 `tools` 字段时的 `<lyco_tool>` 协议自动降级
//! - 每轮修改前自动用 `lyco-rollback`（jj/git）留快照，并记录命令频率到 `lyco-index`

pub mod auth;
pub mod client;
pub mod tools;

use std::path::Path;
use std::path::PathBuf;

use lyco_config::LycoConfig;
use lyco_index::SessionLearner;
use lyco_index::ToolSearchIndex;
use lyco_index::probe_local_tools;
use lyco_rollback::RollbackManager;
use serde_json::Value;
use serde_json::json;

pub use auth::resolve_api_key;
pub use client::AgentError;
pub use client::AssistantTurn;
pub use client::RelayClient;
pub use client::ToolCall;

const MAX_TOOL_STEPS: usize = 8;

/// 内置 `AGENTS.md`（融合 `lyco` 预研先行 + `lyco_dev` 六大工程支柱）。
pub const BUILTIN_AGENTS_MD: &str = include_str!("../prompts/AGENTS.md");

/// Agent 执行过程中的实时事件回调，供 CLI/TUI 渲染。
pub enum AgentEvent<'a> {
    SnapshotCreated {
        rev: &'a str,
    },
    FallbackModel {
        from: &'a str,
        to: &'a str,
        reason: &'a str,
    },
    ToolModeFallback {
        reason: &'a str,
    },
    ToolStart {
        name: &'a str,
        args: &'a str,
    },
    ToolDone {
        name: &'a str,
        preview: &'a str,
    },
    Reasoning(&'a str),
    Reply(&'a str),
}

/// 活着的 Lyco Agent 会话状态。
pub struct AgentSession {
    pub config: LycoConfig,
    pub active_model: String,
    workspace: PathBuf,
    client: RelayClient,
    messages: Vec<Value>,
    tool_index: ToolSearchIndex,
    pub learner: SessionLearner,
    pub rollback: Option<RollbackManager>,
    turn_counter: u32,
    use_text_tool_fallback: bool,
}

impl AgentSession {
    pub fn start(
        config: LycoConfig,
        workspace: PathBuf,
        api_key: String,
    ) -> Result<Self, AgentError> {
        let client = RelayClient::new(&config.relay.base_url, &api_key, config.relay.timeout_secs)?;
        let active_model = config.effective_model().to_string();
        let docs = probe_local_tools(&["rg", "fd", "git", "jj", "cargo"]).unwrap_or_default();
        let tool_index = ToolSearchIndex::build(docs);
        let rollback = RollbackManager::detect(&workspace).ok();

        let system_prompt = build_system_prompt(&workspace, config.prompts.builtin_agents_md);
        Ok(Self {
            config,
            active_model,
            workspace,
            client,
            messages: vec![json!({ "role": "system", "content": system_prompt })],
            tool_index,
            learner: SessionLearner::default(),
            rollback,
            turn_counter: 0,
            use_text_tool_fallback: false,
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn indexed_tool_count(&self) -> usize {
        self.tool_index.indexed_count()
    }

    /// 已执行的对话轮数，供 Web 会话看板与配额统计使用。
    pub fn turn_count(&self) -> u32 {
        self.turn_counter
    }

    pub fn list_models(&self) -> Result<Vec<String>, AgentError> {
        self.client.list_models()
    }

    /// 实时切换内置 `AGENTS.md` 开关并同步更新会话 system prompt（保留最小任务执行基线）。
    pub fn set_builtin_agents_md(&mut self, enabled: bool) {
        self.config.set_builtin_agents_md(enabled);
        let updated = build_system_prompt(&self.workspace, enabled);
        if let Some(first) = self.messages.first_mut() {
            *first = json!({ "role": "system", "content": updated });
        }
    }

    pub fn clear_history(&mut self) {
        self.messages.truncate(1);
    }

    /// 执行一轮完整的用户对话（含自动快照、模型回退与多步 `tool_calls` 循环）。
    pub fn send_turn<F>(&mut self, user_input: &str, mut on_event: F) -> Result<String, AgentError>
    where
        F: FnMut(AgentEvent<'_>),
    {
        self.turn_counter += 1;
        if let Some(ref mgr) = self.rollback {
            let tid = format!("t{}", self.turn_counter);
            let summary: String = user_input.chars().take(48).collect();
            if let Ok(snap) = mgr.snapshot_turn(&tid, &summary) {
                on_event(AgentEvent::SnapshotCreated {
                    rev: &snap.revision,
                });
            }
        }

        self.messages
            .push(json!({ "role": "user", "content": user_input }));
        let tool_defs = tools::tool_schemas();

        for _step in 0..MAX_TOOL_STEPS {
            let turn = self.call_with_fallback(&tool_defs, &mut on_event)?;
            if !turn.reasoning.trim().is_empty() {
                on_event(AgentEvent::Reasoning(turn.reasoning.trim()));
            }

            // 优先使用原生 tool_calls；若处于文本降级模式则解析 `<lyco_tool>{...}</lyco_tool>`。
            let calls = if !turn.tool_calls.is_empty() {
                turn.tool_calls.clone()
            } else {
                parse_text_tool_calls(&turn.content)
            };

            if calls.is_empty() {
                self.messages
                    .push(json!({ "role": "assistant", "content": turn.content }));
                on_event(AgentEvent::Reply(&turn.content));
                return Ok(turn.content);
            }

            let native_mode = !turn.tool_calls.is_empty();
            if native_mode {
                let raw_calls: Vec<Value> = calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": { "name": tc.name, "arguments": tc.arguments }
                        })
                    })
                    .collect();
                self.messages.push(json!({
                    "role": "assistant",
                    "content": turn.content,
                    "tool_calls": raw_calls,
                }));
            } else {
                self.messages
                    .push(json!({ "role": "assistant", "content": turn.content }));
            }

            for tc in &calls {
                on_event(AgentEvent::ToolStart {
                    name: &tc.name,
                    args: &tc.arguments,
                });
                let mut tctx = tools::ToolContext {
                    workspace: &self.workspace,
                    config: &self.config,
                    index: &self.tool_index,
                    learner: &mut self.learner,
                };
                let result = tools::execute_tool(&mut tctx, &tc.name, &tc.arguments);
                let preview: String = result.chars().take(200).collect();
                on_event(AgentEvent::ToolDone {
                    name: &tc.name,
                    preview: &preview,
                });
                if native_mode {
                    self.messages.push(json!({
                        "role": "tool",
                        "tool_call_id": tc.id,
                        "content": result,
                    }));
                } else {
                    self.messages.push(json!({
                        "role": "user",
                        "content": format!("[tool_result name=\"{}\"]\n{}\n[/tool_result]\n请基于以上真实工具结果继续完成任务；若任务已完成请直接给出清晰答复（不要再输出 <lyco_tool> 标签）。", tc.name, result),
                    }));
                }
            }
        }

        Ok("已达到单轮最大工具调用步数，请继续指示下一步。".into())
    }

    fn call_with_fallback<F>(
        &mut self,
        tool_defs: &[Value],
        on_event: &mut F,
    ) -> Result<AssistantTurn, AgentError>
    where
        F: FnMut(AgentEvent<'_>),
    {
        let active_tools = if self.use_text_tool_fallback {
            &[][..]
        } else {
            tool_defs
        };

        let first_err = match self
            .client
            .chat(&self.active_model, &self.messages, active_tools)
        {
            Ok(turn) => return Ok(turn),
            Err(err) => err,
        };

        // 1. 若上游在携带 `tools` JSON 时返回 400/502，自动降级为 `<lyco_tool>` 文本工具协议重试。
        if !self.use_text_tool_fallback && is_tool_schema_rejection(&first_err) {
            self.use_text_tool_fallback = true;
            let reason = first_err.to_string();
            on_event(AgentEvent::ToolModeFallback { reason: &reason });
            if let Ok(turn) = self.client.chat(&self.active_model, &self.messages, &[]) {
                return Ok(turn);
            }
        }

        // 2. 若当前模型不是免费兜底模型，再尝试切换到 `relay.free_model`。
        let fallback = self.config.relay.free_model.clone();
        if self.active_model != fallback {
            let reason = first_err.to_string();
            on_event(AgentEvent::FallbackModel {
                from: &self.active_model,
                to: &fallback,
                reason: &reason,
            });
            self.active_model = fallback.clone();
            let retry_tools = if self.use_text_tool_fallback {
                &[][..]
            } else {
                tool_defs
            };
            return self.client.chat(&fallback, &self.messages, retry_tools);
        }

        Err(first_err)
    }
}

/// 组装系统提示词：
/// - 始终包含最小任务执行基线（即使关闭内置 `AGENTS.md`，也能稳定调用工具并完成验证）
/// - 当 `builtin_agents_md == true`（默认）时，追加完整内置 `AGENTS.md`（`lyco` + `lyco_dev`）
pub fn build_system_prompt(workspace: &Path, builtin_agents_md: bool) -> String {
    let baseline = format!(
        "You are Lyco, a fast, reliable, general-purpose AI software engineering agent running in workspace '{}'.\n\
         Respond in the same language as the user. You are not limited to any single programming language.\n\
         Available tools: shell(command), read_file(path, start_line?, end_line?), write_file(path, content), search_code(pattern, path?), tool_help(query).\n\
         Always inspect real files/outputs with tools before answering, and verify changes before finishing.\n\
         If native tool calling is unavailable, emit a tool call using:\n\
         <lyco_tool>{{\"name\":\"shell\",\"arguments\":{{\"command\":\"...\"}}}}</lyco_tool>\n\
         and wait for the [tool_result] before giving your final answer.",
        workspace.display()
    );
    if builtin_agents_md {
        format!("{baseline}\n\n{BUILTIN_AGENTS_MD}")
    } else {
        baseline
    }
}

fn is_tool_schema_rejection(err: &AgentError) -> bool {
    matches!(
        err,
        AgentError::Upstream {
            status: 400 | 422 | 502,
            ..
        }
    )
}

/// 解析 `<lyco_tool>{"name":"...","arguments":{...}}</lyco_tool>` 降级工具调用。
pub fn parse_text_tool_calls(text: &str) -> Vec<ToolCall> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut idx = 0usize;
    while let Some(start) = rest.find("<lyco_tool>") {
        let after_start = &rest[start + "<lyco_tool>".len()..];
        let Some(end) = after_start.find("</lyco_tool>") else {
            break;
        };
        let json_str = after_start[..end].trim();
        if let Ok(val) = serde_json::from_str::<Value>(json_str) {
            if let Some(name) = val.get("name").and_then(Value::as_str) {
                let args = val
                    .get("arguments")
                    .map(|v| {
                        if let Some(s) = v.as_str() {
                            s.to_string()
                        } else {
                            v.to_string()
                        }
                    })
                    .unwrap_or_else(|| "{}".to_string());
                idx += 1;
                out.push(ToolCall {
                    id: format!("text_call_{idx}"),
                    name: name.to_string(),
                    arguments: args,
                });
            }
        }
        rest = &after_start[end + "</lyco_tool>".len()..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_includes_builtin_agents_md_by_default_and_keeps_baseline_when_disabled() {
        let ws = Path::new("/tmp/ws");
        let enabled = build_system_prompt(ws, true);
        assert!(enabled.contains("OORDA"));
        assert!(enabled.contains("Available tools:"));

        let disabled = build_system_prompt(ws, false);
        assert!(!disabled.contains("OORDA"));
        assert!(disabled.contains("Available tools:"));
        assert!(disabled.contains("<lyco_tool>"));
    }

    #[test]
    fn parses_text_fallback_tool_calls() {
        let sample = "先检查一下：\n<lyco_tool>{\"name\":\"shell\",\"arguments\":{\"command\":\"echo hi\"}}</lyco_tool>";
        let calls = parse_text_tool_calls(sample);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "shell");
        assert!(calls[0].arguments.contains("echo hi"));
    }
}
