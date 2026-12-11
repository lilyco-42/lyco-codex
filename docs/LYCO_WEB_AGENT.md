# Lyco Web Agent 与 Codex 会话隔离（设计 + 落地）

> 状态：P0 会话中间层已实现（`lyco-crates/lyco-web`），HTTP/SSE 适配器与 Codex app-server 桥接为下一阶段。
> 关联：`docs/LYCO_DESIGN.md`、`lyco-crates/lyco-agent`、`codex-rs/app-server`、`sdk/typescript`、`lilyco-relay`。

## 1. 目标与非目标

**目标**

1. 让网页（聊天面板、嵌入式 Agent、IDE Webview）用最少的胶水代码接入 Lyco Agent。
2. 每个浏览器连接 / 每个用户 / 每个 Codex thread 都拥有**强隔离**的会话：历史、工作区、凭据、回滚快照互不可见。
3. 事件流与 Web 技术栈解耦：同一份 `WebEvent` 可输出 SSE、WebSocket 或 JSON 数组。
4. 保持 `lyco-crates` 的增量编译优势：新增能力以独立 crate/feature 交付，不污染 `lyco-agent` 核心循环。

**非目标（当前阶段）**

- 不在本阶段实现多租户计费、分布式会话存储或 K8s 编排。
- 不把 Codex 的 TUI 状态机直接暴露给浏览器；Web 只消费稳定协议。

## 2. 分层架构

```
Browser / Webview / Mobile
        │  HTTPS + SSE
        ▼
Edge: dev.lain42.top / Relay  ──  鉴权、限流、TLS、审计
        ▼
Web Gateway（薄适配层，可选用 axum/axum-lite）
        │  Rust API（无框架依赖）
        ▼
lyco-web::WebSessionManager  ──  会话注册表、隔离、TTL、容量
        ▼
lyco-agent::AgentSession     ──  多轮 tool_calls、模型回退、快照
        ▼
本地工具 / 回滚(jj|git) / Relay 模型
```

关键原则：**Agent 循环不知道 HTTP，Web 层不知道模型细节**。`lyco-web` 只做“把一次连接映射成一个隔离的 `AgentSession`，并把事件变成可序列化数据”。

## 3. 会话隔离模型

| 维度     | P0 已实现                                      | P1 计划                              |
| :------- | :--------------------------------------------- | :----------------------------------- |
| 会话标识 | 128 位随机十六进制 ID（`SessionId`），不可猜测 | 绑定用户 ID + 设备指纹，支持主动轮换 |
| 对话历史 | 每会话独立 `AgentSession.messages`，绝不共享   | 持久化到加密存储，支持恢复           |
| 工作区   | `root/<session-id>/workspace`，Unix `0700`     | 每会话独立挂载/沙箱、磁盘配额        |
| 凭据     | 仅进入该会话的 `RelayClient`，不进日志/看板    | 短期 token、按用户配额、密钥托管     |
| 回滚快照 | 每会话独立 `RollbackManager`（jj/git）         | 快照保留策略与审计导出               |
| 生命周期 | `max_sessions` 容量 + 空闲 `ttl` 回收          | 分布式租约、优雅排空                 |
| 错误暴露 | 未知/过期 ID 统一 `UnknownSession`             | 统一审计事件，禁止枚举探测           |
| 并发     | 每会话一把 `Mutex`，会话间并行                 | `spawn_blocking` 池 + 每用户并发上限 |

**为什么不用全局 `AgentSession` + 切换 workspace？** 全局实例会共享 `messages`、模型客户端与 learner，任何一次并发请求都会串话；切换 workspace 也无法阻止历史泄露。隔离必须在“会话对象”级别完成。

### 3.1 与 Codex app-server 的隔离映射

后续接入 `codex-rs/app-server` 时，一个 Web 会话映射为：

- 一个 `thread_id`（Codex 会话） + 一个 `process`/`app-server` 子进程（强隔离时）；
- 独立 `CODEX_HOME`（`root/<session-id>/codex-home`），避免 auth、history、cache 互相污染；
- 独立 `cwd`（`root/<session-id>/workspace`）；
- 独立审批策略（默认 `standard`，Web 端不得静默升级到 `yolo`）；
- 事件从 app-server JSON-RPC 转为 `WebEvent`，保持前端协议不变。

弱隔离模式（单进程多 thread）仅用于受信任的单用户部署；公网必须使用进程级或容器级隔离。

## 4. Web 集成契约

### 4.1 REST/SSE 资源

| 方法     | 路径                       | 作用                                             |
| :------- | :------------------------- | :----------------------------------------------- |
| `POST`   | `/v1/sessions`             | 创建会话，返回 `{ "id": "...", "model": "..." }` |
| `POST`   | `/v1/sessions/{id}/turns`  | 执行一轮，返回 `{ reply, events, turn_count }`   |
| `GET`    | `/v1/sessions`             | 会话看板（不含路径/凭据）                        |
| `GET`    | `/v1/sessions/{id}/events` | SSE 实时事件流（可选：边执行边推送）             |
| `DELETE` | `/v1/sessions/{id}`        | 关闭并删除工作区                                 |

### 4.2 SSE 事件

`WebEvent::to_sse()` 已生成标准记录：

```text
event: tool_start
data: {"type":"tool_start","name":"shell","args":"{\"command\":\"rg ...\"}"}

event: reply
data: {"type":"reply","text":"..."}
```

事件类型：`snapshot`、`fallback_model`、`tool_mode_fallback`、`tool_start`、`tool_done`、`reasoning`、`reply`。

前端只需 `EventSource` 或 `fetch` 流式读取，无需理解 Agent 内部状态机。

### 4.3 最小调用示例

```rust
use std::time::Duration;
use lyco_config::LycoConfig;
use lyco_web::WebSessionManager;

let manager = WebSessionManager::new("/var/lib/lyco/sessions", Duration::from_secs(3600), 64)?;
let id = manager.create_session(LycoConfig::load_default()?, api_key)?;

let outcome = manager.send_turn(id.as_str(), "检查这个仓库的 CI 配置")?;
for event in &outcome.events {
    // SSE: response.write_all(event.to_sse().as_bytes()).await?;
    // WebSocket: socket.send(serde_json::to_string(event)?).await?;
}
```

`send_turn` 是同步阻塞调用；HTTP 适配器应放入 `spawn_blocking`，并用每会话锁保证同一会话内串行、会话间并行。

## 5. 模块边界（Rule of 4）

| Crate/模块                    | 职责                                          | 依赖                                              |
| :---------------------------- | :-------------------------------------------- | :------------------------------------------------ |
| `lyco-web`（已实现）          | 会话注册表、隔离工作区、TTL/容量、事件序列化  | `lyco-agent`、`lyco-config`、`getrandom`、`serde` |
| `lyco-web-http`（P1）         | 可选 `axum` 适配器、SSE/WS、cookie/token 鉴权 | `lyco-web`、`axum`（feature）                     |
| `lyco-web-store`（P2）        | 会话元数据/快照持久化                         | `lyco-web`、SQLite                                |
| `lyco-agent`（稳定）          | 模型循环、工具执行、回退                      | 不变                                              |
| `codex-rs/app-server`（复用） | Codex thread/RPC                              | 通过适配器接入                                    |

## 6. 安全清单

- **鉴权**：网关校验用户 token，会话 ID 不能作为唯一凭据；`/sessions/{id}` 必须校验归属。
- **目录穿越**：`close/reap` 只删除 canonicalize 后仍位于 root 内的目录（已实现）。
- **密钥**：只存内存；事件与看板不包含 API key；日志脱敏。
- **审批**：Web 默认 `standard`；危险命令黑名单即便 `yolo` 也生效。
- **资源**：`max_sessions`、`ttl`、每轮最大工具步数（`lyco-agent` 已限 8 步）。
- **审计**：记录 session 创建/关闭/模型回退，不记录完整 prompt 与密钥。

## 7. 路线图

### P0（已完成，本仓库）

- `lyco-web` 会话注册表、随机 ID、独立工作区、容量/TTL、SSE 编码。
- 集成测试：`lyco-crates/lyco-web/tests/session_isolation.rs`（4 项，全部通过）。
- 文档：本文件 + `LYCO_DESIGN.md` 模块表。

验收命令：

```bash
cd lyco-crates && cargo test -p lyco-web
```

### P1（Web 适配器，下一 PR）

1. 新增 `lyco-web-http`（feature-gated），提供上表 REST/SSE 路由。
2. 用 `spawn_blocking` + 每会话串行队列执行 `send_turn`。
3. 接入 `dev.lain42.top` 鉴权与限流；SSE 心跳与断线重连。
4. 端到端测试：两个并发用户互不可见；关闭会话后无法重放。

### P2（Codex app-server 桥接）

1. 每 Web 会话启动独立 app-server 子进程 + 独立 `CODEX_HOME`/`cwd`。
2. JSON-RPC 事件映射到 `WebEvent`；审批请求转成前端可交互卡片。
3. 崩溃恢复、空闲回收、磁盘配额。

### P3（规模化）

分布式会话目录、对象存储快照、按租户配额、可观测性（OpenTelemetry）。

## 8. 验收标准（Definition of Done）

- [x] 两个会话的工作区、历史、生命周期互相独立。
- [x] 未知/过期 ID 不泄露存在性，且不能执行。
- [x] 容量与 TTL 能限制资源。
- [x] 事件可直接编码为 SSE。
- [ ] P1：HTTP 适配器并发隔离测试与鉴权测试。
- [ ] P2：app-server 进程级隔离与审批流测试。
