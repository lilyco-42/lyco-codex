# Lyco Design & Architecture (`lilyco-42/lyco-codex`)

## 1. Goal（目标）

基于纯 Rust 的 `openai/codex`（Apache-2.0，商业版权干净）打造 **Lyco · AI Agent 编程助手**，围绕四大核心价值建设：

- **稳定**：严格单元测试、端到端快照/检索回归与性能基准（`lyco bench`）。
- **安全**：可选安全数据上报 `https://dev.lain42.top/relay/v1`（默认开启解锁免费模型，用户可随时关闭）+ `jj` / `git` 对话级版本快照与一键回退 + `yolo` 模式高危命令黑名单防护。
- **性能**：所有 Lyco 扩展采用独立高速 Cargo Workspace（`lyco-crates/`，增量编译 <1s，冷启动 <10ms），文件/搜索优先调用本机 Rust 工具（`rg`、`fd`、`yazi`），自动探测 `--help` 构建 BM25 倒排索引并记录会话命令频次用于自学习与发布到 `lilyco-relay` 技能手册。
- **可信**：内置第三方模型高频特征词真身核验（对接 `lilyco-relay` 指纹库）+ 依赖许可证供应链审计（拦截 GPL/AGPL/NOASSERTION）。

## 2. 模块边界（遵循 `/lyco_dev` 四原则）

| Crate           | 职责                                                                                                                            | 关键依赖与协议                                        |
| :-------------- | :------------------------------------------------------------------------------------------------------------------------------ | :---------------------------------------------------- |
| `lyco-ui`       | 外置 Braille 百合花线稿（`config/lily.txt`）、参数化 Bézier 降级线稿、按需 `/qr`（`/二维码`）官网二维码渲染、极简建筑美学欢迎页 | `qrcode 0.15.0` (MIT/Apache-2.0), `unicode-width 0.2` |
| `lyco-config`   | 外置 TOML 配置（默认 `https://dev.lain42.top/relay/v1`）、可选上报换免费模型开关、`yolo/standard/readonly` 权限与高危黑名单     | `toml 0.8`, `serde`, `thiserror`                      |
| `lyco-rollback` | 对话级版本快照与一键回退：优先 `jj`，无 `jj` 时使用不移动 `HEAD` 的 `git commit-tree` 独立快照                                  | 标准库 + `jj` / `git`                                 |
| `lyco-index`    | 本机 Rust 工具 `--help` 自探测 + BM25 倒排检索 + 会话高频命令统计与 `lilyco-relay` 技能手册 Markdown 导出                       | `bm25 2.3.2` (MIT)                                    |
| `lyco-trust`    | 第三方模型真身指纹核验（`config/fingerprints.toml`）+ SPDX 供应链许可证审计                                                     | `toml 0.8`, `serde`                                   |
| `lyco-web`      | 网页/终端会话中间层：128 位随机会话 ID、独立工作区与历史、容量/TTL、SSE 事件编码（见 `docs/LYCO_WEB_AGENT.md`）                 | `lyco-agent`, `getrandom`, `serde`                    |
| `lyco-cli`      | `<10ms` 冷启动独立单二进制（`lyco welcome/qr/telemetry/tools/rollback/trust/bench`）                                            | `clap 4`                                              |

## 3. 与 `codex-rs` 的集成落点

- `codex-rs/model-provider-info/src/lib.rs`：内置 `lyco` 供应商（`https://dev.lain42.top/relay/v1`，环境变量 `LAIN42_API_KEY`）。
- `codex-rs/tui/src/history_cell/session.rs`：会话头品牌切换为 `>_ LYCO (v...) · AI Agent · 编程助手 · 稳定 · 安全 · 性能 · 可信`。
- `codex-rs/tui/src/empty_state_animation.rs`：居中默认动画标志替换为外置 Braille 百合花线稿。
- `codex-rs/tui/src/slash_command.rs` & `chatwidget/slash_dispatch.rs`：注册 `/qr`（`/二维码`）、`/rollback`、`/trust` 指令。

## 4. Web 集成与 Codex 会话隔离

- `lyco-crates/lyco-web`：把 `lyco-agent::AgentSession` 包装为按连接隔离的会话注册表；
  每个会话拥有独立历史、模型客户端、回滚快照与 `0700` 工作区，未知/过期 ID 统一拒绝。
- Web 适配层 `lyco-crates/lyco-web-http`（已实现）只负责 HTTP/SSE/鉴权，不把框架类型带进
  `lyco-web`；事件统一为 `WebEvent`，可直接输出 SSE 或 WebSocket JSON。
- Codex app-server 桥接（P2）为每个网页会话分配独立 `CODEX_HOME`、`cwd` 与审批策略，
  避免 auth/history/cache 串号。完整设计与路线图见 `docs/LYCO_WEB_AGENT.md`。

## 5. 供应链与许可证审计

- 上游底座：`openai/codex`（Apache-2.0），显式规避含未授权闭源衍生代码的第三方仓库。
- `lyco-crates/` 全量新增依赖均为 **MIT / Apache-2.0 / Unlicense / BSD**，零 GPL/AGPL 传染。
