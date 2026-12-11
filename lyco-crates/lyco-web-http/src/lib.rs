//! Lyco 网页接入层：把 [`lyco_web::WebSessionManager`] 暴露为 REST + SSE。
//!
//! 该 crate 是**可选适配器**，`lyco-web` 本身不依赖 HTTP。集成方可以直接
//! 使用 [`router`] 嵌入现有 axum 服务，也可以用 [`serve`] 启动独立网关。
//!
//! 安全默认值：
//! - 除 `/healthz` 外所有路由都要求 `Authorization: Bearer <gateway-token>`；
//! - 模型 API key 只从服务端配置读取，浏览器永远不接触它；
//! - 会话 ID 仍是不透明随机值，即使持有网关 token 也不能枚举其它用户的会话；
//! - 会话创建受 `max_sessions` 限制，空闲会话由后台任务按 `ttl` 回收。
//!
//! 典型用法：
//! ```no_run
//! use std::net::SocketAddr;
//! use std::path::PathBuf;
//! use std::sync::Arc;
//! use std::time::Duration;
//! use lyco_config::LycoConfig;
//! use lyco_web_http::{WebHttpConfig, WebHttpState, serve};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let state = Arc::new(WebHttpState::new(WebHttpConfig {
//!     sessions_root: PathBuf::from("/var/lib/lyco/sessions"),
//!     token: std::env::var("LYCO_GATEWAY_TOKEN")?,
//!     api_key: std::env::var("LYCO_RELAY_API_KEY")?,
//!     lyco: LycoConfig::load_default()?,
//!     ttl: Duration::from_secs(3600),
//!     max_sessions: 64,
//!     allowed_origin: None,
//! })?);
//! serve(state, "127.0.0.1:8787".parse::<SocketAddr>()?).await?;
//! # Ok(())
//! # }
//! ```
//!
//! 浏览器侧只需 `fetch`：
//! ```text
//! POST /v1/sessions                       -> { "id": "...", "model": "..." }
//! POST /v1/sessions/{id}/turns            -> { "reply": "...", "events": [...], "turn_count": 1 }
//! POST /v1/sessions/{id}/turns/stream     -> text/event-stream（边执行边推送）
//! GET  /v1/sessions                       -> 会话看板
//! DELETE /v1/sessions/{id}                -> 204
//! ```

mod error;
mod routes;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware;
use axum::routing::get;
use axum::routing::post;
use lyco_config::LycoConfig;
use lyco_web::WebSessionManager;

pub use error::ApiError;
pub use error::ServeError;

/// HTTP 适配器配置。
#[derive(Debug, Clone)]
pub struct WebHttpConfig {
    /// 会话工作区根目录；每个会话在其中获得独立子目录。
    pub sessions_root: PathBuf,
    /// 网关 Bearer token。生产环境应由反向代理/Relay 注入并定期轮换。
    pub token: String,
    /// 上游模型 API key，只保存在服务端进程中。
    pub api_key: String,
    /// Lyco 配置（模型、回退、权限）。
    pub lyco: LycoConfig,
    /// 空闲会话存活时间。
    pub ttl: Duration,
    /// 最大并发会话数；`0` 表示拒绝所有新会话。
    pub max_sessions: usize,
    /// 允许的浏览器 Origin。`None` 表示不发送 CORS 头（同源部署）。
    pub allowed_origin: Option<String>,
}

/// 共享状态：一个进程一个会话注册表，所有连接共享容量与 TTL 策略。
pub struct WebHttpState {
    pub(crate) manager: Arc<WebSessionManager>,
    pub(crate) token: Arc<str>,
    pub(crate) api_key: Arc<str>,
    pub(crate) lyco: LycoConfig,
    pub(crate) allowed_origin: Option<Arc<str>>,
}

impl WebHttpState {
    pub fn new(config: WebHttpConfig) -> Result<Self, ServeError> {
        if config.token.is_empty() {
            return Err(ServeError::InvalidConfig("gateway token 不能为空"));
        }
        if config.api_key.is_empty() {
            return Err(ServeError::InvalidConfig("模型 API key 不能为空"));
        }
        if config.max_sessions == 0 {
            return Err(ServeError::InvalidConfig("max_sessions 必须大于 0"));
        }
        let manager =
            WebSessionManager::new(config.sessions_root, config.ttl, config.max_sessions)?;
        Ok(Self {
            manager: Arc::new(manager),
            token: Arc::from(config.token),
            api_key: Arc::from(config.api_key),
            lyco: config.lyco,
            allowed_origin: config.allowed_origin.map(Arc::from),
        })
    }

    pub fn manager(&self) -> &Arc<WebSessionManager> {
        &self.manager
    }

    /// 立即回收空闲超时会话，返回回收数量。
    pub fn reap_expired(&self) -> usize {
        self.manager.reap_expired()
    }

    pub fn session_count(&self) -> usize {
        self.manager.session_count()
    }

    pub fn router(self: &Arc<Self>) -> Router {
        router(self.clone())
    }
}

/// 构建可直接 `axum::serve` 或 `tower::ServiceExt::oneshot` 的路由。
pub fn router(state: Arc<WebHttpState>) -> Router {
    let protected = Router::new()
        .route(
            "/v1/sessions",
            post(routes::create_session).get(routes::list_sessions),
        )
        .route(
            "/v1/sessions/{id}",
            get(routes::show_session).delete(routes::delete_session),
        )
        .route("/v1/sessions/{id}/turns", post(routes::run_turn))
        .route("/v1/sessions/{id}/turns/stream", post(routes::stream_turn))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            routes::require_auth,
        ));

    Router::new()
        .route("/healthz", get(routes::healthz))
        .merge(protected)
        .layer(middleware::from_fn_with_state(state.clone(), routes::cors))
        .with_state(state)
}

/// 启动独立网关，并按 `ttl` 周期回收空闲会话。
pub async fn serve(state: Arc<WebHttpState>, addr: SocketAddr) -> Result<(), ServeError> {
    let reaper = {
        let manager = state.manager.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tick.tick().await;
                manager.reap_expired();
            }
        })
    };

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(ServeError::Bind)?;
    let result = axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await;
    reaper.abort();
    result.map_err(ServeError::Serve)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(root: &std::path::Path) -> WebHttpConfig {
        WebHttpConfig {
            sessions_root: root.join("sessions"),
            token: "gateway-token".to_string(),
            api_key: "relay-key".to_string(),
            lyco: LycoConfig::load_default().expect("config"),
            ttl: Duration::from_secs(600),
            max_sessions: 4,
            allowed_origin: None,
        }
    }

    #[test]
    fn rejects_empty_credentials_and_zero_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let mut cfg = config(temp.path());
        cfg.token.clear();
        assert!(matches!(
            WebHttpState::new(cfg),
            Err(ServeError::InvalidConfig(_))
        ));

        let mut cfg = config(temp.path());
        cfg.api_key.clear();
        assert!(matches!(
            WebHttpState::new(cfg),
            Err(ServeError::InvalidConfig(_))
        ));

        let mut cfg = config(temp.path());
        cfg.max_sessions = 0;
        assert!(matches!(
            WebHttpState::new(cfg),
            Err(ServeError::InvalidConfig(_))
        ));
    }
}
