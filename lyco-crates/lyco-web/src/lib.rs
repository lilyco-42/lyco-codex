//! Lyco Web 会话中间层：把 `lyco-agent` 的同步 Agent 循环包装成
//! **按连接隔离**、**可序列化事件**、**易于嵌入任意 Web 框架** 的会话注册表。
//!
//! 设计边界：
//! - 不绑定具体 HTTP 框架；`WebEvent::to_sse` 可直接写入 `text/event-stream`，
//!   也可以把事件 JSON 推给 WebSocket。
//! - 每个会话拥有独立的历史、模型客户端、回滚快照与工作区，绝不共享 `messages`。
//! - 会话 ID 为 128 位随机值；未知/过期 ID 统一返回 `UnknownSession`。
//! - 密钥只进入对应会话的 `RelayClient`，不会出现在看板或事件中。
//!
//! 典型用法：
//! ```no_run
//! use std::time::Duration;
//! use lyco_config::LycoConfig;
//! use lyco_web::WebSessionManager;
//!
//! let manager = WebSessionManager::new("/var/lib/lyco/sessions", Duration::from_secs(3600), 64)?;
//! let id = manager.create_session(LycoConfig::load_default()?, "relay-key".into())?;
//! let outcome = manager.send_turn(id.as_str(), "解释这个仓库的结构")?;
//! for event in outcome.events {
//!     print!("{}", event.to_sse());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod event;
mod manager;

pub use event::WebEvent;
pub use manager::SessionId;
pub use manager::SessionSummary;
pub use manager::TurnOutcome;
pub use manager::WebError;
pub use manager::WebSessionManager;
