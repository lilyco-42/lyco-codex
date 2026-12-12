//! Lyco 本地工具执行面（继承宿主/Termux 完整 PATH，支持 rg/fd/shell/文件读写/BM25 索引）。

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use lyco_config::LycoConfig;
use lyco_index::SessionLearner;
use lyco_index::ToolSearchIndex;
use serde_json::Value;
use serde_json::json;

const MAX_TOOL_OUTPUT_CHARS: usize = 6000;

/// 返回 OpenAI `tools` JSON Schema 定义（5 个核心工具）。
pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Execute a shell command in the workspace using the host/Termux PATH (rg, fd, cargo, git, llvm, rust-analyzer, etc.).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Shell command to run" }
                    },
                    "required": ["command"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a UTF-8 file in the workspace with optional line range.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative or absolute path" },
                        "start_line": { "type": "integer", "description": "1-based start line" },
                        "end_line": { "type": "integer", "description": "1-based end line (inclusive)" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or overwrite a file in the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative or absolute path" },
                        "content": { "type": "string", "description": "Full file content" }
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_code",
                "description": "Search code using ripgrep (rg) with automatic fallback.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regex or literal pattern" },
                        "path": { "type": "string", "description": "Optional directory or file" }
                    },
                    "required": ["pattern"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "tool_help",
                "description": "Query the local BM25 tool help index to find the best CLI tool and flags.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Keywords describing what you need" }
                    },
                    "required": ["query"]
                }
            }
        }),
    ]
}

/// 本地工具执行上下文（≤4 字段）。
pub struct ToolContext<'a> {
    pub workspace: &'a Path,
    pub config: &'a LycoConfig,
    pub index: &'a ToolSearchIndex,
    pub learner: &'a mut SessionLearner,
}

/// 执行单次工具调用并返回截断后的结构化文本输出。
pub fn execute_tool(ctx: &mut ToolContext<'_>, name: &str, args_json: &str) -> String {
    let args: Value = match serde_json::from_str(args_json) {
        Ok(v) => v,
        Err(err) => return format!("error: invalid tool arguments JSON: {err}"),
    };
    let raw = match name {
        "shell" => run_shell(ctx, &args),
        "read_file" => run_read_file(ctx.workspace, &args),
        "write_file" => run_write_file(ctx.workspace, &args),
        "search_code" => run_search_code(ctx, &args),
        "tool_help" => run_tool_help(ctx.index, &args),
        other => format!("error: unknown tool '{other}'"),
    };
    truncate_output(&raw)
}

fn run_shell(ctx: &mut ToolContext<'_>, args: &Value) -> String {
    let Some(cmd) = args.get("command").and_then(Value::as_str) else {
        return "error: missing 'command' string".into();
    };
    if ctx.config.is_command_blocked(cmd) {
        ctx.learner.record(cmd, false);
        return format!("blocked by Lyco safety policy: '{cmd}'");
    }
    let output = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(ctx.workspace)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(out) => {
            let ok = out.status.success();
            ctx.learner.record(cmd, ok);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            format!(
                "exit={}\n{}{}",
                out.status.code().unwrap_or(-1),
                stdout,
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!("\n[stderr]\n{stderr}")
                }
            )
        }
        Err(err) => {
            ctx.learner.record(cmd, false);
            format!("error spawning shell: {err}")
        }
    }
}

fn resolve_path(workspace: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        workspace.join(p)
    }
}

fn run_read_file(workspace: &Path, args: &Value) -> String {
    let Some(path_str) = args.get("path").and_then(Value::as_str) else {
        return "error: missing 'path'".into();
    };
    let path = resolve_path(workspace, path_str);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(err) => return format!("error reading {}: {err}", path.display()),
    };
    let start = args
        .get("start_line")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX) as usize;
    text.lines()
        .enumerate()
        .filter(|(i, _)| {
            let ln = i + 1;
            ln >= start && ln <= end
        })
        .map(|(i, l)| format!("{}: {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_write_file(workspace: &Path, args: &Value) -> String {
    let Some(path_str) = args.get("path").and_then(Value::as_str) else {
        return "error: missing 'path'".into();
    };
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return "error: missing 'content'".into();
    };
    let path = resolve_path(workspace, path_str);
    if let Some(parent) = path.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            return format!("error creating parent dir: {err}");
        }
    }
    match std::fs::write(&path, content) {
        Ok(()) => format!("wrote {} bytes to {}", content.len(), path.display()),
        Err(err) => format!("error writing {}: {err}", path.display()),
    }
}

fn run_search_code(ctx: &mut ToolContext<'_>, args: &Value) -> String {
    let Some(pattern) = args.get("pattern").and_then(Value::as_str) else {
        return "error: missing 'pattern'".into();
    };
    let target = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let cmd_str = format!("rg -n --max-count 50 {pattern} {target}");
    let out = Command::new("rg")
        .args(["-n", "--max-count", "50", pattern, target])
        .current_dir(ctx.workspace)
        .stdin(Stdio::null())
        .output();
    match out {
        Ok(res) => {
            ctx.learner.record(&cmd_str, res.status.success());
            let stdout = String::from_utf8_lossy(&res.stdout);
            if stdout.trim().is_empty() {
                "no matches".into()
            } else {
                stdout.into_owned()
            }
        }
        Err(err) => format!("rg unavailable: {err}"),
    }
}

fn run_tool_help(index: &ToolSearchIndex, args: &Value) -> String {
    let query = args.get("query").and_then(Value::as_str).unwrap_or("");
    let hits = index.search(query, 3);
    if hits.is_empty() {
        return "no indexed local tools matched".into();
    }
    hits.into_iter()
        .map(|h| {
            let preview: String = h.help_excerpt.chars().take(400).collect();
            format!("=== {} (score={:.2}) ===\n{}", h.name, h.score, preview)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn truncate_output(text: &str) -> String {
    if text.chars().count() <= MAX_TOOL_OUTPUT_CHARS {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX_TOOL_OUTPUT_CHARS).collect();
    format!("{head}\n… [truncated]")
}
