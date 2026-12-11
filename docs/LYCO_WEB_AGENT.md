# Lyco Web Agent 与 Codex 会话隔离（设计 + 落地）

> 状态：P0 会话中间层（`lyco-crates/lyco-web`）与 P1 HTTP/SSE 适配器（`lyco-crates/lyco-web-http`）已实现并通过测试；Codex app-server 桥接为下一阶段。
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
Web Gateway: lyco-web-http（axum）
        │  可选适配层：REST + SSE + CORS + Bearer
        ▼
lyco-web::WebSessionManager  ──  会话注册表、隔离、TTL、容量
        ▼
lyco-agent::AgentSession     ──  多轮 tool_calls、模型回退、快照
        ▼
本地工具 / 回滚(jj|git) / Relay 模型
```

关键原则：**Agent 循环不知道 HTTP，Web 层不知道模型细节**。`lyco-web` 只做“把一次连接映射成一个隔离的 `AgentSession`，并把事件变成可序列化数据”；`lyco-web-http` 是可替换的薄适配器。

## 3. 会话隔离模型

| 维度     | 已实现                                           | 后续                                 |
| :------- | :----------------------------------------------- | :----------------------------------- |
| 会话标识 | 128 位随机十六进制 ID（`SessionId`），不可猜测   | 绑定用户 ID + 设备指纹，支持主动轮换 |
| 对话历史 | 每会话独立 `AgentSession.messages`，绝不共享     | 持久化到加密存储，支持恢复           |
| 工作区   | `root/<session-id>/workspace`，Unix `0700`       | 每会话独立挂载/沙箱、磁盘配额        |
| 凭据     | 仅进入该会话的 `RelayClient`，不进日志/看板      | 短期 token、按用户配额、密钥托管     |
| 回滚快照 | 每会话独立 `RollbackManager`（jj/git）           | 快照保留策略与审计导出               |
| 生命周期 | `max_sessions` 容量 + 空闲 `ttl` 回收            | 分布式租约、优雅排空                 |
| 错误暴露 | 未知/过期 ID 统一 `UnknownSession`               | 统一审计事件，禁止枚举探测           |
| 并发     | 每会话一把 `Mutex`，会话间并行；阻塞调用进线程池 | 每用户并发上限、分布式限流           |
| 网关鉴权 | `Authorization: Bearer <token>`，常量时间比较    | 每用户 token、会话归属校验、OIDC     |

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

| 方法     | 路径                             | 作用                                                    |
| :------- | :------------------------------- | :------------------------------------------------------ |
| `GET`    | `/healthz`                       | 健康检查（唯一不需要 token 的路由）                     |
| `POST`   | `/v1/sessions`                   | 创建会话，返回 `{ id, model, created_at_unix_ms, ... }` |
| `POST`   | `/v1/sessions/{id}/turns`        | 执行一轮，返回 `{ reply, events, turn_count }`          |
| `POST`   | `/v1/sessions/{id}/turns/stream` | 执行一轮并以 SSE 边执行边推送                           |
| `GET`    | `/v1/sessions`                   | 会话看板（不含路径/凭据）                               |
| `GET`    | `/v1/sessions/{id}`              | 单个会话看板                                            |
| `DELETE` | `/v1/sessions/{id}`              | 关闭并删除工作区                                        |

除 `/healthz` 外都需要 `Authorization: Bearer <LYCO_GATEWAY_TOKEN>`。模型 API key 只从服务端配置读取，浏览器不接触它。

事件流用 `POST .../turns/stream` 而不是 `GET`，因为一轮对话需要携带 `input` 请求体；浏览器可用 `fetch` + `ReadableStream` 消费，WebSocket 只是同一份事件的另一种封装。

### 4.2 SSE 事件

`WebEvent::to_sse()` 已生成标准记录：

```text
event: tool_start
data: {"type":"tool_start","name":"shell","args":"{\"command\":\"rg ...\"}"}

event: reply
data: {"type":"reply","text":"..."}
```

事件类型：`snapshot`、`fallback_model`、`tool_mode_fallback`、`tool_start`、`tool_done`、`reasoning`、`reply`。流结束时总会再发送一个终止事件：

```text
event: done
data: {"type":"done","turn_count":1}
```

失败时发送 `event: error`，其 `message` 已脱敏，不包含路径、凭据或上游响应细节。

前端只需 `fetch` 流式读取或 WebSocket，无需理解 Agent 内部状态机。

### 4.3 启动网关

```rust
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use lyco_config::LycoConfig;
use lyco_web_http::{WebHttpConfig, WebHttpState, serve};

let state = Arc::new(WebHttpState::new(WebHttpConfig {
    sessions_root: "/var/lib/lyco/sessions".into(),
    token: std::env::var("LYCO_GATEWAY_TOKEN")?,
    api_key: std::env::var("LYCO_RELAY_API_KEY")?,
    lyco: LycoConfig::load_default()?,
    ttl: Duration::from_secs(3600),
    max_sessions: 64,
    allowed_origin: Some("https://dev.lain42.top".into()),
})?);
serve(state, "127.0.0.1:8787".parse::<SocketAddr>()?).await?;
```

也可以把 `state.router()` 直接挂到现有 axum 服务，或换成别的框架：`lyco-web` 本身不依赖 HTTP，同步的 `send_turn` / `stream_turn` 只需放进阻塞线程池。

### 4.4 浏览器最小调用

```js
const base = "https://dev.lain42.top/agent";
const headers = {
  "authorization": `Bearer ${gatewayToken}`,
  "content-type": "application/json",
};

const { id } = await fetch(`${base}/v1/sessions`, {
  method: "POST",
  headers,
}).then((r) => r.json());

const response = await fetch(`${base}/v1/sessions/${id}/turns/stream`, {
  method: "POST",
  headers,
  body: JSON.stringify({ input: "检查这个仓库的 CI 配置" }),
});

const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
for (;;) {
  const { value, done } = await reader.read();
  if (done) break;
  // 按空行切分 SSE 记录，value 里是 event:/data: 文本
  render(value);
}
```

`send_turn` / `stream_turn` 是同步阻塞调用；`lyco-web-http` 用 `spawn_blocking` 执行，并用每会话锁保证同一会话内串行、会话间并行。

## 5. 模块边界（Rule of 4）

| Crate/模块                    | 职责                                         | 依赖                                              |
| :---------------------------- | :------------------------------------------- | :------------------------------------------------ |
| `lyco-web`（已实现）          | 会话注册表、隔离工作区、TTL/容量、事件序列化 | `lyco-agent`、`lyco-config`、`getrandom`、`serde` |
| `lyco-web-http`（已实现）     | `axum` REST/SSE 适配器、Bearer 鉴权、CORS    | `lyco-web`、`axum 0.8`、`tokio`、`tokio-stream`   |
| `lyco-web-store`（P2）        | 会话元数据/快照持久化                        | `lyco-web`、SQLite                                |
| `lyco-agent`（稳定）          | 模型循环、工具执行、回退                     | 不变                                              |
| `codex-rs/app-server`（复用） | Codex thread/RPC                             | 通过适配器接入                                    |

## 6. 安全清单

- **鉴权**：网关校验 Bearer token；会话 ID 是不透明随机值，但仍需在 P1.5 绑定用户归属，防止拿到 ID 即访问。
- **目录穿越**：`close/reap` 只删除 canonicalize 后仍位于 root 内的目录（已实现）。
- **密钥**：模型 API key 只在服务端内存；事件、看板与错误响应不包含它；日志脱敏。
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

### P1（HTTP/SSE 适配器，已完成）

- `lyco-web-http` 提供 REST + SSE 路由，`spawn_blocking` 执行阻塞 Agent 调用。
- Bearer token（常量时间比较）、可选 CORS、32 KiB 输入上限、`max_sessions`/`ttl`。
- 终止事件 `done` / `error`；未知会话在建立流之前返回 404。
- 集成测试：`lyco-crates/lyco-web-http/tests/http_isolation.rs`（鉴权、隔离、删除作用域、容量、输入上限、并发创建、CORS）。

验收命令：

```bash
cd lyco-crates && cargo test -p lyco-web -p lyco-web-http
```

**尚未完成（需要部署信息）**：把网关挂到 `dev.lain42.top/agent`、接入每用户 token 与限流、SSE 心跳参数调优。这些需要生产路由授权。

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
- [x] P1：HTTP 层鉴权、会话隔离、删除作用域、容量、输入上限与并发创建测试通过。
- [ ] P1.5：每用户 token / 会话归属校验与生产路由接入。
- [ ] P2：app-server 进程级隔离与审批流测试。
